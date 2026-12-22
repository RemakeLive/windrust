//! Native command-line adapter for the WindRust compiler.

#![forbid(unsafe_code)]

use std::{
    cell::{Ref, RefCell},
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

use clap::{Args, Parser, Subcommand};
use notify::{Config as NotifyConfig, Event, RecommendedWatcher, RecursiveMode, Watcher};
use walkdir::WalkDir;
use windrust_compiler::{
    CompatibilityProfile, Compiler, CompilerConfig, ExplainRequest, SourceInput,
    COMPOSABLE_RESET_LAYER,
};
use windrust_config::{ConfigError, ConfigFile};
use windrust_css_ir::CssSerializationMode;
use windrust_diagnostics::Severity;
use windrust_extractor::{extract_for_framework, Framework};
use windrust_scanner::ExtractionMode;
use windrust_span::{validate_source_len, SourceId};
use windrust_stylesheet::{
    extract_build_directives, transform_stylesheet, BuildDirectives, ReferenceStylesheet,
    SourceDirective, StylesheetInput,
};
use windrust_swc::{extract as extract_swc, SourceKind as SwcSourceKind};

fn main() {
    if let Err(error) = run(env::args().skip(1)) {
        if let CliError::Help(help) = &error {
            match help.print() {
                Ok(()) => return,
                Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return,
                Err(err) => {
                    eprintln!("windrust: could not write help: {err}");
                    std::process::exit(1);
                }
            }
        }
        if matches!(&error, CliError::Io { path, source } if path == Path::new("<stdout>") && source.kind() == io::ErrorKind::BrokenPipe)
        {
            return;
        }
        eprintln!("windrust: {error}");
        std::process::exit(if matches!(error, CliError::Usage(_)) { 2 } else { 1 });
    }
}

#[derive(Debug)]
enum CliError {
    Help(clap::Error),
    Usage(String),
    Io { path: PathBuf, source: io::Error },
    Config(windrust_config::ConfigError),
    Compiler(windrust_compiler::CompilerError),
    Extraction { path: PathBuf, source: Box<dyn Error + Send + Sync> },
    Diagnostics,
    Watch(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help(error) => error.fmt(formatter),
            Self::Usage(message) => formatter.write_str(message),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Config(error) => error.fmt(formatter),
            Self::Compiler(error) => error.fmt(formatter),
            Self::Extraction { path, source } => {
                write!(formatter, "source extraction failed: {}: {source}", path.display())
            }
            Self::Diagnostics => formatter.write_str("compilation failed with diagnostics"),
            Self::Watch(message) => formatter.write_str(message),
        }
    }
}

impl Error for CliError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Help(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::Config(error) => Some(error),
            Self::Compiler(error) => Some(error),
            Self::Extraction { source, .. } => Some(source.as_ref()),
            Self::Usage(_) | Self::Diagnostics | Self::Watch(_) => None,
        }
    }
}

fn extraction_error(path: &Path, source: impl Error + Send + Sync + 'static) -> CliError {
    CliError::Extraction { path: path.to_owned(), source: Box::new(source) }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Options {
    inputs: Vec<PathBuf>,
    stylesheet_inputs: Vec<PathBuf>,
    project_root: Option<PathBuf>,
    output: Option<PathBuf>,
    mode: Option<CssSerializationMode>,
    config: Option<PathBuf>,
    stats: bool,
    watch: bool,
    once: bool,
    interval: Duration,
}

#[derive(Clone, Debug, Parser)]
#[command(name = "windrust", version, about = "Build deterministic utility CSS from source files.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Debug, Subcommand)]
enum Command {
    /// Build once and write CSS.
    Build(CommonArgs),
    /// Watch inputs and rebuild when files change.
    Watch(WatchArgs),
    /// Explain one candidate using the active semantic registry.
    Explain(CandidateArgs),
    /// Validate one candidate using the active semantic registry.
    Validate(CandidateArgs),
    /// Merge conflicting classes in a whitespace-separated class list.
    Merge(MergeArgs),
    /// Generate machine-readable compiler capabilities and reference artifacts.
    Capabilities(CapabilitiesArgs),
}

#[derive(Clone, Debug, Args)]
struct CandidateArgs {
    /// Candidate text to inspect.
    candidate: String,
    /// Read declarative JSON or CSS configuration.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Report label. Defaults to the active configuration preset. Use custom:<name> for a custom label.
    #[arg(long, value_parser = CompatibilityProfile::parse)]
    compatibility: Option<CompatibilityProfile>,
    /// Emit the complete machine-readable result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Debug, Args)]
struct MergeArgs {
    /// Class list to merge; multiple arguments are joined with spaces.
    #[arg(required = true)]
    classes: Vec<String>,
    /// Read declarative JSON or CSS configuration.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

#[derive(Clone, Debug, Args)]
struct CapabilitiesArgs {
    /// Read declarative JSON or CSS configuration.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Write all generated artifacts into a directory.
    #[arg(long, value_name = "DIR")]
    output_dir: Option<PathBuf>,
    /// Print the expanded LLM reference when no output directory is supplied.
    #[arg(long, conflicts_with = "output_dir")]
    full: bool,
}

#[derive(Clone, Debug, Args)]
struct CommonArgs {
    /// Add an input file or directory.
    #[arg(short = 'i', long = "input", value_name = "PATH")]
    input_flags: Vec<PathBuf>,
    /// Add an authored CSS stylesheet to transform with @apply.
    #[arg(long = "stylesheet", value_name = "PATH")]
    stylesheet_flags: Vec<PathBuf>,
    /// Restrict stylesheet directive targets to this directory.
    #[arg(long, value_name = "DIR")]
    project_root: Option<PathBuf>,
    /// Write CSS to a file instead of stdout.
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,
    /// Read declarative JSON configuration.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Use readable CSS formatting.
    #[arg(long, conflicts_with = "minify")]
    pretty: bool,
    /// Use compact CSS formatting.
    #[arg(long, conflicts_with = "pretty")]
    minify: bool,
    /// Print compiler counters to stderr.
    #[arg(long)]
    stats: bool,
    /// Positional input files or directories.
    #[arg(value_name = "INPUT")]
    positional_inputs: Vec<PathBuf>,
}

#[derive(Clone, Debug, Args)]
struct WatchArgs {
    #[command(flatten)]
    common: CommonArgs,
    /// Run one watch iteration and exit.
    #[arg(long)]
    once: bool,
    /// Polling interval in milliseconds, at least one.
    #[arg(long, default_value_t = 250, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    interval_ms: u64,
}

fn run<I>(arguments: I) -> Result<(), CliError>
where
    I: IntoIterator,
    I::Item: Into<String>,
{
    let cli = parse_cli(arguments.into_iter().map(Into::into).collect())?;
    match cli.command {
        command @ (Command::Build(_) | Command::Watch(_)) => {
            let options = parse_options(command)?;
            if options.watch {
                run_watch(options)
            } else {
                run_build(&options)
            }
        }
        command => run_introspection(command),
    }
}

// NUL cannot occur in process arguments. Protect single-dash operands without
// making Clap treat options after the variadic merge class list as values.
const CLASS_OPERAND_MARKER: char = '\0';

fn parse_cli(mut arguments: Vec<String>) -> Result<Cli, CliError> {
    match arguments.first().map(String::as_str) {
        Some("explain" | "validate" | "merge") => {
            let mut option_value = false;
            for argument in arguments.iter_mut().skip(1) {
                if option_value {
                    option_value = false;
                    continue;
                }
                match argument.as_str() {
                    "--" => break,
                    "--config" | "--compatibility" => option_value = true,
                    "-h" | "-" => {}
                    value if value.starts_with('-') && !value.starts_with("--") => {
                        argument.insert(0, CLASS_OPERAND_MARKER);
                    }
                    _ => {}
                }
            }
        }
        Some(
            "build" | "watch" | "capabilities" | "help" | "--help" | "-h" | "--version" | "-V",
        ) => {}
        Some(first) if first.starts_with('-') || is_implicit_build_path(first) => {
            arguments.insert(0, "build".to_owned());
        }
        // Leave an unknown bare word to Clap so typos get its subcommand suggestions.
        _ => {}
    }
    Cli::try_parse_from(std::iter::once("windrust".to_owned()).chain(arguments)).map_err(|error| {
        if error.use_stderr() {
            usage(error.to_string())
        } else {
            CliError::Help(error)
        }
    })
}

fn is_implicit_build_path(value: &str) -> bool {
    let path = Path::new(value);
    path.exists()
        || path.extension().is_some()
        || value.chars().any(std::path::is_separator)
        || matches!(path.components().next(), Some(std::path::Component::Prefix(_)))
}

fn class_operand(value: &str) -> &str {
    value.strip_prefix(CLASS_OPERAND_MARKER).unwrap_or(value)
}

fn stdout_error(source: io::Error) -> CliError {
    CliError::Io { path: PathBuf::from("<stdout>"), source }
}

fn run_introspection(command: Command) -> Result<(), CliError> {
    let mut stdout = io::stdout().lock();
    match command {
        Command::Explain(args) => {
            let compiler = make_introspection_compiler(args.config.as_deref())?;
            let compatibility =
                args.compatibility.unwrap_or_else(|| compiler.config().compatibility_profile());
            let result = compiler.explain(
                ExplainRequest::new(class_operand(&args.candidate))
                    .with_compatibility(compatibility),
            );
            let valid = result.css.is_some()
                && !result.diagnostics.iter().any(|diagnostic| diagnostic.severity == "error");
            if args.json {
                writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&result)
                        .map_err(|error| usage(error.to_string()))?
                )
                .map_err(stdout_error)?;
            } else {
                writeln!(stdout, "candidate: {}", result.candidate).map_err(stdout_error)?;
                writeln!(stdout, "status: {:?}", result.status).map_err(stdout_error)?;
                writeln!(stdout, "normalized: {}", result.normalized).map_err(stdout_error)?;
                if let Some(css) = result.css {
                    writeln!(stdout, "css: {css}").map_err(stdout_error)?;
                }
                for diagnostic in result.diagnostics {
                    writeln!(
                        stdout,
                        "{} [{}]: {}",
                        diagnostic.severity, diagnostic.code, diagnostic.message
                    )
                    .map_err(stdout_error)?;
                    if let Some(help) = diagnostic.help {
                        writeln!(stdout, "  help: {help}").map_err(stdout_error)?;
                    }
                    if let Some(explanation) = diagnostic.explanation {
                        writeln!(stdout, "  explanation: {explanation}").map_err(stdout_error)?;
                    }
                    for suggestion in diagnostic.suggestions {
                        writeln!(
                            stdout,
                            "  suggestion: {} ({})",
                            suggestion.candidate, suggestion.reason
                        )
                        .map_err(stdout_error)?;
                    }
                }
                for provenance in result.provenance {
                    writeln!(
                        stdout,
                        "provenance: {}:{}{}",
                        provenance.kind,
                        provenance.key,
                        provenance.detail.map_or_else(String::new, |detail| format!(" ({detail})"))
                    )
                    .map_err(stdout_error)?;
                }
            }
            if valid {
                Ok(())
            } else {
                Err(CliError::Diagnostics)
            }
        }
        Command::Validate(args) => {
            let compiler = make_introspection_compiler(args.config.as_deref())?;
            let compatibility =
                args.compatibility.unwrap_or_else(|| compiler.config().compatibility_profile());
            let result = compiler.validate(
                ExplainRequest::new(class_operand(&args.candidate))
                    .with_compatibility(compatibility),
            );
            if args.json {
                writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&result)
                        .map_err(|error| usage(error.to_string()))?
                )
                .map_err(stdout_error)?;
            } else {
                writeln!(
                    stdout,
                    "{}: {:?}",
                    if result.valid { "valid" } else { "invalid" },
                    result.status
                )
                .map_err(stdout_error)?;
                for diagnostic in result.diagnostics {
                    writeln!(
                        stdout,
                        "{} [{}]: {}",
                        diagnostic.severity, diagnostic.code, diagnostic.message
                    )
                    .map_err(stdout_error)?;
                    if let Some(explanation) = diagnostic.explanation {
                        writeln!(stdout, "  explanation: {explanation}").map_err(stdout_error)?;
                    }
                    for suggestion in diagnostic.suggestions {
                        writeln!(
                            stdout,
                            "  suggestion: {} ({})",
                            suggestion.candidate, suggestion.reason
                        )
                        .map_err(stdout_error)?;
                    }
                }
            }
            if result.valid {
                Ok(())
            } else {
                Err(CliError::Diagnostics)
            }
        }
        Command::Merge(args) => {
            let file = load_config_file(args.config.as_deref())?;
            let classes =
                args.classes.iter().map(String::as_str).map(class_operand).collect::<Vec<_>>();
            writeln!(
                stdout,
                "{}",
                windrust_merge::merge_classes(&classes.join(" "), file.theme(), file.utilities())
            )
            .map_err(stdout_error)?;
            Ok(())
        }
        Command::Capabilities(args) => {
            let compiler = make_introspection_compiler(args.config.as_deref())?;
            let artifacts = compiler.generated_artifacts();
            if let Some(directory) = args.output_dir {
                fs::create_dir_all(&directory)
                    .map_err(|source| CliError::Io { path: directory.clone(), source })?;
                write_artifact(&directory, "capabilities.json", &artifacts.capabilities_json)?;
                write_artifact(&directory, "capabilities.schema.json", &artifacts.schema_json)?;
                write_artifact(&directory, "REFERENCE.md", &artifacts.reference_markdown)?;
                write_artifact(&directory, "llms.txt", &artifacts.llms_txt)?;
                write_artifact(&directory, "llms-full.txt", &artifacts.llms_full_txt)?;
                write_artifact(
                    &directory,
                    "compatibility-report.json",
                    &artifacts.compatibility_report_json,
                )?;
            } else if args.full {
                write!(stdout, "{}", artifacts.llms_full_txt).map_err(stdout_error)?;
            } else {
                writeln!(stdout, "{}", artifacts.capabilities_json).map_err(stdout_error)?;
            }
            Ok(())
        }
        Command::Build(_) | Command::Watch(_) => {
            Err(usage("introspection command expected: explain, validate, merge, or capabilities"))
        }
    }
}

fn load_config_file(config: Option<&Path>) -> Result<ConfigFile, CliError> {
    config
        .map_or_else(|| Ok(ConfigFile::default()), windrust_config::load)
        .map_err(CliError::Config)
}

fn make_introspection_compiler(config: Option<&Path>) -> Result<Compiler, CliError> {
    let file = load_config_file(config)?;
    Ok(Compiler::new(
        CompilerConfig::new()
            .with_theme(file.theme().clone())
            .with_utility_registry(file.utilities().clone())
            .with_variant_registry(file.variants().clone())
            .with_preset_name(file.preset().name())
            .with_browser_target(file.browser_target())
            .with_serialization_mode(file.serialization_mode()),
    ))
}

fn write_artifact(directory: &Path, name: &str, content: &str) -> Result<(), CliError> {
    let path = directory.join(name);
    write_output_file(&path, content.as_bytes())
}

fn write_output_file(path: &Path, content: &[u8]) -> Result<(), CliError> {
    replace_output_file(path, content)
        .map_err(|source| CliError::Io { path: path.to_owned(), source })
}

fn replace_output_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let target = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => fs::canonicalize(path)?,
        Ok(_) => path.to_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error),
    };
    let permissions = match fs::metadata(&target) {
        Ok(metadata) if metadata.is_file() => {
            // Atomic replacement checks directory permissions. Check write
            // access to the current file as well, without truncating it.
            fs::OpenOptions::new().write(true).open(&target)?;
            Some(metadata.permissions())
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "output path must be a regular file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && target == path => None,
        Err(error) => return Err(error),
    };

    let directory =
        target.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut builder = tempfile::Builder::new();
    builder.prefix(".windrust-output-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Match the normal mode and umask for newly created output files.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut staged = builder.tempfile_in(directory)?;
    staged.write_all(content)?;
    if let Some(permissions) = permissions {
        staged.as_file().set_permissions(permissions)?;
    }
    staged.as_file().sync_all()?;
    staged.persist(&target).map_err(|error| error.error)?;
    Ok(())
}

fn parse_options(command: Command) -> Result<Options, CliError> {
    let (common, watch, once, interval) = match command {
        Command::Build(common) => (common, false, false, Duration::from_millis(250)),
        Command::Watch(watch) => {
            (watch.common, true, watch.once, Duration::from_millis(watch.interval_ms))
        }
        Command::Explain(_)
        | Command::Validate(_)
        | Command::Merge(_)
        | Command::Capabilities(_) => {
            return Err(usage("build or watch command expected"));
        }
    };
    let mut inputs = common.positional_inputs;
    inputs.extend(common.input_flags);
    if inputs.is_empty() && common.stylesheet_flags.is_empty() {
        return Err(usage("at least one source input or --stylesheet path is required"));
    }
    let mode = if common.pretty {
        Some(CssSerializationMode::Pretty)
    } else if common.minify {
        Some(CssSerializationMode::Minified)
    } else {
        None
    };
    Ok(Options {
        inputs,
        stylesheet_inputs: common.stylesheet_flags,
        project_root: common.project_root.as_deref().map(canonical_project_root).transpose()?,
        output: common.output,
        mode,
        config: common.config,
        stats: common.stats,
        watch,
        once,
        interval,
    })
}

fn run_build(options: &Options) -> Result<(), CliError> {
    let snapshot = StylesheetSnapshot::load(options)?;
    let mut compiler = make_compiler(options, &snapshot)?;
    let files = collect_files(&snapshot.inputs, options.output.as_deref())?;
    for path in files {
        if !is_stylesheet(&path) {
            update_file(&mut compiler, &path)?;
        }
    }
    update_inline_sources(&mut compiler, &snapshot)?;
    emit(&mut compiler, options, &snapshot)
}

/// Distinguishes invalid watched content from environmental failures.
fn is_recoverable_watch_error(error: &CliError) -> bool {
    match error {
        CliError::Config(_)
        | CliError::Compiler(_)
        | CliError::Extraction { .. }
        | CliError::Diagnostics => true,
        CliError::Io { source, .. } => source.kind() == io::ErrorKind::InvalidData,
        CliError::Help(_) | CliError::Usage(_) | CliError::Watch(_) => false,
    }
}

fn is_recoverable_input_reload(error: &CliError) -> bool {
    is_recoverable_watch_error(error)
        || matches!(error, CliError::Io { source, .. } if matches!(source.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::InvalidInput))
}

/// Applies one batch of watch events without letting source-level failures
/// stop the watcher. Returns whether output was rewritten.
fn handle_watch_batch(
    compiler: &mut Compiler,
    events: &[Event],
    options: &Options,
    known: &mut BTreeMap<PathBuf, ()>,
    snapshot: &StylesheetSnapshot,
    rebuild_stylesheets: bool,
) -> Result<bool, CliError> {
    if rebuild_stylesheets {
        // A stylesheet can change plugins and source directives. Stage a
        // complete replacement and keep the current state through bad edits.
        // A retry can see a different configuration even when it reuses the
        // same stylesheet snapshot (e.g. config is repaired after a bad edit).
        snapshot.authored_output.replace(None);
        let rebuilt = (|| {
            let mut replacement = make_compiler(options, snapshot)?;
            let mut replacement_known = BTreeMap::new();
            if !refresh_sources(
                &mut replacement,
                &snapshot.inputs,
                options.output.as_deref(),
                &mut replacement_known,
            )? {
                return Ok(None);
            }
            update_inline_sources(&mut replacement, snapshot)?;
            Ok(Some((replacement, replacement_known)))
        })();
        let (mut replacement, replacement_known) = match rebuilt {
            Err(error) if is_recoverable_input_reload(&error) => {
                eprintln!("windrust: stylesheet reload failed: {error}");
                return Ok(false);
            }
            Ok(None) => return Ok(false),
            Ok(Some(replacement)) => replacement,
            Err(error) => return Err(error),
        };
        if !emit_watch(&mut replacement, options, snapshot)? {
            return Ok(false);
        }
        *compiler = replacement;
        *known = replacement_known;
        return Ok(true);
    }

    let mut source_error = false;
    for event in events {
        let plugins_changed =
            snapshot.plugins.iter().any(|plugin| config_changed(event, Some(plugin)));
        if config_changed(event, options.config.as_deref()) || plugins_changed {
            match reload_config(compiler, options, snapshot) {
                Ok(()) => {}
                Err(error) if is_recoverable_input_reload(&error) => {
                    eprintln!("windrust: configuration reload failed: {error}");
                    source_error = true;
                }
                Err(error) => return Err(error),
            }
        }
        match apply_watch_event(compiler, event, options.output.as_deref(), known) {
            Ok(()) => {}
            Err(error) if is_recoverable_input_reload(&error) => {
                eprintln!("windrust: {error}");
                source_error = true;
            }
            Err(error) => return Err(error),
        }
    }
    if source_error {
        Ok(false)
    } else {
        emit_watch(compiler, options, snapshot)
    }
}

fn watch_snapshot(
    options: &Options,
    dependencies: &mut BTreeSet<PathBuf>,
) -> Result<Option<StylesheetSnapshot>, CliError> {
    match StylesheetSnapshot::load_recording(options, dependencies) {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(error) if is_recoverable_input_reload(&error) => {
            eprintln!("windrust: stylesheet reload failed: {error}");
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn watch_inputs(options: &Options, snapshot: &StylesheetSnapshot) -> Vec<(PathBuf, bool)> {
    snapshot
        .inputs
        .iter()
        .chain(&options.stylesheet_inputs)
        .chain(&snapshot.plugins)
        .chain(&snapshot.referenced)
        .chain(&options.config)
        .map(|path| (stable_path(path), path.is_dir()))
        .chain(snapshot.input_aliases.iter().cloned().map(|path| (path, false)))
        .chain(
            snapshot
                .restricted_dependencies
                .iter()
                .filter(|(path, target)| path != target)
                .map(|(path, _)| (path.clone(), false)),
        )
        .collect()
}

fn matches_watch(path: &Path, watches: &[(PathBuf, bool)]) -> bool {
    watches.iter().any(|(input, directory)| {
        path == input
            || (*directory
                && path.strip_prefix(input).is_ok_and(|relative| {
                    !is_ignored_directory(relative)
                        && !path
                            .ancestors()
                            .take_while(|ancestor| *ancestor != input.as_path())
                            .any(is_symbolic_link)
                }))
            // A missing dependency may be created together with its parent tree.
            || input.starts_with(path)
    })
}

fn is_symbolic_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_symlink())
}

fn link_entry(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
    Some(fs::canonicalize(parent).ok()?.join(path.file_name()?))
}

fn subscription_root(path: &Path, directory: bool) -> (&Path, RecursiveMode) {
    if directory && path.is_dir() {
        return (path, RecursiveMode::Recursive);
    }
    let parent = path.parent().unwrap_or(path);
    // A missing dependency can have a high-level ancestor such as the filesystem
    // root. Follow new directories one level at a time as creation events arrive.
    let ancestor = parent.ancestors().find(|ancestor| ancestor.is_dir()).unwrap_or(parent);
    (ancestor, RecursiveMode::NonRecursive)
}

fn subscribe(
    watcher: &mut RecommendedWatcher,
    watches: &[(PathBuf, bool)],
    subscriptions: &mut BTreeMap<PathBuf, RecursiveMode>,
) -> Result<(), CliError> {
    for (path, directory) in watches {
        // Subscribe to a directory that survives removal or replacement of the file.
        let (root, mode) = subscription_root(path, *directory);
        if subscriptions
            .get(root)
            .is_some_and(|current| *current == mode || *current == RecursiveMode::Recursive)
        {
            continue;
        }
        watcher.watch(root, mode).map_err(|error| CliError::Io {
            path: root.to_owned(),
            source: io::Error::other(error.to_string()),
        })?;
        subscriptions.insert(root.to_owned(), mode);
    }
    Ok(())
}

fn run_watch(options: Options) -> Result<(), CliError> {
    let snapshot = StylesheetSnapshot::load(&options)?;
    let mut compiler = make_compiler(&options, &snapshot)?;
    let mut known = BTreeMap::<PathBuf, ()>::new();
    let sources_valid =
        refresh_sources(&mut compiler, &snapshot.inputs, options.output.as_deref(), &mut known)?;
    update_inline_sources(&mut compiler, &snapshot)?;
    if options.once {
        return if sources_valid {
            emit(&mut compiler, &options, &snapshot)
        } else {
            Err(CliError::Diagnostics)
        };
    }
    let (sender, receiver) = mpsc::channel();
    let mut watcher = RecommendedWatcher::new(
        move |event| {
            let _ = sender.send(event);
        },
        NotifyConfig::default().with_poll_interval(options.interval),
    )
    .map_err(|error| CliError::Watch(format!("could not start file watcher: {error}")))?;
    let mut subscriptions = BTreeMap::new();
    let mut watches = watch_inputs(&options, &snapshot);
    subscribe(&mut watcher, &watches, &mut subscriptions)?;
    if sources_valid {
        emit_watch(&mut compiler, &options, &snapshot)?;
    }
    let mut snapshot = Some(snapshot);
    let mut rebuild_stylesheets = false;
    loop {
        match receiver.recv_timeout(options.interval) {
            Ok(Ok(event)) => {
                let mut events = vec![event];
                while let Ok(result) = receiver.try_recv() {
                    match result {
                        Ok(event) => events.push(event),
                        Err(error) => {
                            return Err(CliError::Watch(format!("file watcher error: {error}")))
                        }
                    }
                }
                let output = options.output.as_deref().map(stable_path);
                events.retain(|event| !event.kind.is_access());
                for event in &mut events {
                    event.paths.retain(|path| {
                        let key = stable_path(path);
                        output.as_ref() != Some(&key)
                            && !path.file_name().is_some_and(|name| {
                                name.to_string_lossy().starts_with(".windrust-output-")
                            })
                            && matches_watch(path, &watches)
                    });
                }
                events.retain(|event| !event.paths.is_empty());
                if events.is_empty() {
                    continue;
                }

                let styles_changed = events.iter().flat_map(|event| &event.paths).any(|path| {
                    is_stylesheet(path)
                        || path.is_dir()
                        || snapshot.as_ref().is_some_and(|current| {
                            let key = stable_path(path);
                            current.referenced.contains(&key)
                                || current.entries.keys().any(|entry| entry.starts_with(&key))
                        })
                });
                let restricted_paths_changed = snapshot.as_ref().is_some_and(|current| {
                    current.resolved_dependencies_changed()
                        || current.resolved_input_targets_changed()
                });
                if styles_changed || restricted_paths_changed {
                    snapshot = None;
                    rebuild_stylesheets = true;
                }
                if snapshot.is_none() {
                    let mut dependencies = BTreeSet::new();
                    snapshot = watch_snapshot(&options, &mut dependencies)?;
                    let mut discovered = dependencies
                        .into_iter()
                        .map(|path| {
                            let directory = path.is_dir() && stable_path(&path) == path;
                            (path, directory)
                        })
                        .collect::<Vec<_>>();
                    if let Some(current) = &snapshot {
                        discovered.extend(watch_inputs(&options, current));
                    }
                    subscribe(&mut watcher, &discovered, &mut subscriptions)?;
                    watches.extend(discovered);
                    watches.sort_unstable();
                    watches.dedup();
                }
                let Some(current) = &snapshot else { continue };
                let emitted = handle_watch_batch(
                    &mut compiler,
                    &events,
                    &options,
                    &mut known,
                    current,
                    rebuild_stylesheets,
                )?;
                if emitted && rebuild_stylesheets {
                    rebuild_stylesheets = false;
                    watches = watch_inputs(&options, current);
                    subscribe(&mut watcher, &watches, &mut subscriptions)?;
                }
            }
            Ok(Err(error)) => return Err(CliError::Watch(format!("file watcher error: {error}"))),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(CliError::Watch("file watcher stopped unexpectedly".to_owned()))
            }
        }
    }
}

fn refresh_sources(
    compiler: &mut Compiler,
    inputs: &[PathBuf],
    output: Option<&Path>,
    known: &mut BTreeMap<PathBuf, ()>,
) -> Result<bool, CliError> {
    let files = collect_files(inputs, output)?;
    let mut valid = true;
    let mut current = BTreeMap::new();
    for path in &files {
        if is_stylesheet(path) {
            continue;
        }
        match update_file(compiler, path) {
            Ok(()) => {
                current.insert(path.clone(), ());
            }
            Err(error) if is_recoverable_input_reload(&error) => {
                eprintln!("windrust: {error}");
                valid = false;
            }
            Err(error) => return Err(error),
        }
    }
    let removed =
        known.keys().filter(|path| !current.contains_key(*path)).cloned().collect::<Vec<_>>();
    for path in removed {
        compiler.remove_source(&SourceId::new(source_id(&path)));
    }
    *known = current;
    Ok(valid)
}

fn apply_watch_event(
    compiler: &mut Compiler,
    event: &Event,
    output: Option<&Path>,
    known: &mut BTreeMap<PathBuf, ()>,
) -> Result<(), CliError> {
    if event.paths.is_empty() {
        return Ok(());
    }

    for path in &event.paths {
        let key = stable_path(path);
        let output_key = output.map(stable_path);
        let is_output = output_key.as_ref().is_some_and(|output| output == &key);
        let is_file = path.is_file();
        let is_supported = is_supported_source(path);

        if is_stylesheet(path) || is_symbolic_link(path) {
            continue;
        }

        if is_output || !is_supported || !is_file {
            let removed = known
                .keys()
                .filter(|known_path| {
                    known_path.as_path() == key.as_path() || known_path.starts_with(&key)
                })
                .cloned()
                .collect::<Vec<_>>();
            for removed_path in removed {
                known.remove(&removed_path);
                compiler.remove_source(&SourceId::new(source_id(&removed_path)));
            }
            continue;
        }

        update_file(compiler, &key)?;
        known.insert(key, ());
    }

    Ok(())
}

struct StylesheetFile {
    content: String,
    directives: BuildDirectives,
}

struct StylesheetSnapshot {
    inputs: Vec<PathBuf>,
    plugins: Vec<PathBuf>,
    entries: BTreeMap<PathBuf, Vec<PathBuf>>,
    files: BTreeMap<PathBuf, StylesheetFile>,
    referenced: BTreeSet<PathBuf>,
    restricted_dependencies: BTreeMap<PathBuf, PathBuf>,
    input_targets: BTreeMap<PathBuf, (PathBuf, bool)>,
    input_aliases: BTreeSet<PathBuf>,
    // Authored composition depends on this snapshot and active configuration,
    // not on the candidates discovered in other source files.
    authored_output: RefCell<Option<AuthoredStylesheetOutput>>,
    #[cfg(test)]
    authored_transforms: std::cell::Cell<usize>,
}

impl StylesheetSnapshot {
    fn load(options: &Options) -> Result<Self, CliError> {
        Self::load_recording(options, &mut BTreeSet::new())
    }

    fn load_recording(
        options: &Options,
        dependencies: &mut BTreeSet<PathBuf>,
    ) -> Result<Self, CliError> {
        let mut paths = collect_files(&options.inputs, options.output.as_deref())?;
        paths.extend(collect_files(&options.stylesheet_inputs, options.output.as_deref())?);
        paths.sort();
        paths.dedup();

        let mut snapshot = Self {
            inputs: options.inputs.clone(),
            plugins: Vec::new(),
            entries: BTreeMap::new(),
            files: BTreeMap::new(),
            referenced: BTreeSet::new(),
            restricted_dependencies: BTreeMap::new(),
            input_targets: options
                .inputs
                .iter()
                .chain(&options.stylesheet_inputs)
                .filter_map(|path| {
                    let target = fs::canonicalize(path).ok()?;
                    // Direct source files can be deleted and recreated incrementally.
                    // Link targets, directories and authored stylesheets need a reload.
                    let direct_source = target.is_file()
                        && !is_stylesheet(&target)
                        && !path.ancestors().any(is_symbolic_link);
                    Some((path.clone(), (target, direct_source)))
                })
                .collect(),
            input_aliases: options
                .inputs
                .iter()
                .chain(&options.stylesheet_inputs)
                .flat_map(|path| path.ancestors())
                .filter(|path| is_symbolic_link(path))
                .filter_map(link_entry)
                .collect(),
            authored_output: RefCell::new(None),
            #[cfg(test)]
            authored_transforms: std::cell::Cell::new(0),
        };
        for path in paths.into_iter().filter(|path| is_stylesheet(path)) {
            snapshot.load_file(&path)?;
            let file = &snapshot.files[&path];
            for source in &file.directives.sources {
                if let SourceDirective::Path(source_path) = source {
                    snapshot.inputs.push(resolve_stylesheet_path(
                        options,
                        &path,
                        "@source",
                        source_path,
                        dependencies,
                    )?);
                }
            }
            for plugin in &file.directives.plugins {
                snapshot.plugins.push(resolve_stylesheet_path(
                    options,
                    &path,
                    "@plugin",
                    plugin,
                    dependencies,
                )?);
            }
            let mut visited = BTreeSet::new();
            let mut order = Vec::new();
            snapshot.resolve_references(
                options,
                &path,
                &mut vec![path.clone()],
                &mut visited,
                &mut order,
                dependencies,
            )?;
            snapshot.referenced.extend(visited);
            snapshot.entries.insert(path, order);
        }
        snapshot.inputs.sort();
        snapshot.inputs.dedup();
        if options.project_root.is_some() {
            snapshot.restricted_dependencies = dependencies
                .iter()
                .filter_map(|path| fs::canonicalize(path).ok().map(|target| (path.clone(), target)))
                .collect();
        }
        Ok(snapshot)
    }

    fn authored_output(&self, compiler: &mut Compiler) -> Ref<'_, AuthoredStylesheetOutput> {
        if self.authored_output.borrow().is_none() {
            #[cfg(test)]
            self.authored_transforms.set(self.authored_transforms.get() + 1);
            self.authored_output.replace(Some(transform_authored_stylesheets(compiler, self)));
        }
        Ref::map(self.authored_output.borrow(), |output| {
            output.as_ref().expect("stylesheet output was initialized")
        })
    }

    fn resolved_input_targets_changed(&self) -> bool {
        self.input_targets.iter().any(|(path, (target, direct_source))| {
            match fs::canonicalize(path) {
                Ok(resolved) => &resolved != target,
                Err(error) => {
                    !direct_source
                        || error.kind() != io::ErrorKind::NotFound
                        || path.ancestors().any(is_symbolic_link)
                }
            }
        })
    }

    fn resolved_dependencies_changed(&self) -> bool {
        self.restricted_dependencies.iter().any(|(path, target)| {
            fs::canonicalize(path).map_or(true, |resolved| &resolved != target)
        })
    }

    fn load_file(&mut self, path: &Path) -> Result<&StylesheetFile, CliError> {
        use std::collections::btree_map::Entry;
        match self.files.entry(path.to_owned()) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => {
                let content = read_input_text(path, MAX_CLI_FILE_BYTES)?;
                let directives = extract_build_directives(&content)
                    .map_err(|error| extraction_error(path, error))?;
                Ok(entry.insert(StylesheetFile { content, directives }))
            }
        }
    }

    // Postorder traversal shares each file's contents across entries while
    // retaining each entry's own directive order and diamond deduplication.
    fn resolve_references(
        &mut self,
        options: &Options,
        path: &Path,
        visiting: &mut Vec<PathBuf>,
        visited: &mut BTreeSet<PathBuf>,
        order: &mut Vec<PathBuf>,
        dependencies: &mut BTreeSet<PathBuf>,
    ) -> Result<(), CliError> {
        const MAX_REFERENCE_DEPTH: usize = 32;
        if visiting.len() > MAX_REFERENCE_DEPTH {
            return Err(input_error(
                path,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "@reference chain exceeds the maximum depth of 32",
                ),
            ));
        }
        let references = self.load_file(path)?.directives.references.clone();
        for value in references {
            let resolved =
                resolve_stylesheet_path(options, path, "@reference", &value, dependencies)?;
            let resolved =
                if options.project_root.is_some() { resolved } else { stable_path(&resolved) };
            if visiting.contains(&resolved) {
                return Err(input_error(
                    &resolved,
                    io::Error::new(io::ErrorKind::InvalidInput, "circular @reference chain"),
                ));
            }
            if !visited.insert(resolved.clone()) {
                continue;
            }
            visiting.push(resolved.clone());
            self.resolve_references(options, &resolved, visiting, visited, order, dependencies)?;
            visiting.pop();
            order.push(resolved);
        }
        Ok(())
    }
}

fn input_error(path: &Path, source: io::Error) -> CliError {
    CliError::Io { path: path.to_owned(), source }
}

fn canonical_project_root(root: &Path) -> Result<PathBuf, CliError> {
    let canonical = fs::canonicalize(root).map_err(|source| input_error(root, source))?;
    if !canonical.is_dir() {
        return Err(usage(format!("--project-root must be a directory: {}", root.display())));
    }
    Ok(canonical)
}

fn resolve_stylesheet_path(
    options: &Options,
    stylesheet: &Path,
    directive: &str,
    value: &str,
    dependencies: &mut BTreeSet<PathBuf>,
) -> Result<PathBuf, CliError> {
    // Path::join keeps an absolute target absolute.
    let base = stylesheet.parent().unwrap_or_else(|| Path::new("."));
    let path = base.join(value);
    let Some(root) = &options.project_root else {
        dependencies.insert(stable_path(&path));
        return Ok(path);
    };
    let target = fs::canonicalize(&path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            let missing = stable_path(&path);
            if missing.starts_with(root) {
                // Subscribe to the missing in-root path without allowing it as input.
                dependencies.insert(missing);
            }
        }
        input_error(
            &path,
            io::Error::new(
                source.kind(),
                format!("{directive} in {}: {source}", stylesheet.display()),
            ),
        )
    })?;
    if !target.starts_with(root) {
        return Err(input_error(
            stylesheet,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{directive} target {} is outside --project-root {}",
                    target.display(),
                    root.display()
                ),
            ),
        ));
    }
    dependencies.insert(target.clone());
    // Watch the symlink entries as well as the resolved target, so replacing a
    // link triggers revalidation even when the old target still exists.
    for ancestor in path.ancestors() {
        if !is_symbolic_link(ancestor) {
            continue;
        }
        if let Some(alias) = link_entry(ancestor).filter(|alias| alias.starts_with(root)) {
            dependencies.insert(alias);
        }
    }
    Ok(target)
}

fn update_inline_sources(
    compiler: &mut Compiler,
    snapshot: &StylesheetSnapshot,
) -> Result<(), CliError> {
    for stylesheet in snapshot.entries.keys() {
        let mut index = 0_usize;
        for source in &snapshot.files[stylesheet].directives.sources {
            if let SourceDirective::Inline(content) = source {
                index += 1;
                let source_id = format!("{}#windrust-inline-{index}", source_id(stylesheet));
                compiler
                    .update_source(
                        SourceInput::new(SourceId::new(source_id.clone()), content.as_str())
                            .with_path(source_id),
                    )
                    .map_err(CliError::Compiler)?;
            }
        }
    }
    Ok(())
}

fn make_compiler(options: &Options, snapshot: &StylesheetSnapshot) -> Result<Compiler, CliError> {
    Ok(Compiler::new(load_compiler_config(options, snapshot)?))
}

fn load_compiler_config(
    options: &Options,
    snapshot: &StylesheetSnapshot,
) -> Result<CompilerConfig, CliError> {
    let mut file = options
        .config
        .as_ref()
        .map_or_else(|| Ok(ConfigFile::default()), windrust_config::load)
        .map_err(CliError::Config)?;
    for path in &snapshot.plugins {
        let metadata = fs::metadata(path).map_err(|error| {
            CliError::Config(ConfigError::Io {
                path: path.display().to_string(),
                message: error.to_string(),
            })
        })?;
        if !metadata.is_file() {
            return Err(CliError::Config(ConfigError::NotRegularFile {
                path: path.display().to_string(),
            }));
        }
        let plugin = windrust_config::load(path).map_err(CliError::Config)?;
        file.extend_with_plugin(&plugin);
    }
    let mode = options.mode.unwrap_or(file.serialization_mode());
    Ok(CompilerConfig::new()
        .with_theme(file.theme().clone())
        .with_utility_registry(file.utilities().clone())
        .with_variant_registry(file.variants().clone())
        .with_preset_name(file.preset().name())
        .with_browser_target(file.browser_target())
        .with_serialization_mode(mode))
}

fn reload_config(
    compiler: &mut Compiler,
    options: &Options,
    snapshot: &StylesheetSnapshot,
) -> Result<(), CliError> {
    compiler.replace_config(load_compiler_config(options, snapshot)?);
    snapshot.authored_output.replace(None);
    Ok(())
}

fn config_changed(event: &Event, config: Option<&Path>) -> bool {
    let Some(config) = config else {
        return false;
    };
    let config = stable_path(config);
    event.paths.iter().any(|path| stable_path(path) == config)
}

const MAX_CLI_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn read_input_text(path: &Path, limit: u64) -> Result<String, CliError> {
    let map_io = |source| input_error(path, source);
    let not_regular =
        || map_io(io::Error::new(io::ErrorKind::InvalidInput, "input is not a regular file"));
    let too_large = || {
        map_io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("input exceeds the {limit} byte limit"),
        ))
    };
    let metadata = fs::metadata(path).map_err(map_io)?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    if metadata.len() > limit {
        return Err(too_large());
    }
    // Nonblocking open prevents a racing FIFO replacement from hanging Unix builds.
    #[cfg(unix)]
    let file = fs::File::from(
        rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|source| map_io(source.into()))?,
    );
    #[cfg(not(unix))]
    let file = fs::File::open(path).map_err(map_io)?;
    let metadata = file.metadata().map_err(map_io)?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    if metadata.len() > limit {
        return Err(too_large());
    }
    let mut content = String::new();
    file.take(limit.saturating_add(1)).read_to_string(&mut content).map_err(map_io)?;
    if content.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(content)
}

fn update_file(compiler: &mut Compiler, path: &Path) -> Result<(), CliError> {
    let content = read_input_text(path, MAX_CLI_FILE_BYTES)?;
    let stable_source_id = source_id(path);
    let source_id = SourceId::new(stable_source_id.clone());
    let candidates = extract_candidates(path, &content)?;
    compiler
        .update_source_with_candidates(
            SourceInput::new(source_id, content).with_path(stable_source_id),
            candidates,
        )
        .map_err(CliError::Compiler)
}

fn extract_candidates(
    path: &Path,
    content: &str,
) -> Result<Vec<windrust_compiler::CandidateInput>, CliError> {
    validate_source_len(content.len()).map_err(|error| extraction_error(path, error))?;
    let extension =
        path.extension().and_then(|extension| extension.to_str()).map(str::to_ascii_lowercase);
    let candidates = match extension.as_deref() {
        Some("js") | Some("mjs") | Some("cjs") => extract_swc(content, SwcSourceKind::JavaScript)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| (candidate.raw(), candidate.span(), false))
            .collect::<Vec<_>>(),
        Some("jsx") | Some("mjsx") | Some("cjsx") => extract_swc(content, SwcSourceKind::Jsx)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| (candidate.raw(), candidate.span(), false))
            .collect::<Vec<_>>(),
        Some("ts") | Some("mts") | Some("cts") => extract_swc(content, SwcSourceKind::TypeScript)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| (candidate.raw(), candidate.span(), false))
            .collect::<Vec<_>>(),
        Some("tsx") | Some("mtsx") | Some("ctsx") => extract_swc(content, SwcSourceKind::Tsx)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| (candidate.raw(), candidate.span(), false))
            .collect::<Vec<_>>(),
        Some("vue") => extract_for_framework(content, Framework::Vue)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| {
                (candidate.raw(), candidate.span(), candidate.needs_html_attribute_decoding())
            })
            .collect::<Vec<_>>(),
        Some("svelte") => extract_for_framework(content, Framework::Svelte)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| {
                (candidate.raw(), candidate.span(), candidate.needs_html_attribute_decoding())
            })
            .collect::<Vec<_>>(),
        Some("astro") => extract_for_framework(content, Framework::Astro)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| {
                (candidate.raw(), candidate.span(), candidate.needs_html_attribute_decoding())
            })
            .collect::<Vec<_>>(),
        _ => extract_for_framework(content, Framework::Html)
            .map_err(|error| extraction_error(path, error))?
            .into_iter()
            .map(|candidate| {
                (candidate.raw(), candidate.span(), candidate.needs_html_attribute_decoding())
            })
            .collect::<Vec<_>>(),
    };
    let mode = match extension.as_deref() {
        Some("js") | Some("mjs") | Some("cjs") | Some("jsx") | Some("mjsx") | Some("cjsx")
        | Some("ts") | Some("mts") | Some("cts") | Some("tsx") | Some("mtsx") | Some("ctsx") => {
            ExtractionMode::Ast
        }
        _ => ExtractionMode::Static,
    };
    Ok(candidates
        .into_iter()
        .map(|(raw, span, html_attribute)| {
            windrust_compiler::CandidateInput::new(raw, span)
                .with_extraction_mode(mode)
                .with_html_attribute(html_attribute)
        })
        .collect())
}

fn emit(
    compiler: &mut Compiler,
    options: &Options,
    snapshot: &StylesheetSnapshot,
) -> Result<(), CliError> {
    emit_inner(compiler, options, snapshot, false).map(|_| ())
}

/// Emits during watch, preserving output when the snapshot has diagnostics.
fn emit_watch(
    compiler: &mut Compiler,
    options: &Options,
    snapshot: &StylesheetSnapshot,
) -> Result<bool, CliError> {
    emit_inner(compiler, options, snapshot, true)
}

fn emit_inner(
    compiler: &mut Compiler,
    options: &Options,
    snapshot: &StylesheetSnapshot,
    watch: bool,
) -> Result<bool, CliError> {
    let result = compiler.build();
    let stylesheet = snapshot.authored_output(compiler);
    let failed = result
        .diagnostics()
        .iter()
        .chain(stylesheet.diagnostics.iter())
        .any(|diagnostic| diagnostic.severity() == Severity::Error);
    for diagnostic in result.diagnostics().iter().chain(stylesheet.diagnostics.iter()) {
        let source = diagnostic.source().map_or_else(|| "<source>".to_owned(), ToString::to_string);
        let span = diagnostic
            .span()
            .map_or_else(String::new, |span| format!(":{}..{}", span.start(), span.end()));
        eprintln!("{}{}: {} [{}]", source, span, diagnostic.message(), diagnostic.code());
        if let Some(help) = diagnostic.help() {
            eprintln!("  help: {help}");
        }
    }
    if options.stats {
        let stats = result.stats();
        eprintln!(
            "stats: sources_scanned={} bytes_scanned={} candidates_found={} unique_candidates={} candidates_parsed={} cache_hits={} rules_generated={} rules_removed={}",
            stats.sources_scanned(),
            stats.bytes_scanned(),
            stats.candidates_found(),
            stats.unique_candidates(),
            stats.candidates_parsed(),
            stats.cache_hits(),
            stats.rules_generated(),
            stats.rules_removed(),
        );
    }
    if failed {
        return if watch { Ok(false) } else { Err(CliError::Diagnostics) };
    }
    let mode = compiler.config().serialization_mode();
    let css =
        combine_output_css(&stylesheet.css, result.css(), mode, stylesheet.uses_composable_reset);
    if let Some(path) = &options.output {
        write_output_file(path, css.as_bytes())?;
    } else {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(css.as_bytes())
            .and_then(|_| stdout.write_all(b"\n"))
            .map_err(stdout_error)?;
    }
    Ok(true)
}

struct AuthoredStylesheetOutput {
    css: String,
    diagnostics: Vec<windrust_diagnostics::Diagnostic>,
    uses_composable_reset: bool,
}

fn combine_output_css(
    stylesheet_css: &str,
    generated_css: &str,
    mode: CssSerializationMode,
    stylesheet_uses_composable_reset: bool,
) -> String {
    if stylesheet_css.is_empty() {
        return generated_css.to_owned();
    }
    let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
    let needs_reset_layer_order = generated_css.starts_with("@layer utilitycss-reset{")
        || generated_css.starts_with("@layer utilitycss-reset {")
        || stylesheet_uses_composable_reset;
    if generated_css.is_empty() {
        if !needs_reset_layer_order {
            return stylesheet_css.to_owned();
        }
        let prefix_len = leading_charset_prefix_len(stylesheet_css);
        let (charset_prefix, stylesheet_body) = stylesheet_css.split_at(prefix_len);
        return format!(
            "{charset_prefix}@layer {COMPOSABLE_RESET_LAYER};{separator}{stylesheet_body}"
        );
    }
    if !needs_reset_layer_order {
        return format!("{stylesheet_css}{separator}{generated_css}");
    }
    let prefix_len = leading_charset_prefix_len(stylesheet_css);
    let (charset_prefix, stylesheet_body) = stylesheet_css.split_at(prefix_len);
    format!(
        "{charset_prefix}@layer {COMPOSABLE_RESET_LAYER};{separator}{stylesheet_body}{separator}{generated_css}"
    )
}

fn leading_charset_prefix_len(css: &str) -> usize {
    let bom_len = if css.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let rest = &css[bom_len..];
    if rest.len() >= "@charset".len()
        && rest.as_bytes()[.."@charset".len()].eq_ignore_ascii_case(b"@charset")
    {
        if let Some(end) = rest.as_bytes().iter().position(|byte| *byte == b';') {
            return bom_len + end + 1;
        }
    }
    bom_len
}

fn transform_authored_stylesheets(
    compiler: &mut Compiler,
    snapshot: &StylesheetSnapshot,
) -> AuthoredStylesheetOutput {
    let mode = compiler.config().serialization_mode();
    let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
    let mut css = String::new();
    let mut diagnostics = Vec::new();
    let mut uses_composable_reset = false;
    for (path, references) in &snapshot.entries {
        // A stylesheet referenced by another entry composes without emission.
        if snapshot.referenced.contains(path) {
            continue;
        }
        let references = references
            .iter()
            .map(|reference| ReferenceStylesheet {
                source: SourceId::new(source_id(reference)),
                content: snapshot.files[reference].content.clone(),
            })
            .collect();
        let source_id = source_id(path);
        let output = transform_stylesheet(
            compiler,
            StylesheetInput::new(
                SourceId::new(source_id.clone()),
                snapshot.files[path].content.as_str(),
            )
            .with_path(source_id)
            .with_references(references),
        );
        if !css.is_empty() {
            css.push_str(separator);
        }
        uses_composable_reset |= output.uses_composable_reset();
        css.push_str(output.css());
        diagnostics.extend(output.diagnostics().iter().cloned());
    }
    AuthoredStylesheetOutput { css, diagnostics, uses_composable_reset }
}

fn collect_files(inputs: &[PathBuf], output: Option<&Path>) -> Result<Vec<PathBuf>, CliError> {
    let mut files = BTreeMap::new();
    for input in inputs {
        collect_path(input, output, &mut files)?;
    }
    Ok(files.into_keys().collect())
}

fn collect_path(
    path: &Path,
    output: Option<&Path>,
    files: &mut BTreeMap<PathBuf, ()>,
) -> Result<(), CliError> {
    let output = output.map(stable_path);
    // WalkDir visits the target of an explicit directory link, but its root
    // entry still reports a symlink. Resolve the input once so file and
    // directory targets obey exactly the same checks as direct inputs.
    let resolved;
    let path = if is_symbolic_link(path) {
        resolved = fs::canonicalize(path).map_err(|source| input_error(path, source))?;
        validate_linked_input(path, &resolved)?;
        resolved.as_path()
    } else {
        path
    };
    let mut entries = WalkDir::new(path).follow_links(false).follow_root_links(false).into_iter();
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| CliError::Io {
            path: error.path().map_or_else(|| path.to_owned(), Path::to_owned),
            source: io::Error::new(
                error.io_error().map_or(io::ErrorKind::Other, io::Error::kind),
                error,
            ),
        })?;
        if entry.depth() == 0 && entry.file_type().is_file() && !is_supported_source(entry.path()) {
            return Err(input_error(
                entry.path(),
                io::Error::new(io::ErrorKind::InvalidInput, "unsupported source file"),
            ));
        }
        if entry.depth() > 0
            && entry.file_type().is_dir()
            && is_ignored_directory(Path::new(entry.file_name()))
        {
            entries.skip_current_dir();
            continue;
        }
        if entry.file_type().is_file() && is_supported_source(entry.path()) {
            let target = stable_path(entry.path());
            if output.as_ref() != Some(&target) {
                files.insert(target, ());
            }
        } else if entry.depth() > 0
            && entry.file_type().is_symlink()
            && is_supported_source(entry.path())
        {
            // Do not silently expand a discovered symlink outside the input
            // directory (particularly for an authored @source directory).
            // Leave it untraversed and point callers to explicit inputs.
            eprintln!(
                "windrust: skipped linked source {}; pass it as an explicit input to follow it",
                entry.path().display()
            );
        }
    }
    Ok(())
}

fn validate_linked_input(alias: &Path, target: &Path) -> Result<(), CliError> {
    let metadata = fs::metadata(target).map_err(|source| input_error(alias, source))?;
    if metadata.is_dir() || (metadata.is_file() && is_supported_source(target)) {
        Ok(())
    } else {
        Err(input_error(
            alias,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "link target is not a supported source file or directory: {}",
                    target.display()
                ),
            ),
        ))
    }
}

fn is_supported_source(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "html"
            | "htm"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "mjsx"
            | "cjsx"
            | "ts"
            | "mts"
            | "cts"
            | "tsx"
            | "mtsx"
            | "ctsx"
            | "vue"
            | "svelte"
            | "astro"
            | "css"
    )
}

fn is_stylesheet(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
}

fn is_ignored_directory(path: &Path) -> bool {
    path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        matches!(
            name.to_ascii_lowercase().as_str(),
            ".git"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "coverage"
                | ".next"
                | ".nuxt"
                | ".svelte-kit"
        )
    })
}

fn stable_path(path: &Path) -> PathBuf {
    if let Ok(path) = fs::canonicalize(path) {
        return path;
    }
    // Deleted leaves no longer canonicalize. Resolve the deepest surviving
    // ancestor (including symlinks) and normalize only the missing suffix.
    let absolute = env::current_dir().map_or_else(|_| path.to_owned(), |cwd| cwd.join(path));
    for parent in absolute.ancestors().skip(1) {
        if let Ok(mut result) = fs::canonicalize(parent) {
            for part in absolute.strip_prefix(parent).unwrap_or(&absolute).components() {
                match part {
                    std::path::Component::ParentDir => {
                        result.pop();
                    }
                    std::path::Component::Normal(name) => result.push(name),
                    _ => {}
                }
            }
            return result;
        }
    }
    absolute
}

fn source_id(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn usage(message: impl Into<String>) -> CliError {
    CliError::Usage(message.into())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        fs, io,
        path::PathBuf,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use super::{
        collect_files, combine_output_css, config_changed, is_recoverable_watch_error, parse_cli,
        parse_options, refresh_sources, run, run_build, stable_path, CliError, Compiler,
        CompilerConfig, CssSerializationMode, Event, Options, StylesheetSnapshot,
    };
    use notify::EventKind;
    use windrust_compiler::{CompilerError, SourceInput};
    use windrust_config::ConfigError;
    use windrust_span::SourceId;

    fn make_compiler(options: &Options) -> Result<Compiler, CliError> {
        let snapshot = StylesheetSnapshot::load(options)?;
        super::make_compiler(options, &snapshot)
    }

    fn emit_watch(compiler: &mut Compiler, options: &Options) -> Result<bool, CliError> {
        let snapshot = StylesheetSnapshot::load(options)?;
        super::emit_watch(compiler, options, &snapshot)
    }

    fn handle_watch_batch(
        compiler: &mut Compiler,
        events: &[Event],
        options: &Options,
        known: &mut BTreeMap<PathBuf, ()>,
    ) -> Result<bool, CliError> {
        let Some(snapshot) = super::watch_snapshot(options, &mut Default::default())? else {
            return Ok(false);
        };
        let rebuild_stylesheets =
            events.iter().flat_map(|event| &event.paths).any(|path| super::is_stylesheet(path));
        super::handle_watch_batch(compiler, events, options, known, &snapshot, rebuild_stylesheets)
    }

    #[test]
    fn build_applies_stylesheet_plugins_and_source_directives() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-directives-{suffix}"));
        fs::create_dir_all(root.join("src")).expect("source directory is created");
        fs::write(
            root.join("plugin.json"),
            r#"{"theme":{"colors":{"plugin":"rebeccapurple"}},"utilities":{"plugin-card":{"type":"static","property":"display","value":"grid","order":10},"plugin-inline":{"type":"static","property":"display","value":"inline-grid","order":10}}}"#,
        )
        .expect("plugin is written");
        fs::write(
            root.join("app.css"),
            "@plugin \"./plugin.json\";
@source \"./src\";
@source inline(\"plugin-inline\");
",
        )
        .expect("stylesheet is written");
        fs::write(root.join("src/index.html"), "<div class=\"plugin-card bg-plugin\"></div>")
            .expect("source is written");
        fs::write(root.join("empty.html"), "").expect("empty input is written");
        let output = root.join("out.css");

        run([
            "build".to_owned(),
            root.join("empty.html").to_string_lossy().into_owned(),
            "--stylesheet".to_owned(),
            root.join("app.css").to_string_lossy().into_owned(),
            "--output".to_owned(),
            output.to_string_lossy().into_owned(),
        ])
        .expect("build succeeds");

        let css = fs::read_to_string(output).expect("output is readable");
        assert!(css.contains(".plugin-card{display:grid;}"));
        assert!(css.contains(".bg-plugin{background-color:rebeccapurple;}"));
        assert!(css.contains(".plugin-inline{display:inline-grid;}"));
        assert!(!css.contains("@plugin"));
        assert!(!css.contains("@source"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn project_root_rejects_outside_targets_for_each_path_directive() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let entry = project.join("app.css");
        fs::create_dir(&project).unwrap();
        fs::write(temp.path().join("outside.css"), ".outside { color: red; }").unwrap();
        fs::write(temp.path().join("plugin.json"), "{}").unwrap();
        fs::write(temp.path().join("outside.html"), "<p class=flex></p>").unwrap();

        for (directive, path) in [
            ("@source", "../outside.html"),
            ("@plugin", "../plugin.json"),
            ("@reference", "../outside.css"),
        ] {
            fs::write(&entry, format!(r#"{directive} "{path}";"#)).unwrap();
            let error = run([
                "build",
                "--project-root",
                project.to_str().unwrap(),
                "--stylesheet",
                entry.to_str().unwrap(),
            ])
            .unwrap_err();
            assert!(error.to_string().contains(directive), "{error}");
            assert!(error.to_string().contains("outside --project-root"), "{error}");
        }
    }

    #[test]
    fn build_rejects_nonregular_plugin_targets() {
        let temp = tempfile::tempdir().unwrap();
        let entry = temp.path().join("app.css");
        fs::create_dir(temp.path().join("plugin.json")).unwrap();
        fs::write(&entry, r#"@plugin "plugin.json";"#).unwrap();

        assert!(matches!(
            run(["build", "--stylesheet", entry.to_str().unwrap()]),
            Err(CliError::Config(ConfigError::NotRegularFile { .. }))
        ));
    }

    #[test]
    fn project_root_allows_in_root_cross_folder_references_and_rejects_nested_escapes() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let entry = project.join("src/app.css");
        let reference = project.join("recipes.css");
        let outside = temp.path().join("outside.css");
        let output = temp.path().join("out.css");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(
            &entry,
            r#"@reference "../recipes.css";
.primary { @apply recipe; }"#,
        )
        .unwrap();
        fs::write(&reference, ".recipe { @apply flex; }").unwrap();
        fs::write(&outside, ".recipe { @apply grid; }").unwrap();
        let build = ["--stylesheet", entry.to_str().unwrap(), "-o", output.to_str().unwrap()];
        let restricted = ["build", "--project-root", project.to_str().unwrap()];

        run(restricted.into_iter().chain(build)).unwrap();
        let previous = fs::read_to_string(&output).unwrap();
        assert!(previous.contains(".primary{display:flex;}"), "{previous}");

        fs::write(&reference, r#"@reference "../outside.css";"#).unwrap();
        let error = run(restricted.into_iter().chain(build)).unwrap_err();
        assert!(error.to_string().contains("outside --project-root"), "{error}");
        assert_eq!(fs::read_to_string(&output).unwrap(), previous);

        run(["build"].into_iter().chain(build)).unwrap();
        let css = fs::read_to_string(&output).unwrap();
        assert!(css.contains(".primary{display:grid;}"), "{css}");
    }

    #[cfg(unix)]
    #[test]
    fn project_root_checks_symlink_targets() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let entry = project.join("app.css");
        let outside = temp.path().join("outside.css");
        fs::create_dir(&project).unwrap();
        fs::write(&outside, ".recipe { @apply flex; }").unwrap();
        std::os::unix::fs::symlink(&outside, project.join("alias.css")).unwrap();
        fs::write(&entry, r#"@reference "alias.css";"#).unwrap();

        let error = run([
            "watch",
            "--once",
            "--project-root",
            project.to_str().unwrap(),
            "--stylesheet",
            entry.to_str().unwrap(),
        ])
        .unwrap_err();
        assert!(error.to_string().contains("outside --project-root"), "{error}");
    }

    #[test]
    fn bounded_input_read_accepts_the_limit_and_rejects_larger_files() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("app.css");
        fs::write(&input, "12345678").unwrap();
        assert_eq!(super::read_input_text(&input, 8).unwrap(), "12345678");

        fs::OpenOptions::new().write(true).open(&input).unwrap().set_len(9).unwrap();
        let error = super::read_input_text(&input, 8).unwrap_err();
        assert!(matches!(
            error,
            CliError::Io { source, .. } if source.kind() == io::ErrorKind::InvalidData
        ));
    }

    #[test]
    fn directive_discovery_and_emission_share_entry_and_reference_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let entry = temp.path().join("app.css");
        let reference = temp.path().join("recipes.css");
        fs::write(
            &entry,
            r#"@source inline("flex");
@reference "recipes.css";
.before { @apply recipe; }"#,
        )
        .unwrap();
        fs::write(&reference, ".recipe { @apply grid; }").unwrap();
        let mut options = watch_test_options(temp.path(), temp.path().join("out.css"));
        options.inputs.clear();
        options.stylesheet_inputs = vec![entry.clone()];
        let snapshot = StylesheetSnapshot::load(&options).unwrap();

        fs::write(
            &entry,
            r#"@source inline("block");
.after { @apply hidden; }"#,
        )
        .unwrap();
        fs::write(&reference, ".recipe { @apply flex; }").unwrap();
        let mut compiler = super::make_compiler(&options, &snapshot).unwrap();
        super::update_inline_sources(&mut compiler, &snapshot).unwrap();
        let authored = super::transform_authored_stylesheets(&mut compiler, &snapshot);

        assert!(compiler.build().css().contains(".flex{display:flex;}"));
        assert!(authored.css.contains(".before{display:grid;}"), "{}", authored.css);
        assert!(!authored.css.contains(".after"), "{}", authored.css);
    }

    #[test]
    fn build_resolves_reference_stylesheets_for_cross_file_composition() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-reference-{suffix}"));
        fs::create_dir_all(&root).expect("directory is created");
        fs::write(root.join("recipes.css"), ".btn { @apply flex hover:bg-red-500; }")
            .expect("reference is written");
        fs::write(root.join("app.css"), "@reference \"./recipes.css\";\n.primary { @apply btn; }")
            .expect("stylesheet is written");
        fs::write(root.join("empty.html"), "").expect("empty input is written");
        let output = root.join("out.css");

        run([
            "build".to_owned(),
            root.join("empty.html").to_string_lossy().into_owned(),
            "--stylesheet".to_owned(),
            root.join("app.css").to_string_lossy().into_owned(),
            "--output".to_owned(),
            output.to_string_lossy().into_owned(),
        ])
        .expect("build succeeds");

        let css = fs::read_to_string(output).expect("output is readable");
        assert!(css.contains(".primary{display:flex;}"), "{css}");
        assert!(css.contains(".primary:hover"), "{css}");
        assert!(!css.contains(".btn"), "{css}");
        assert!(!css.contains("@reference"), "{css}");
    }

    #[test]
    fn build_dedupes_shared_references_and_excludes_them_from_emission() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-refdiamond-{suffix}"));
        fs::create_dir_all(&root).expect("directory is created");
        fs::write(root.join("base.css"), ".base { @apply flex; }").expect("base is written");
        fs::write(root.join("left.css"), "@reference \"./base.css\";\n.left { @apply base; }")
            .expect("left is written");
        fs::write(root.join("right.css"), "@reference \"./base.css\";\n.right { @apply base; }")
            .expect("right is written");
        fs::write(
            root.join("app.css"),
            "@reference \"./left.css\";\n@reference \"./right.css\";\n.app { @apply base left right; }",
        )
        .expect("app is written");
        fs::write(root.join("empty.html"), "").expect("empty input is written");
        let output = root.join("out.css");

        run([
            "build".to_owned(),
            root.join("empty.html").to_string_lossy().into_owned(),
            "--stylesheet".to_owned(),
            root.join("app.css").to_string_lossy().into_owned(),
            "--output".to_owned(),
            output.to_string_lossy().into_owned(),
        ])
        .expect("build succeeds");

        let css = fs::read_to_string(output).expect("output is readable");
        assert!(css.contains(".app{display:flex"), "{css}");
        // reference-only stylesheets are never emitted as standalone entries
        assert!(!css.contains(".base{"), "{css}");
        assert!(!css.contains(".left{"), "{css}");
    }

    #[test]
    fn build_rejects_excessively_deep_reference_chains() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-refdeep-{suffix}"));
        fs::create_dir_all(&root).expect("directory is created");
        for depth in 0..40 {
            let next = format!("chain{}.css", depth + 1);
            fs::write(
                root.join(format!("chain{depth}.css")),
                format!("@reference \"./{next}\";\n.c{depth} {{ @apply flex; }}"),
            )
            .expect("chain link is written");
        }
        fs::write(root.join("chain40.css"), ".c40 { @apply flex; }").expect("tail is written");
        fs::write(root.join("empty.html"), "").expect("empty input is written");
        let output = root.join("out.css");

        let result = run([
            "build".to_owned(),
            root.join("empty.html").to_string_lossy().into_owned(),
            "--stylesheet".to_owned(),
            root.join("chain0.css").to_string_lossy().into_owned(),
            "--output".to_owned(),
            output.to_string_lossy().into_owned(),
        ]);

        assert!(result.is_err(), "deep chains must error instead of overflowing the stack");
    }

    #[test]
    fn parses_build_options_and_positional_inputs() {
        let cli = parse_cli(vec!["--pretty".into(), "src".into(), "--stats".into()])
            .expect("arguments are valid");
        let options = parse_options(cli.command).expect("options are valid");

        assert_eq!(options.inputs, vec![PathBuf::from("src")]);
        assert_eq!(options.mode, Some(CssSerializationMode::Pretty));
        assert!(options.stats);
        assert!(!options.watch);
    }

    #[test]
    fn explicit_roots_override_ignored_ancestors_and_deleted_paths_use_the_same_key() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("build/dist");
        fs::create_dir_all(root.join("target")).unwrap();
        let file = root.join("page.html");
        fs::write(&file, "").unwrap();
        fs::write(root.join("target/generated.html"), "").unwrap();
        let key = stable_path(&file);
        assert_eq!(collect_files(std::slice::from_ref(&root), None).unwrap(), vec![key.clone()]);
        fs::remove_file(&file).unwrap();
        assert_eq!(stable_path(&root.join("target/../page.html")), key);
    }

    #[test]
    fn explicit_config_matches_watch_events_inside_an_ignored_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let config = root.join("build/settings.json");
        fs::create_dir(config.parent().unwrap()).unwrap();
        fs::write(&config, "{}").unwrap();
        let mut options = watch_test_options(&root, root.join("out.css"));
        options.config = Some(config.clone());

        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let watches = super::watch_inputs(&options, &snapshot);
        assert!(super::matches_watch(&config, &watches));
        let other = root.join("build/other.json");
        assert!(!super::matches_watch(&other, &watches));
    }

    #[test]
    fn failed_stylesheet_snapshot_tracks_new_dependencies_for_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let entry_dir = project.join("src");
        fs::create_dir_all(&entry_dir).unwrap();
        let entry = entry_dir.join("app.css");
        let output = root.join("out.css");
        let reference = project.join("shared/recipes.css");
        let mut options = watch_test_options(&root, output.clone());
        options.inputs.clear();
        options.stylesheet_inputs.push(entry.clone());
        options.project_root = Some(stable_path(&project));

        fs::write(&entry, ".button { @apply p-4; }").unwrap();
        let initial = StylesheetSnapshot::load(&options).unwrap();
        let mut compiler = super::make_compiler(&options, &initial).unwrap();
        super::emit_watch(&mut compiler, &options, &initial).unwrap();
        let last_good = fs::read_to_string(&output).unwrap();

        fs::write(&entry, "@reference \"../shared/recipes.css\"; .button { @apply recipe; }")
            .unwrap();
        let mut dependencies = std::collections::BTreeSet::new();
        assert!(super::watch_snapshot(&options, &mut dependencies).unwrap().is_none());
        let reference_key = stable_path(&reference);
        assert!(dependencies.contains(&reference_key));
        assert_eq!(
            super::subscription_root(&reference_key, false),
            (stable_path(&project).as_path(), notify::RecursiveMode::NonRecursive)
        );
        assert_eq!(fs::read_to_string(&output).unwrap(), last_good);

        let watches = vec![(reference_key, false)];
        fs::create_dir(reference.parent().unwrap()).unwrap();
        assert_eq!(
            super::subscription_root(&reference, false),
            (reference.parent().unwrap(), notify::RecursiveMode::NonRecursive)
        );
        fs::write(&reference, "@source unquoted;").unwrap();
        assert!(super::matches_watch(reference.parent().unwrap(), &watches));
        assert!(super::watch_snapshot(&options, &mut dependencies).unwrap().is_none());
        assert_eq!(fs::read_to_string(&output).unwrap(), last_good);

        fs::write(&reference, ".recipe { @apply p-8; }").unwrap();
        assert!(super::matches_watch(&reference, &watches));
        let repaired = super::watch_snapshot(&options, &mut dependencies).unwrap().unwrap();
        let event = Event::new(EventKind::Any).add_path(reference);
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event],
            &options,
            &mut BTreeMap::new(),
            &repaired,
            true,
        )
        .unwrap());
        assert!(fs::read_to_string(&output).unwrap().contains("padding:2rem"));
    }

    #[test]
    fn restricted_watch_does_not_record_a_missing_dependency_outside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let entry = project.join("app.css");
        fs::write(&entry, r#"@reference "../outside.css";"#).unwrap();
        let mut options = watch_test_options(temp.path(), temp.path().join("out.css"));
        options.inputs.clear();
        options.stylesheet_inputs.push(entry);
        options.project_root = Some(stable_path(&project));

        let mut dependencies = std::collections::BTreeSet::new();
        assert!(super::watch_snapshot(&options, &mut dependencies).unwrap().is_none());
        assert!(dependencies.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn restricted_watch_revalidates_a_dependency_replaced_by_a_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let entry = project.join("app.css");
        let reference = project.join("recipes.css");
        let outside = temp.path().join("outside.css");
        fs::write(&entry, r#"@reference "recipes.css";"#).unwrap();
        fs::write(&reference, ".recipe { @apply flex; }").unwrap();
        fs::write(&outside, ".recipe { @apply grid; }").unwrap();
        let mut options = watch_test_options(temp.path(), temp.path().join("out.css"));
        options.inputs.clear();
        options.stylesheet_inputs.push(entry);
        options.project_root = Some(stable_path(&project));

        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        assert!(!snapshot.resolved_dependencies_changed());
        fs::remove_file(&reference).unwrap();
        std::os::unix::fs::symlink(&outside, &reference).unwrap();

        assert!(snapshot.resolved_dependencies_changed());
        let mut dependencies = std::collections::BTreeSet::new();
        assert!(super::watch_snapshot(&options, &mut dependencies).unwrap().is_none());
        assert!(dependencies.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn restricted_watch_detects_an_existing_dependency_symlink_retargeted_outside_the_project() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = stable_path(temp.path());
        let project = root.join("project");
        fs::create_dir_all(project.join("inputs")).unwrap();
        let entry = project.join("app.css");
        let original = project.join("valid");
        fs::create_dir(&original).unwrap();
        let alias = project.join("inputs/recipes");
        symlink(&original, &alias).unwrap();
        fs::write(original.join("base.css"), ".recipe { @apply flex; }").unwrap();
        fs::write(&entry, r#"@reference "inputs/recipes/base.css";"#).unwrap();

        let mut options = watch_test_options(&root, root.join("out.css"));
        options.inputs.clear();
        options.stylesheet_inputs.push(entry);
        options.project_root = Some(project);
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        assert!(!snapshot.resolved_dependencies_changed());
        let watches = super::watch_inputs(&options, &snapshot);
        assert!(watches.contains(&(alias.clone(), false)));

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("base.css"), ".recipe { @apply grid; }").unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&outside, &alias).unwrap();
        assert!(super::matches_watch(&alias, &watches));
        assert!(snapshot.resolved_dependencies_changed());
        assert!(super::watch_snapshot(&options, &mut Default::default()).unwrap().is_none());

        fs::remove_file(&alias).unwrap();
        symlink(&original, &alias).unwrap();
        assert!(super::watch_snapshot(&options, &mut Default::default()).unwrap().is_some());
    }

    #[test]
    fn watches_referenced_stylesheets_and_reports_bad_nested_directives_with_their_path() {
        let temp = tempfile::tempdir().unwrap();
        let app = temp.path().join("src/app.css");
        let shared = temp.path().join("shared.css");
        let nested = temp.path().join("nested.css");
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, r#"@reference "../shared.css";"#).unwrap();
        fs::write(&shared, r#"@reference "nested.css";"#).unwrap();
        fs::write(&nested, ".button { @apply flex; }").unwrap();
        let mut options = watch_test_options(temp.path(), temp.path().join("out.css"));
        options.inputs.clear();
        options.stylesheet_inputs = vec![app];
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let watches = super::watch_inputs(&options, &snapshot);
        assert!(watches.contains(&(stable_path(&shared), false)));
        assert!(watches.contains(&(stable_path(&nested), false)));
        fs::write(&nested, "@source not-a-string;").unwrap();
        let Err(error) = StylesheetSnapshot::load(&options) else {
            panic!("invalid directive should fail snapshot discovery");
        };
        assert!(error.to_string().contains("nested.css"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn builds_explicit_linked_files_and_directories_without_following_nested_links() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let source_directory = temp.path().join("sources");
        fs::create_dir(&source_directory).unwrap();
        let file = source_directory.join("page.html");
        fs::write(&file, r#"<div class="flex"></div>"#).unwrap();
        let linked_file = temp.path().join("linked.html");
        symlink(&file, &linked_file).unwrap();
        let linked_directory = temp.path().join("linked-sources");
        symlink(&source_directory, &linked_directory).unwrap();
        let only_links = temp.path().join("only-links");
        fs::create_dir(&only_links).unwrap();
        symlink(&file, only_links.join("linked.html")).unwrap();
        let output = temp.path().join("out.css");

        for input in [linked_file, linked_directory] {
            run(["build", input.to_str().unwrap(), "-o", output.to_str().unwrap()]).unwrap();
            assert!(fs::read_to_string(&output).unwrap().contains(".flex{display:flex;}"));
        }
        assert!(collect_files(&[only_links], None).unwrap().is_empty());
        let broken = temp.path().join("broken.html");
        symlink(temp.path().join("missing.html"), &broken).unwrap();
        let error = collect_files(std::slice::from_ref(&broken), None).unwrap_err();
        assert!(error.to_string().contains("broken.html"));
    }

    #[test]
    fn watch_removes_deleted_explicit_source_and_keeps_surviving_sources_live() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let first = root.join("first.html");
        let second = root.join("second.html");
        let output = root.join("out.css");
        fs::write(&first, r#"<div class="flex"></div>"#).unwrap();
        fs::write(&second, r#"<div class="grid"></div>"#).unwrap();
        let mut options = watch_test_options(&first, output.clone());
        options.inputs.push(second.clone());

        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let mut compiler = super::make_compiler(&options, &snapshot).unwrap();
        let mut known = BTreeMap::new();
        assert!(
            refresh_sources(&mut compiler, &snapshot.inputs, Some(&output), &mut known).unwrap()
        );
        assert!(super::emit_watch(&mut compiler, &options, &snapshot).unwrap());
        assert!(fs::read_to_string(&output).unwrap().contains(".flex{display:flex;}"));

        let event = |path: &PathBuf| Event::new(EventKind::Any).add_path(path.clone());
        fs::remove_file(&first).unwrap();
        assert!(!snapshot.resolved_input_targets_changed());
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(&first)],
            &options,
            &mut known,
            &snapshot,
            false
        )
        .unwrap());
        let css = fs::read_to_string(&output).unwrap();
        assert!(!css.contains(".flex{"));
        assert!(css.contains(".grid{display:grid;}"));

        fs::write(&second, r#"<div class="block"></div>"#).unwrap();
        assert!(!snapshot.resolved_input_targets_changed());
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(&second)],
            &options,
            &mut known,
            &snapshot,
            false
        )
        .unwrap());
        let css = fs::read_to_string(&output).unwrap();
        assert!(css.contains(".block{display:block;}"));
        assert!(!css.contains(".grid{"));

        fs::write(&first, r#"<div class="flex"></div>"#).unwrap();
        assert!(!snapshot.resolved_input_targets_changed());
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(&first)],
            &options,
            &mut known,
            &snapshot,
            false
        )
        .unwrap());
        assert!(fs::read_to_string(&output).unwrap().contains(".flex{display:flex;}"));
        assert_eq!(known.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn watch_tracks_explicit_link_replacements_but_not_recursive_links() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source_dir = root.join("src");
        let output = root.join("out.css");
        fs::create_dir(&source_dir).unwrap();
        let first = root.join("first.html");
        let second = root.join("second.html");
        fs::write(&first, r#"<div class="flex"></div>"#).unwrap();
        fs::write(&second, r#"<div class="grid"></div>"#).unwrap();
        let alias = source_dir.join("explicit");
        let discovered = source_dir.join("discovered.html");
        symlink(&first, &alias).unwrap();
        symlink(&second, &discovered).unwrap();
        let discovered_dir = source_dir.join("discovered-directory");
        let real_dir = root.join("examples");
        fs::create_dir(&real_dir).unwrap();
        fs::write(real_dir.join("sample.html"), r#"<div class="block"></div>"#).unwrap();
        symlink(&real_dir, &discovered_dir).unwrap();

        let mut options = watch_test_options(&source_dir, output.clone());
        options.inputs.push(alias.clone());
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let watches = super::watch_inputs(&options, &snapshot);
        assert!(super::matches_watch(&alias, &watches));
        assert!(!super::matches_watch(&discovered, &watches));
        assert!(!super::matches_watch(&discovered_dir.join("sample.html"), &watches));
        assert!(super::matches_watch(&first, &watches));

        fs::remove_file(&alias).unwrap();
        symlink(&second, &alias).unwrap();
        assert!(snapshot.resolved_input_targets_changed());
        let mut compiler = super::make_compiler(&options, &snapshot).unwrap();
        let mut known = BTreeMap::new();
        let rebuilt = StylesheetSnapshot::load(&options).unwrap();
        assert!(!rebuilt.resolved_input_targets_changed());
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[Event::new(EventKind::Any).add_path(alias)],
            &options,
            &mut known,
            &rebuilt,
            true
        )
        .unwrap());
        assert!(fs::read_to_string(output).unwrap().contains(".grid{display:grid;}"));
        assert_eq!(known.into_keys().collect::<Vec<_>>(), vec![stable_path(&second)]);
    }

    #[test]
    fn collection_skips_binary_and_generated_directories_and_output_files() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-{suffix}"));
        let output = root.join("src/generated.html");
        fs::create_dir_all(root.join("src")).expect("test source directory is created");
        fs::create_dir_all(root.join("node_modules/pkg")).expect("ignored directory is created");
        fs::create_dir_all(root.join("target")).expect("ignored directory is created");
        fs::write(root.join("src/input.html"), "<div class=\"p-4\"></div>")
            .expect("source is written");
        fs::write(&output, "p-4{padding:1rem}").expect("generated output is written");
        fs::write(root.join("src/image.bin"), [0_u8, 159, 146, 150]).expect("binary is written");
        fs::write(root.join("node_modules/pkg/ignored.html"), "p-8")
            .expect("ignored source is written");
        fs::write(root.join("target/ignored.html"), "p-8").expect("ignored source is written");

        let files =
            collect_files(std::slice::from_ref(&root), Some(&output)).expect("collection succeeds");
        assert_eq!(files, vec![stable_path(&root.join("src/input.html"))]);

        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn declares_reset_layer_before_authored_layers() {
        let combined = combine_output_css(
            "@layer components{.button{--tw-translate-x:1rem;}}",
            "@layer utilitycss-reset{*, ::before, ::after{--tw-translate-x:0;}}.translate-y-4{--tw-translate-y:1rem;}",
            CssSerializationMode::Minified,
            true,
        );

        assert!(combined.starts_with("@layer utilitycss-reset;@layer components{"));
        assert!(
            combined.find("@layer utilitycss-reset;").expect("layer order is declared")
                < combined.find("@layer components{").expect("authored layer is emitted")
        );

        let pretty = combine_output_css(
            "@layer components { .button { --tw-translate-x: 1rem; } }",
            "@layer utilitycss-reset {\n  *, ::before, ::after { --tw-translate-x: 0; }\n}",
            CssSerializationMode::Pretty,
            true,
        );
        assert!(pretty.starts_with("@layer utilitycss-reset;\n@layer components {"));

        let encoded = combine_output_css(
            "\u{feff}@charset \"utf-8\";@layer components{.button{--tw-translate-x:1rem;}}",
            "@layer utilitycss-reset{*, ::before, ::after{--tw-translate-x:0;}}",
            CssSerializationMode::Minified,
            true,
        );
        assert!(encoded
            .starts_with("\u{feff}@charset \"utf-8\";@layer utilitycss-reset;@layer components{"));
    }

    #[test]
    fn reset_layer_precedes_layered_styles_from_multiple_files() {
        let combined = combine_output_css(
            "@layer components{.first{color:red;}}@layer utilitycss-reset;@layer components{.second{--tw-translate-x:1rem;}}@layer utilitycss-reset{*, ::before, ::after{--tw-translate-x:0;}}",
            "",
            CssSerializationMode::Minified,
            true,
        );
        assert!(combined.starts_with("@layer utilitycss-reset;@layer components{.first"));

        let combined = combine_output_css(
            "@layer components{.first{color:red;}}@layer utilitycss-reset;@layer components{.second{--tw-translate-x:1rem;}}@layer utilitycss-reset{*, ::before, ::after{--tw-translate-x:0;}}",
            ".translate-y-4{--tw-translate-y:1rem;}",
            CssSerializationMode::Minified,
            true,
        );
        assert!(combined.starts_with("@layer utilitycss-reset;@layer components{.first"));
    }

    #[test]
    fn author_layer_order_is_preserved_without_a_generated_reset() {
        let authored = "@layer base, utilitycss-reset;@layer base{.first{color:red;}}@layer utilitycss-reset{.second{color:blue;}}";
        let combined = combine_output_css(
            authored,
            ".p-4{padding:1rem;}",
            CssSerializationMode::Minified,
            false,
        );

        assert!(combined.starts_with(authored));
    }

    #[test]
    fn transforms_css_inputs_separately_from_candidate_sources() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-stylesheet-{suffix}"));
        fs::create_dir_all(&root).expect("test directory is created");
        let stylesheet = root.join("app.css");
        fs::write(&stylesheet, ".button { @apply flex p-4; }").expect("stylesheet is written");
        let options = Options {
            inputs: Vec::new(),
            stylesheet_inputs: vec![stylesheet],
            output: None,
            mode: Some(CssSerializationMode::Minified),
            config: None,
            project_root: None,
            stats: false,
            watch: false,
            once: false,
            interval: std::time::Duration::from_millis(250),
        };
        let mut compiler = Compiler::new(CompilerConfig::new());

        let snapshot = StylesheetSnapshot::load(&options).expect("stylesheet loads");
        let output = super::transform_authored_stylesheets(&mut compiler, &snapshot);

        assert_eq!(output.css, ".button{display:flex;padding:1rem;}");
        assert!(output.diagnostics.is_empty());
        assert_eq!(compiler.source_count(), 0);
        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn browser_warnings_do_not_fail_apply_builds() {
        let root = watch_test_root("warning-build");
        let stylesheet = root.join("app.css");
        let output_path = root.join("out.css");
        fs::write(&stylesheet, ".button { @apply translate-x-4; }").expect("stylesheet is written");
        let options = Options {
            inputs: Vec::new(),
            stylesheet_inputs: vec![stylesheet],
            output: Some(output_path.clone()),
            mode: Some(CssSerializationMode::Minified),
            config: None,
            project_root: None,
            stats: false,
            watch: false,
            once: false,
            interval: Duration::from_millis(250),
        };
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_browser_target(windrust_compiler::BrowserTarget::Safari15),
        );

        let snapshot = StylesheetSnapshot::load(&options).expect("stylesheet loads");
        super::emit(&mut compiler, &options, &snapshot)
            .expect("browser warnings do not fail the build");
        assert!(output_path.exists());
        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn config_watch_reload_replaces_theme_without_restarting_the_compiler() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-config-watch-{suffix}"));
        fs::create_dir_all(&root).expect("test directory is created");
        let config_path = root.join("windrust.json");
        fs::write(&config_path, r#"{"theme":{"colors":{"brand":"red"}}}"#)
            .expect("initial config is written");
        let options = Options {
            inputs: Vec::new(),
            stylesheet_inputs: Vec::new(),
            output: None,
            mode: None,
            config: Some(config_path.clone()),
            project_root: None,
            stats: false,
            watch: true,
            once: false,
            interval: Duration::from_millis(250),
        };
        let mut compiler = make_compiler(&options).expect("initial config loads");
        compiler
            .update_source(SourceInput::new(SourceId::new("inline"), "bg-brand"))
            .expect("source is valid");
        assert!(compiler.build().css().contains("background-color:red"));

        fs::write(&config_path, r#"{"theme":{"colors":{"brand":"blue"}}}"#)
            .expect("updated config is written");
        let mut event = Event::new(EventKind::Any);
        event.paths.push(config_path.clone());
        assert!(config_changed(&event, options.config.as_deref()));
        let snapshot = StylesheetSnapshot::load(&options).expect("snapshot loads");
        super::reload_config(&mut compiler, &options, &snapshot).expect("updated config loads");

        assert!(compiler.build().css().contains("background-color:blue"));
        fs::remove_dir_all(root).expect("test directory is removed");
    }

    fn watch_test_options(root: &std::path::Path, output: PathBuf) -> Options {
        Options {
            inputs: vec![root.to_owned()],
            stylesheet_inputs: Vec::new(),
            output: Some(output),
            mode: Some(CssSerializationMode::Minified),
            config: None,
            project_root: None,
            stats: false,
            watch: true,
            once: false,
            interval: Duration::from_millis(250),
        }
    }

    fn watch_test_root(name: &str) -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-{name}-{suffix}"));
        fs::create_dir_all(&root).expect("test directory is created");
        root
    }

    #[test]
    fn watch_reuses_authored_output_until_configuration_or_reference_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let stylesheet = root.join("style.css");
        let reference = root.join("recipe.css");
        let source = root.join("index.html");
        let config = root.join("windrust.json");
        let output = root.join("out.css");
        fs::write(&stylesheet, r#"@reference "./recipe.css"; .page { @apply recipe; }"#).unwrap();
        fs::write(&reference, ".recipe { @apply bg-brand; }").unwrap();
        fs::write(&config, r#"{"theme":{"colors":{"brand":"red"}}}"#).unwrap();
        fs::write(&source, r#"<div class="flex"></div>"#).unwrap();

        let mut options = watch_test_options(root, output.clone());
        options.config = Some(config.clone());
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let mut compiler = super::make_compiler(&options, &snapshot).unwrap();
        let mut known = BTreeMap::new();
        assert!(
            refresh_sources(&mut compiler, &snapshot.inputs, Some(&output), &mut known).unwrap()
        );
        assert!(super::emit_watch(&mut compiler, &options, &snapshot).unwrap());
        assert_eq!(snapshot.authored_transforms.get(), 1);
        assert!(fs::read_to_string(&output).unwrap().contains(".page{background-color:red;}"));

        let event = |path| Event::new(EventKind::Any).add_path(path);
        fs::write(&source, r#"<div class="grid"></div>"#).unwrap();
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(source)],
            &options,
            &mut known,
            &snapshot,
            false
        )
        .unwrap());
        assert_eq!(snapshot.authored_transforms.get(), 1);
        let css = fs::read_to_string(&output).unwrap();
        assert!(css.contains(".page{background-color:red;}"));
        assert!(css.contains(".grid{display:grid;}"));
        assert!(!css.contains(".flex{"));

        fs::write(&config, r#"{"theme":{"colors":{"brand":"blue"}}}"#).unwrap();
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(config)],
            &options,
            &mut known,
            &snapshot,
            false
        )
        .unwrap());
        assert_eq!(snapshot.authored_transforms.get(), 2);
        assert!(fs::read_to_string(&output).unwrap().contains(".page{background-color:blue;}"));

        fs::write(&reference, ".recipe { @apply block; }").unwrap();
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(reference)],
            &options,
            &mut known,
            &snapshot,
            true
        )
        .unwrap());
        assert_eq!(snapshot.authored_transforms.get(), 1);
        assert!(fs::read_to_string(&output).unwrap().contains(".page{display:block;}"));
    }

    #[test]
    fn stylesheet_rebuild_retries_with_repaired_configuration_on_the_same_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let stylesheet = root.join("style.css");
        let config = root.join("windrust.json");
        let output = root.join("out.css");
        fs::write(&stylesheet, ".page { @apply bg-brand; }").unwrap();
        fs::write(&config, "{}").unwrap();

        let mut options = watch_test_options(root, output.clone());
        options.config = Some(config.clone());
        let snapshot = StylesheetSnapshot::load(&options).unwrap();
        let mut compiler = Compiler::default();
        let mut known = BTreeMap::new();
        let event = |path| Event::new(EventKind::Any).add_path(path);
        assert!(!super::handle_watch_batch(
            &mut compiler,
            &[event(stylesheet)],
            &options,
            &mut known,
            &snapshot,
            true
        )
        .unwrap());
        assert!(!output.exists());
        assert_eq!(snapshot.authored_transforms.get(), 1);

        fs::write(&config, r#"{"theme":{"colors":{"brand":"blue"}}}"#).unwrap();
        assert!(super::handle_watch_batch(
            &mut compiler,
            &[event(config)],
            &options,
            &mut known,
            &snapshot,
            true
        )
        .unwrap());
        assert_eq!(snapshot.authored_transforms.get(), 2);
        assert!(fs::read_to_string(output).unwrap().contains(".page{background-color:blue;}"));
    }

    #[test]
    fn htm_sources_are_collected_like_html() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("windrust-cli-htm-{suffix}"));
        fs::create_dir_all(&root).expect("test directory is created");
        for name in ["page.html", "lower.htm", "upper.HTM", "notes.txt"] {
            fs::write(root.join(name), "<div></div>").expect("fixture is written");
        }

        let files = collect_files(std::slice::from_ref(&root), None).expect("inputs collect");
        let names = files
            .iter()
            .map(|path| path.file_name().expect("file has a name").to_owned())
            .collect::<Vec<_>>();
        for expected in ["page.html", "lower.htm", "upper.HTM"] {
            assert!(names.iter().any(|name| name == expected), "collects {expected}: {names:?}");
        }
        assert!(!names.iter().any(|name| name == "notes.txt"), "skips txt: {names:?}");

        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn watch_error_classification_matches_recovery_policy() {
        assert!(is_recoverable_watch_error(&CliError::Compiler(CompilerError::EmptySourceId)));
        assert!(is_recoverable_watch_error(&super::extraction_error(
            std::path::Path::new("input.html"),
            io::Error::new(io::ErrorKind::InvalidData, "too large"),
        )));
        assert!(is_recoverable_watch_error(&CliError::Diagnostics));
        assert!(is_recoverable_watch_error(&CliError::Io {
            path: PathBuf::from("input.html"),
            source: io::Error::new(io::ErrorKind::InvalidData, "undecodable bytes"),
        }));

        assert!(!is_recoverable_watch_error(&CliError::Usage("broken".to_owned())));
        assert!(is_recoverable_watch_error(&CliError::Config(ConfigError::InvalidJson(
            "broken".to_owned()
        ))));
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            assert!(!is_recoverable_watch_error(&CliError::Io {
                path: PathBuf::from("input.html"),
                source: io::Error::new(kind, "environmental failure"),
            }));
        }
    }

    #[test]
    fn extraction_errors_retain_path_and_swc_source() {
        use std::error::Error;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("invalid.js");
        fs::write(&path, "const x = ;").unwrap();
        let error = super::update_file(&mut Compiler::default(), &path).unwrap_err();
        assert_eq!(error.to_string().matches(&path.display().to_string()).count(), 1);
        let source = error.source().expect("underlying error");
        assert!(source.downcast_ref::<windrust_swc::ExtractionError>().is_some());
    }

    #[test]
    fn watch_batch_survives_invalid_edits_and_keeps_last_good_output() {
        let root = watch_test_root("watch-invalid");
        let input = root.join("input.html");
        let output = root.join("output.css");
        fs::write(&input, "<div class=\"p-4\"></div>").expect("seed input is written");
        let options = watch_test_options(&root, output.clone());
        let mut compiler = make_compiler(&options).expect("default config loads");
        let mut known = BTreeMap::new();
        refresh_sources(&mut compiler, &options.inputs, options.output.as_deref(), &mut known)
            .expect("initial load succeeds");
        assert!(emit_watch(&mut compiler, &options).expect("initial emit succeeds"));
        let last_good = fs::read_to_string(&output).expect("output is written");
        assert!(last_good.contains("padding:1rem"), "initial css: {last_good}");

        fs::write(&input, "<div class=\"p-[]\"></div>").expect("invalid edit is written");
        let mut event = Event::new(EventKind::Any);
        event.paths.push(input.clone());
        assert!(
            !handle_watch_batch(&mut compiler, &[event], &options, &mut known)
                .expect("invalid edits do not stop the watcher"),
            "diagnostics must not rewrite output"
        );
        assert_eq!(
            fs::read_to_string(&output).expect("output is readable"),
            last_good,
            "last-known-good output stays intact"
        );

        fs::write(&input, "<div class=\"p-8\"></div>").expect("fixed edit is written");
        let mut event = Event::new(EventKind::Any);
        event.paths.push(input.clone());
        assert!(
            handle_watch_batch(&mut compiler, &[event], &options, &mut known)
                .expect("fixed edits rebuild"),
            "fixed edits rewrite output"
        );
        let rebuilt = fs::read_to_string(&output).expect("output is rewritten");
        assert!(rebuilt.contains("padding:2rem"), "rebuilt css: {rebuilt}");

        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn watch_batch_reports_undecodable_sources_without_stopping() {
        let root = watch_test_root("watch-binary");
        let input = root.join("input.html");
        let output = root.join("output.css");
        fs::write(&input, "<div class=\"p-4\"></div>").expect("seed input is written");
        let options = watch_test_options(&root, output.clone());
        let mut compiler = make_compiler(&options).expect("default config loads");
        let mut known = BTreeMap::new();
        refresh_sources(&mut compiler, &options.inputs, options.output.as_deref(), &mut known)
            .expect("initial load succeeds");
        emit_watch(&mut compiler, &options).expect("initial emit succeeds");
        let last_good = fs::read_to_string(&output).expect("output is written");

        fs::write(&input, [0xff_u8, 0xfe, 0x00, 0x28]).expect("binary edit is written");
        let mut event = Event::new(EventKind::Any);
        event.paths.push(input.clone());
        handle_watch_batch(&mut compiler, &[event], &options, &mut known)
            .expect("undecodable edits do not stop the watcher");
        assert_eq!(
            fs::read_to_string(&output).expect("output is readable"),
            last_good,
            "last-known-good output stays intact"
        );

        fs::remove_dir_all(root).expect("test directory is removed");
    }

    #[test]
    fn build_with_invalid_candidates_keeps_existing_css_and_does_not_create_output() {
        let directory = tempfile::tempdir().expect("test directory is created");
        let input = directory.path().join("input.html");
        let output = directory.path().join("output.css");
        let options = watch_test_options(directory.path(), output.clone());
        fs::write(&input, "<div class=\"p-4\"></div>").expect("input is written");
        run_build(&options).expect("initial build succeeds");
        let last_good = fs::read(&output).expect("output is written");

        fs::write(&input, "<div class=\"p-[]\"></div>").expect("bad edit is written");
        assert!(matches!(run_build(&options), Err(CliError::Diagnostics)));
        assert_eq!(fs::read(&output).expect("output is still readable"), last_good);
        fs::remove_file(&output).expect("output is removed");
        assert!(matches!(run_build(&options), Err(CliError::Diagnostics)));
        assert!(!output.exists());
    }

    #[test]
    fn watch_rebuilds_after_an_explicit_stylesheet_is_deleted_and_recreated() {
        let directory = tempfile::tempdir().expect("test directory is created");
        let stylesheet = directory.path().join("entry.css");
        let output = directory.path().join("output.css");
        let mut options = watch_test_options(directory.path(), output.clone());
        options.inputs.clear();
        options.stylesheet_inputs.push(stylesheet.clone());
        fs::write(&stylesheet, ".entry { @apply p-4; }").expect("stylesheet is written");
        let mut compiler = make_compiler(&options).expect("initial configuration loads");
        let mut known = BTreeMap::new();
        emit_watch(&mut compiler, &options).expect("initial emit succeeds");
        let last_good = fs::read(&output).expect("output is written");
        assert!(String::from_utf8_lossy(&last_good).contains("padding:1rem"));

        fs::remove_file(&stylesheet).expect("stylesheet is deleted");
        let event = Event::new(EventKind::Any).add_path(stylesheet.clone());
        assert!(!handle_watch_batch(
            &mut compiler,
            std::slice::from_ref(&event),
            &options,
            &mut known
        )
        .expect("deleted entry does not stop the watcher"));
        assert_eq!(fs::read(&output).expect("output is still readable"), last_good);

        fs::write(&stylesheet, [0xff_u8]).expect("bad stylesheet is written");
        assert!(!handle_watch_batch(
            &mut compiler,
            std::slice::from_ref(&event),
            &options,
            &mut known
        )
        .expect("broken entry does not stop the watcher"));
        assert_eq!(fs::read(&output).expect("output is still readable"), last_good);

        fs::write(&stylesheet, ".entry { @apply p-8; }").expect("stylesheet is restored");
        assert!(handle_watch_batch(&mut compiler, &[event], &options, &mut known)
            .expect("restored entry rebuilds"));
        assert!(fs::read_to_string(&output).expect("output is rebuilt").contains("padding:2rem"));
    }

    #[test]
    fn watch_keeps_last_output_when_an_edited_source_directive_has_an_unsupported_file() {
        let directory = tempfile::tempdir().expect("test directory is created");
        let stylesheet = directory.path().join("entry.css");
        let output = directory.path().join("output.css");
        let mut options = watch_test_options(directory.path(), output.clone());
        options.inputs.clear();
        options.stylesheet_inputs.push(stylesheet.clone());
        fs::write(directory.path().join("notes.txt"), "notes").unwrap();
        fs::write(&stylesheet, ".entry { @apply p-4; }").unwrap();
        let mut compiler = make_compiler(&options).unwrap();
        let mut known = BTreeMap::new();
        assert!(emit_watch(&mut compiler, &options).unwrap());
        let last_good = fs::read(&output).unwrap();

        let event = Event::new(EventKind::Any).add_path(stylesheet.clone());
        fs::write(&stylesheet, r#"@source "notes.txt"; .entry { @apply p-8; }"#).unwrap();
        assert!(!handle_watch_batch(
            &mut compiler,
            std::slice::from_ref(&event),
            &options,
            &mut known,
        )
        .unwrap());
        assert_eq!(fs::read(&output).unwrap(), last_good);

        fs::write(&stylesheet, ".entry { @apply p-8; }").unwrap();
        assert!(handle_watch_batch(&mut compiler, &[event], &options, &mut known).unwrap());
        assert!(fs::read_to_string(output).unwrap().contains("padding:2rem"));
    }

    #[test]
    fn watch_keeps_the_previous_configuration_until_a_bad_edit_is_fixed() {
        let directory = tempfile::tempdir().expect("test directory is created");
        let config = directory.path().join("windrust.json");
        let input = directory.path().join("input.html");
        let output = directory.path().join("output.css");
        let mut options = watch_test_options(directory.path(), output.clone());
        options.config = Some(config.clone());
        fs::write(&config, r#"{"theme":{"colors":{"brand":"red"}}}"#).expect("config is written");
        fs::write(&input, "<div class=\"bg-brand\"></div>").expect("input is written");
        let mut compiler = make_compiler(&options).expect("initial configuration loads");
        let mut known = BTreeMap::new();
        refresh_sources(&mut compiler, &options.inputs, options.output.as_deref(), &mut known)
            .expect("initial load succeeds");
        emit_watch(&mut compiler, &options).expect("initial emit succeeds");
        let last_good = fs::read(&output).expect("output is written");

        fs::write(&config, "{").expect("bad config is written");
        let event = Event::new(EventKind::Any).add_path(config.clone());
        assert!(!handle_watch_batch(
            &mut compiler,
            std::slice::from_ref(&event),
            &options,
            &mut known
        )
        .expect("invalid config does not stop the watcher"));
        assert_eq!(fs::read(&output).expect("output is still readable"), last_good);
        assert!(compiler.build().css().contains("background-color:red"));

        fs::write(&config, r#"{"theme":{"colors":{"brand":"blue"}}}"#).expect("config is repaired");
        assert!(handle_watch_batch(&mut compiler, &[event], &options, &mut known)
            .expect("fixed config rebuilds"));
        assert!(fs::read_to_string(&output)
            .expect("output is rebuilt")
            .contains("background-color:blue"));
    }

    #[cfg(unix)]
    #[test]
    fn output_replacement_preserves_the_symlink_and_uses_a_new_file_with_the_same_mode() {
        use std::{
            io::Read,
            os::unix::fs::{symlink, PermissionsExt},
        };

        let directory = tempfile::tempdir().expect("test directory is created");
        let target = directory.path().join("actual.css");
        let alias = directory.path().join("output.css");
        fs::write(&target, "old CSS").expect("output is seeded");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).expect("mode is set");
        symlink(&target, &alias).expect("alias is created");
        let mut previous = fs::File::open(&target).expect("old output is opened");

        super::replace_output_file(&alias, b"new CSS").expect("output is replaced");
        assert_eq!(fs::read_link(&alias).expect("alias is preserved"), target);
        assert_eq!(fs::read_to_string(&alias).expect("new output is readable"), "new CSS");
        assert_eq!(
            fs::metadata(&alias).expect("mode is readable").permissions().mode() & 0o777,
            0o640
        );
        let mut old_contents = String::new();
        previous.read_to_string(&mut old_contents).expect("previous inode is readable");
        assert_eq!(old_contents, "old CSS");
    }

    #[test]
    fn watch_batch_propagates_environmental_failures() {
        let root = watch_test_root("watch-io-error");
        let options = watch_test_options(&root, root.join("missing-directory").join("output.css"));
        let mut compiler = make_compiler(&options).expect("default config loads");
        let mut known = BTreeMap::new();

        let error = handle_watch_batch(&mut compiler, &[], &options, &mut known)
            .expect_err("missing output directory stops the watcher");
        assert!(matches!(error, CliError::Io { .. }));

        fs::remove_dir_all(root).expect("test directory is removed");
    }
}
