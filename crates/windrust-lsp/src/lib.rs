//! IDE services for WindRust using the standard Language Server Protocol.
//!
//! The server keeps editor lifecycle state at the adapter boundary, delegates extraction and
//! semantics to the Rust compiler crates, and exposes diagnostics, completion, and hover data.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, OnceLock, Weak,
    },
    time::{Duration, Instant},
};

use tokio::sync::Mutex as AsyncMutex;
use tower_lsp::{
    jsonrpc::Result,
    lsp_types::{
        CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams,
        CompletionResponse, Diagnostic as LspDiagnostic, DiagnosticSeverity,
        DidChangeTextDocumentParams, DidChangeWatchedFilesParams,
        DidChangeWatchedFilesRegistrationOptions, DidCloseTextDocumentParams,
        DidOpenTextDocumentParams, Documentation, FileChangeType, FileEvent, FileSystemWatcher,
        Hover, HoverContents, HoverParams, InitializeParams, InitializeResult, InitializedParams,
        MarkedString, MessageType, Position, Range, Registration, ServerCapabilities,
        TextDocumentSyncCapability, TextDocumentSyncKind, Url,
    },
    Client, LanguageServer,
};
use windrust_compiler::{CandidateInput, Compiler, CompilerConfig, SourceInput};
use windrust_config::ConfigFile;
use windrust_diagnostics::Severity;
use windrust_extractor::{extract_for_framework, Framework};
use windrust_scanner::ExtractionMode;
use windrust_span::{SourceId, Span};
use windrust_swc::{ParsedSource, SourceKind as SwcSourceKind};

/// The server backend shared by all LSP requests.
#[derive(Debug)]
pub struct Backend {
    client: Client,
    state: Mutex<ServerState>,
    dynamic_watch_supported: AtomicBool,
    watching_config: AtomicBool,
    // Serialize document lifecycle changes with accepting and sending diagnostics.
    publication: AsyncMutex<()>,
}

const WORKSPACE_CONFIG: &str = "windrust.json";
const LEGACY_WORKSPACE_CONFIG: &str = "utilitycss.json";

#[derive(Debug)]
struct WorkspaceState {
    compiler: Arc<Compiler>,
    config_path: PathBuf,
    reload_revision: u64,
    config_stamp: Option<ConfigStamp>,
    lifetime: Arc<()>,
}

impl WorkspaceState {
    fn matches_reload(&self, lifetime: &Arc<()>, revision: u64) -> bool {
        Arc::ptr_eq(&self.lifetime, lifetime) && self.reload_revision == revision
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ConfigStamp {
    path: PathBuf,
    // Shared across poll snapshots; no second full copy or timestamp assumption.
    contents: std::result::Result<Arc<str>, String>,
}

impl ConfigStamp {
    fn read(path: &Path) -> Option<Self> {
        let path = active_workspace_config(path);
        if !path.exists() {
            return None;
        }
        let contents = windrust_config::read_config_file(&path)
            .map(Arc::from)
            .map_err(|error| error.to_string());
        Some(Self { path, contents })
    }
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            compiler: Arc::new(Compiler::default()),
            config_path: PathBuf::new(),
            reload_revision: 0,
            config_stamp: None,
            lifetime: Arc::new(()),
        }
    }
}

#[derive(Debug)]
struct DocumentState {
    lifetime: Arc<()>,
    session: Arc<()>,
    text: Arc<str>,
    analysis: Arc<HostAnalysis>,
    version: i32,
    compiling: bool,
    recovery: bool,
    preparing: bool,
    cached: Option<CachedCompiler>,
}

#[derive(Debug)]
struct CachedCompiler {
    semantics: Arc<Compiler>,
    compiler: Compiler,
}

#[derive(Debug, Default)]
struct ServerState {
    compiler: Arc<Compiler>,
    documents: BTreeMap<Url, DocumentState>,
    workspaces: BTreeMap<PathBuf, WorkspaceState>,
    implicit_roots: BTreeSet<PathBuf>,
    last_config_poll: Option<Instant>,
}

struct CompileJob {
    uri: Url,
    lifetime: Arc<()>,
    session: Arc<()>,
    text: Arc<str>,
    analysis: Arc<HostAnalysis>,
    version: i32,
    semantics: Arc<Compiler>,
    compiler: Option<Compiler>,
}

#[derive(Debug, PartialEq, Eq)]
enum JobResult {
    Applied,
    Retry,
    Closed,
}

impl ServerState {
    fn update_document(&mut self, uri: Url, text: String, version: i32, opened: bool) -> bool {
        if opened {
            self.documents.insert(
                uri,
                DocumentState {
                    lifetime: Arc::new(()),
                    session: Arc::new(()),
                    text: text.into(),
                    analysis: Arc::default(),
                    version,
                    compiling: false,
                    recovery: false,
                    preparing: false,
                    cached: None,
                },
            );
            return true;
        }
        let Some(document) = self.documents.get_mut(&uri) else { return false };
        if version <= document.version {
            return false;
        }
        // Any new text gets a fresh analysis; in-flight requests keep the
        // old immutable text and cache together.
        if document.text.as_ref() != text {
            document.text = text.into();
            document.analysis = Arc::default();
        }
        document.version = version;
        true
    }

    fn begin_open(&mut self, uri: Url, text: String, version: i32) -> Arc<()> {
        self.update_document(uri.clone(), text, version, true);
        let document = self.documents.get_mut(&uri).expect("document was inserted");
        document.preparing = true;
        Arc::clone(&document.lifetime)
    }

    fn finish_open(
        &mut self,
        uri: &Url,
        lifetime: &Arc<()>,
        implicit: Option<(PathBuf, WorkspaceState)>,
    ) -> bool {
        let Some(document) = self.documents.get_mut(uri) else {
            return false;
        };
        if !Arc::ptr_eq(&document.lifetime, lifetime) {
            return false;
        }
        document.preparing = false;
        if let Some((root, workspace)) = implicit {
            if self.can_add_implicit_root(&root) {
                self.implicit_roots.insert(root.clone());
                self.workspaces.insert(root, workspace);
            }
        }
        true
    }

    fn can_add_implicit_root(&self, root: &Path) -> bool {
        !self.workspaces.contains_key(root)
            && !self.workspaces.keys().any(|registered| {
                !self.implicit_roots.contains(registered) && root.starts_with(registered)
            })
    }

    fn diagnostic_job(&mut self, uri: &Url) -> Option<CompileJob> {
        let semantics = Arc::clone(compiler_for_uri(self, uri));
        let document = self.documents.get_mut(uri)?;
        if document.compiling || document.preparing {
            return None;
        }
        document.compiling = true;
        document.recovery = false;
        let compiler = document
            .cached
            .take()
            .filter(|cached| Arc::ptr_eq(&semantics, &cached.semantics))
            .map(|cached| cached.compiler);
        Some(CompileJob {
            uri: uri.clone(),
            lifetime: Arc::clone(&document.lifetime),
            session: Arc::clone(&document.session),
            text: Arc::clone(&document.text),
            analysis: Arc::clone(&document.analysis),
            version: document.version,
            semantics,
            compiler,
        })
    }

    fn accept_diagnostics(&mut self, job: CompileJob, compiler: Compiler) -> JobResult {
        let current_semantics = Arc::ptr_eq(&job.semantics, compiler_for_uri(self, &job.uri));
        let Some(document) = self.documents.get_mut(&job.uri) else { return JobResult::Closed };
        if !Arc::ptr_eq(&document.session, &job.session) {
            return if Arc::ptr_eq(&document.lifetime, &job.lifetime)
                && document.recovery
                && !document.compiling
            {
                JobResult::Retry
            } else {
                JobResult::Closed
            };
        }
        document.compiling = false;
        if current_semantics {
            document.cached = Some(CachedCompiler { semantics: job.semantics, compiler });
        }
        if current_semantics && document.version == job.version {
            JobResult::Applied
        } else {
            JobResult::Retry
        }
    }

    fn release_failed_job(&mut self, uri: &Url, session: &Arc<()>) {
        if let Some(document) = self.documents.get_mut(uri) {
            if Arc::ptr_eq(&document.session, session) {
                document.compiling = false;
            }
        }
    }

    fn query_snapshot(&self, uri: &Url) -> Option<QuerySnapshot> {
        let document = self.documents.get(uri)?;
        Some(QuerySnapshot {
            source: Arc::clone(&document.text),
            compiler: Arc::clone(compiler_for_uri(self, uri)),
            analysis: Arc::clone(&document.analysis),
        })
    }
}

struct QuerySnapshot {
    source: Arc<str>,
    compiler: Arc<Compiler>,
    analysis: Arc<HostAnalysis>,
}

impl Backend {
    /// Creates a backend connected to an LSP client.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Mutex::new(ServerState::default()),
            dynamic_watch_supported: AtomicBool::new(false),
            watching_config: AtomicBool::new(false),
            publication: AsyncMutex::new(()),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ServerState> {
        self.state.lock().unwrap_or_else(|error| {
            let mut state = error.into_inner();
            for document in state.documents.values_mut() {
                document.recovery |= document.compiling;
                document.compiling = false;
                document.cached = None;
                document.session = Arc::new(());
            }
            self.state.clear_poison();
            let client = self.client.clone();
            tokio::spawn(async move {
                client
                    .log_message(MessageType::ERROR, "recovered poisoned WindRust LSP state")
                    .await;
            });
            state
        })
    }

    async fn refresh_unwatched_configs(&self, throttled: bool) {
        let watching = self.watching_config.load(Ordering::Relaxed);
        let snapshots = {
            let mut state = self.lock_state();
            // Reserve the poll while holding the state lock so simultaneous editor
            // requests cannot all observe the same expired interval.
            if throttled
                && state
                    .last_config_poll
                    .is_some_and(|last| last.elapsed() < Duration::from_millis(250))
            {
                return;
            }
            let snapshots = state
                .workspaces
                .iter()
                .filter(|(root, _)| !watching || state.implicit_roots.contains(*root))
                .map(|(_, workspace)| {
                    (workspace.config_path.clone(), workspace.config_stamp.clone())
                })
                .collect::<Vec<_>>();
            if !snapshots.is_empty() {
                state.last_config_poll = Some(Instant::now());
            }
            snapshots
        };
        if snapshots.is_empty() {
            return;
        }
        let Ok(changes) = tokio::task::spawn_blocking(move || {
            snapshots
                .into_iter()
                .filter_map(|(path, previous)| {
                    if ConfigStamp::read(&path) == previous {
                        return None;
                    }
                    let uri = Url::from_file_path(&path).ok()?;
                    Some(FileEvent { uri, typ: FileChangeType::CHANGED })
                })
                .collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        if !changes.is_empty() {
            self.did_change_watched_files(DidChangeWatchedFilesParams { changes }).await;
        }
    }

    async fn refresh_editor_configs(&self) {
        self.refresh_unwatched_configs(true).await;
    }

    async fn prepare_implicit_workspace(&self, uri: &Url) -> Option<(PathBuf, WorkspaceState)> {
        let path = uri.to_file_path().ok()?;
        let root = path.parent()?.to_path_buf();
        {
            let state = self.lock_state();
            if !state.can_add_implicit_root(&root) {
                return None;
            }
        }
        let config_path = root.join(WORKSPACE_CONFIG);
        let workspace = tokio::task::spawn_blocking(move || {
            let config_stamp = ConfigStamp::read(&config_path);
            let compiler = reload_config_stamp(config_stamp.as_ref())
                .map_or_else(|_| Compiler::default(), |(compiler, _)| compiler);
            WorkspaceState {
                compiler: Arc::new(compiler),
                config_path,
                config_stamp,
                reload_revision: 0,
                lifetime: Arc::new(()),
            }
        })
        .await
        .ok()?;
        Some((root, workspace))
    }

    async fn update_document(&self, uri: Url, content: String, version: i32, opened: bool) {
        let updated = if opened {
            let lifetime = {
                let _publication = self.publication.lock().await;
                self.lock_state().begin_open(uri.clone(), content, version)
            };
            self.refresh_unwatched_configs(false).await;
            let implicit = self.prepare_implicit_workspace(&uri).await;
            let _publication = self.publication.lock().await;
            self.lock_state().finish_open(&uri, &lifetime, implicit)
        } else {
            let _publication = self.publication.lock().await;
            self.lock_state().update_document(uri.clone(), content, version, false)
        };
        if updated {
            self.compile_and_publish(&uri).await;
        }
    }

    async fn compile_and_publish(&self, uri: &Url) {
        loop {
            let job = self.lock_state().diagnostic_job(uri);
            let Some(mut job) = job else { return };
            let session = Arc::clone(&job.session);
            // Retain each document's incremental cache when possible. Parsing and compilation
            // run without the state mutex and off the async request workers.
            let result = tokio::task::spawn_blocking(move || {
                let mut compiler =
                    job.compiler.take().unwrap_or_else(|| job.semantics.as_ref().clone());
                let diagnostics =
                    compile_with_analysis(&mut compiler, &job.uri, &job.text, &job.analysis);
                (job, compiler, diagnostics)
            })
            .await;
            let Ok((job, compiler, diagnostics)) = result else {
                self.lock_state().release_failed_job(uri, &session);
                return;
            };
            // Edits that arrived during compilation share the next job, for the newest text.
            if self.publish_job(uri, job, compiler, diagnostics).await != JobResult::Retry {
                return;
            }
        }
    }

    async fn publish_job(
        &self,
        uri: &Url,
        job: CompileJob,
        compiler: Compiler,
        diagnostics: Vec<LspDiagnostic>,
    ) -> JobResult {
        let _publication = self.publication.lock().await;
        let version = job.version;
        let accepted = self.lock_state().accept_diagnostics(job, compiler);
        if accepted == JobResult::Applied {
            self.client.publish_diagnostics(uri.clone(), diagnostics, Some(version)).await;
        }
        accepted
    }

    async fn refresh_documents(&self) {
        let documents = self.lock_state().documents.keys().cloned().collect::<Vec<_>>();
        for uri in documents {
            self.compile_and_publish(&uri).await;
        }
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let supports_watching = params
            .capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.did_change_watched_files.as_ref())
            .and_then(|watch| watch.dynamic_registration)
            .unwrap_or(false);
        self.dynamic_watch_supported.store(supports_watching, Ordering::Relaxed);
        for root in workspace_roots(&params) {
            let mut workspace = WorkspaceState {
                config_path: root.join(WORKSPACE_CONFIG),
                ..WorkspaceState::default()
            };
            workspace.config_stamp = ConfigStamp::read(&workspace.config_path);
            let config_path = active_workspace_config(&workspace.config_path);
            let message = match compile_config_stamp(workspace.config_stamp.as_ref()) {
                Ok(Some(config)) => {
                    workspace.compiler = Arc::new(Compiler::new(config));
                    format!("loaded workspace configuration {}", config_path.display())
                }
                Ok(None) => {
                    format!(
                        "no windrust.json found for {}; using built-in defaults",
                        root.display()
                    )
                }
                Err(error) => {
                    format!("workspace configuration error: {error}; using built-in defaults")
                }
            };
            self.lock_state().workspaces.insert(root, workspace);
            self.client.log_message(MessageType::INFO, message).await;
        }
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                completion_provider: Some(CompletionOptions::default()),
                hover_provider: Some(tower_lsp::lsp_types::HoverProviderCapability::Simple(true)),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client.log_message(MessageType::INFO, "windrust language server initialized").await;
        if !self.dynamic_watch_supported.load(Ordering::Relaxed) {
            return;
        }
        let registration = serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
            watchers: [WORKSPACE_CONFIG, LEGACY_WORKSPACE_CONFIG]
                .into_iter()
                .map(|name| FileSystemWatcher {
                    glob_pattern: format!("**/{name}").into(),
                    kind: None,
                })
                .collect(),
        })
        .ok()
        .map(|register_options| Registration {
            id: "windrust-config-watch".to_owned(),
            method: "workspace/didChangeWatchedFiles".to_owned(),
            register_options: Some(register_options),
        });
        if let Some(registration) = registration {
            if let Err(error) = self.client.register_capability(vec![registration]).await {
                self.client
                    .log_message(
                        MessageType::ERROR,
                        format!("configuration watching is unavailable: {error}; checking configuration on document activity"),
                    )
                    .await;
            } else {
                self.watching_config.store(true, Ordering::Relaxed);
            }
        }
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        let workspaces = self
            .lock_state()
            .workspaces
            .iter()
            .map(|(root, workspace)| (root.clone(), workspace.config_path.clone()))
            .collect::<Vec<_>>();
        let mut reloaded = false;
        for (root, config_path) in workspaces {
            if !params.changes.iter().any(|event| {
                event.uri.clone().to_file_path().ok().is_some_and(|path| {
                    same_path(&path, &config_path)
                        || same_path(&path, &config_path.with_file_name(LEGACY_WORKSPACE_CONFIG))
                })
            }) {
                continue;
            }
            let (revision, lifetime) = {
                let mut state = self.lock_state();
                let Some(workspace) = state.workspaces.get_mut(&root) else { continue };
                workspace.reload_revision = workspace.reload_revision.wrapping_add(1);
                (workspace.reload_revision, Arc::clone(&workspace.lifetime))
            };
            let Ok((stamp, result)) = tokio::task::spawn_blocking(move || {
                let stamp = ConfigStamp::read(&config_path);
                let result = reload_config_stamp(stamp.as_ref());
                (stamp, result)
            })
            .await
            else {
                continue;
            };
            let report = {
                let mut state = self.lock_state();
                let Some(workspace) = state.workspaces.get_mut(&root) else { continue };
                if !workspace.matches_reload(&lifetime, revision) {
                    continue;
                }
                workspace.config_stamp = stamp;
                result.map(|(compiler, message)| {
                    workspace.compiler = Arc::new(compiler);
                    reloaded = true;
                    message
                })
            };
            match report {
                Ok(message) => self.client.log_message(MessageType::INFO, message).await,
                Err(error) => {
                    self.client.log_message(
                        MessageType::ERROR,
                        format!("workspace configuration reload failed: {error}; keeping previous semantics"),
                    ).await;
                }
            }
        }
        if reloaded {
            self.refresh_documents().await;
        }
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let document = params.text_document;
        self.update_document(document.uri, document.text, document.version, true).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        self.refresh_editor_configs().await;
        let Some(change) = params.content_changes.into_iter().last() else {
            return;
        };
        let document = params.text_document;
        self.update_document(document.uri, change.text, document.version, false).await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let _publication = self.publication.lock().await;
        let uri = params.text_document.uri;
        let closed = {
            let mut state = self.lock_state();
            let closed = state.documents.remove(&uri);
            if closed.is_some() {
                if let Some(root) =
                    uri.to_file_path().ok().and_then(|path| path.parent().map(Path::to_path_buf))
                {
                    let still_open = state.documents.keys().any(|other| {
                        other
                            .to_file_path()
                            .ok()
                            .and_then(|path| path.parent().map(Path::to_path_buf))
                            .as_ref()
                            == Some(&root)
                    });
                    if !still_open && state.implicit_roots.remove(&root) {
                        state.workspaces.remove(&root);
                    }
                }
            }
            closed
        };
        if closed.is_some() {
            self.client.publish_diagnostics(uri, Vec::new(), None).await;
        }
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        self.refresh_editor_configs().await;
        let position = params.text_document_position;
        let uri = position.text_document.uri;
        let snapshot = self.lock_state().query_snapshot(&uri);
        let Some(snapshot) = snapshot else { return Ok(None) };
        let items = tokio::task::spawn_blocking(move || {
            complete_with_analysis(
                &snapshot.compiler,
                &uri,
                &snapshot.source,
                position.position,
                &snapshot.analysis,
            )
        })
        .await
        .ok()
        .flatten();
        Ok(items.map(CompletionResponse::Array))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        self.refresh_editor_configs().await;
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let snapshot = self.lock_state().query_snapshot(&uri);
        let Some(snapshot) = snapshot else { return Ok(None) };
        let hover = tokio::task::spawn_blocking(move || {
            hover_for_document(
                &snapshot.compiler,
                &uri,
                &snapshot.source,
                position,
                &snapshot.analysis,
            )
        })
        .await
        .ok()
        .flatten();
        Ok(hover)
    }
}

fn workspace_roots(params: &InitializeParams) -> Vec<PathBuf> {
    let folders = params
        .workspace_folders
        .as_ref()
        .map(|folders| {
            folders
                .iter()
                .filter_map(|folder| folder.uri.clone().to_file_path().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !folders.is_empty() {
        return folders;
    }
    params.root_uri.clone().and_then(|uri| uri.to_file_path().ok()).into_iter().collect()
}

fn workspace_for_uri(state: &ServerState, uri: &Url) -> Option<PathBuf> {
    let path = uri.clone().to_file_path().ok()?;
    state
        .workspaces
        .keys()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned()
}

fn compiler_for_uri<'a>(state: &'a ServerState, uri: &Url) -> &'a Arc<Compiler> {
    workspace_for_uri(state, uri)
        .and_then(|root| state.workspaces.get(&root))
        .map_or(&state.compiler, |workspace| &workspace.compiler)
}

#[cfg(test)]
fn completion_items(
    compiler: &Compiler,
    uri: &Url,
    source: &str,
    position: Position,
) -> Option<Vec<CompletionItem>> {
    complete_with_analysis(compiler, uri, &source.into(), position, &HostAnalysis::default())
}

fn complete_with_analysis(
    compiler: &Compiler,
    uri: &Url,
    source: &Arc<str>,
    position: Position,
    analysis: &HostAnalysis,
) -> Option<Vec<CompletionItem>> {
    let offset = analysis.offset_at(source, position)?;
    analysed_class_list(uri, source, offset, analysis)?;
    let value_start = analysis
        .markup(source, offset)
        .and_then(|region| region.unquoted.as_ref())
        .map_or(0, |range| range.start);
    let prefix = source
        .get(value_start..offset)?
        .rsplit(|character: char| {
            character.is_whitespace() || matches!(character, '\'' | '"' | '`')
        })
        .next()
        .unwrap_or_default();
    Some(
        compiler
            .completions(prefix)
            .into_iter()
            .map(|item| CompletionItem {
                label: item.label,
                kind: Some(CompletionItemKind::CLASS),
                detail: Some(item.detail),
                documentation: Some(Documentation::String(item.documentation)),
                ..Default::default()
            })
            .collect(),
    )
}

fn compiler_config(file: &ConfigFile) -> CompilerConfig {
    CompilerConfig::new()
        .with_theme(file.theme().clone())
        .with_utility_registry(file.utilities().clone())
        .with_variant_registry(file.variants().clone())
        .with_preset_name(file.preset().name())
        .with_browser_target(file.browser_target())
        .with_serialization_mode(file.serialization_mode())
}

fn active_workspace_config(path: &Path) -> PathBuf {
    let legacy_path = path.with_file_name(LEGACY_WORKSPACE_CONFIG);
    if path.exists() || !legacy_path.exists() {
        path.to_path_buf()
    } else {
        legacy_path
    }
}

#[cfg(test)]
fn load_workspace_config(path: &Path) -> std::result::Result<Option<CompilerConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let file = windrust_config::load(path).map_err(|error| error.to_string())?;
    Ok(Some(compiler_config(&file)))
}

fn compile_config_stamp(
    stamp: Option<&ConfigStamp>,
) -> std::result::Result<Option<CompilerConfig>, String> {
    let Some(stamp) = stamp else { return Ok(None) };
    let contents = stamp.contents.as_ref().map_err(Clone::clone)?;
    let file = windrust_config::parse_json(contents).map_err(|error| error.to_string())?;
    Ok(Some(compiler_config(&file)))
}

fn reload_config_stamp(
    stamp: Option<&ConfigStamp>,
) -> std::result::Result<(Compiler, String), String> {
    if let Some(stamp) = stamp {
        if let Some(config) = compile_config_stamp(Some(stamp))? {
            return Ok((
                Compiler::new(config),
                format!("reloaded workspace configuration {}", stamp.path.display()),
            ));
        }
    }
    Ok((Compiler::default(), "workspace configuration removed; using built-in defaults".to_owned()))
}

#[cfg(test)]
fn load_reloaded_config(config_path: &Path) -> std::result::Result<(Compiler, String), String> {
    reload_config_stamp(ConfigStamp::read(config_path).as_ref())
}

fn same_path(left: &Path, right: &Path) -> bool {
    let canonical_left = left.canonicalize().unwrap_or_else(|_| left.to_path_buf());
    let canonical_right = right.canonicalize().unwrap_or_else(|_| right.to_path_buf());
    canonical_left == canonical_right
}

#[cfg(test)]
fn compile_document(compiler: &mut Compiler, uri: &Url, content: &str) -> Vec<LspDiagnostic> {
    compile_with_analysis(compiler, uri, &content.into(), &HostAnalysis::default())
}

fn compile_with_analysis(
    compiler: &mut Compiler,
    uri: &Url,
    content: &Arc<str>,
    analysis: &HostAnalysis,
) -> Vec<LspDiagnostic> {
    let source_id = SourceId::new(uri.to_string());
    let source = SourceInput::new(source_id.clone(), content.to_string()).with_path(uri.path());
    let candidates = analysis.candidates(uri, content);
    match candidates {
        Ok(candidates) => {
            if let Err(error) = compiler.update_source_with_candidates(source, candidates.clone()) {
                compiler.remove_source(&source_id);
                return vec![error_diagnostic(content, error.to_string(), None)];
            }
        }
        Err(error) => {
            compiler.remove_source(&source_id);
            let span = error.offset().and_then(|offset| Span::new(offset, offset));
            return vec![error_diagnostic(content, error.to_string(), span)];
        }
    }

    let diagnostics = compiler
        .build_diagnostics()
        .into_iter()
        .filter(|diagnostic| diagnostic.source().is_none_or(|source| source == &source_id))
        .collect::<Vec<_>>();
    if diagnostics.is_empty() {
        return Vec::new();
    }
    let spans = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.span().unwrap_or(Span::empty(0)))
        .collect::<Vec<_>>();
    let ranges = diagnostic_ranges(content, &spans);
    diagnostics
        .into_iter()
        .zip(ranges)
        .map(|(diagnostic, range)| LspDiagnostic {
            range,
            severity: Some(match diagnostic.severity() {
                Severity::Error => DiagnosticSeverity::ERROR,
                Severity::Warning => DiagnosticSeverity::WARNING,
                Severity::Note => DiagnosticSeverity::INFORMATION,
                Severity::Help => DiagnosticSeverity::HINT,
            }),
            code: Some(tower_lsp::lsp_types::NumberOrString::String(diagnostic.code().to_string())),
            message: lsp_diagnostic_message(&diagnostic),
            ..Default::default()
        })
        .collect()
}

fn lsp_diagnostic_message(diagnostic: &windrust_diagnostics::Diagnostic) -> String {
    let mut message = diagnostic.message().to_owned();
    if let Some(help) = diagnostic.help() {
        message.push_str(&format!(" ({help})"));
    }
    if let Some(explanation) = diagnostic.explanation() {
        message.push_str(&format!(" — {explanation}"));
    }
    if !diagnostic.suggestions().is_empty() {
        let suggestions = diagnostic
            .suggestions()
            .iter()
            .map(|suggestion| suggestion.replacement.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!(" Suggestions: {suggestions}"));
    }
    message
}

/// Extraction failures from either the SWC or framework extractor.
#[derive(Debug)]
enum LspExtractionError {
    Swc(windrust_swc::ExtractionError),
    Framework(windrust_extractor::ExtractionError),
}

impl LspExtractionError {
    fn offset(&self) -> Option<u32> {
        match self {
            Self::Swc(error) => error.offset(),
            Self::Framework(error) => error.offset(),
        }
    }
}

impl std::fmt::Display for LspExtractionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Swc(error) => write!(formatter, "{error}"),
            Self::Framework(error) => write!(formatter, "{error}"),
        }
    }
}

impl From<windrust_swc::ExtractionError> for LspExtractionError {
    fn from(error: windrust_swc::ExtractionError) -> Self {
        Self::Swc(error)
    }
}

impl From<windrust_extractor::ExtractionError> for LspExtractionError {
    fn from(error: windrust_extractor::ExtractionError) -> Self {
        Self::Framework(error)
    }
}

#[derive(Debug, Default)]
struct HostAnalysis {
    parsed_js: OnceLock<std::result::Result<ParsedSource, windrust_swc::ExtractionError>>,
    js_class_lists: Mutex<EditorMemo<Arc<str>>>,
    hovers: Mutex<HoverMemo>,
    candidates: OnceLock<std::result::Result<Vec<CandidateInput>, LspExtractionError>>,
    markup: OnceLock<Vec<MarkupClass>>,
    lines: OnceLock<Vec<usize>>,
}

// Positive and negative answers are both worth memoizing. Bound count and retained
// text so long helper expressions or generated previews cannot fill the cache.
const EDITOR_MEMO_ENTRIES: usize = 32;
const EDITOR_MEMO_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct EditorMemo<T> {
    entries: VecDeque<(usize, Option<T>, usize)>,
    bytes: usize,
}

impl<T> Default for EditorMemo<T> {
    fn default() -> Self {
        Self { entries: VecDeque::new(), bytes: 0 }
    }
}

impl<T: Clone> EditorMemo<T> {
    fn get(&self, offset: usize) -> Option<Option<T>> {
        self.entries.iter().find(|entry| entry.0 == offset).map(|entry| entry.1.clone())
    }

    fn insert(&mut self, offset: usize, value: Option<T>, bytes: usize) {
        if bytes > EDITOR_MEMO_BYTES || self.get(offset).is_some() {
            return;
        }
        while self.entries.len() >= EDITOR_MEMO_ENTRIES || self.bytes + bytes > EDITOR_MEMO_BYTES {
            let (_, _, evicted) = self.entries.pop_front().expect("a bounded memo entry to evict");
            self.bytes -= evicted;
        }
        self.bytes += bytes;
        self.entries.push_back((offset, value, bytes));
    }
}

#[derive(Debug, Default)]
struct HoverMemo {
    semantics: Weak<Compiler>,
    entries: EditorMemo<Arc<str>>,
}

impl HoverMemo {
    fn matches(&self, semantics: &Arc<Compiler>) -> bool {
        self.semantics.as_ptr() == Arc::as_ptr(semantics)
    }
}

impl HostAnalysis {
    fn parsed_js(
        &self,
        content: &Arc<str>,
        kind: SwcSourceKind,
    ) -> std::result::Result<&ParsedSource, &windrust_swc::ExtractionError> {
        self.parsed_js.get_or_init(|| ParsedSource::parse(Arc::clone(content), kind)).as_ref()
    }

    fn js_class_list(&self, parsed: &ParsedSource, offset: u32) -> Option<Arc<str>> {
        let key = offset as usize;
        let lock = || self.js_class_lists.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(result) = lock().get(key) {
            return result;
        }
        let result: Option<Arc<str>> = parsed.static_class_list_at_offset(offset).map(Arc::from);
        lock().insert(key, result.clone(), result.as_ref().map_or(0, |text| text.len()));
        result
    }

    fn offset_at(&self, source: &str, position: Position) -> Option<usize> {
        let lines = self.lines.get_or_init(|| {
            let mut start = 0;
            // Match the host's existing offset semantics: include the EOF
            // sentinel even when the final line is not newline-terminated.
            std::iter::once(start)
                .chain(source.split_inclusive('\n').map(|line| {
                    start += line.len();
                    start
                }))
                .collect()
        });
        let line = usize::try_from(position.line).ok()?;
        let start = *lines.get(line)?;
        let end = lines.get(line + 1).copied().unwrap_or(source.len());
        let text = source.get(start..end)?.trim_end_matches('\n');
        let mut units = 0_u32;
        for (index, character) in text.char_indices() {
            if units >= position.character {
                return Some(start + index);
            }
            units = units.saturating_add(character.len_utf16() as u32);
        }
        Some(start + text.len())
    }

    fn markup(&self, source: &str, offset: usize) -> Option<&MarkupClass> {
        let regions = self.markup.get_or_init(|| markup_classes(source));
        let end = regions.partition_point(|region| region.hover.start <= offset);
        regions.get(end.checked_sub(1)?).filter(|region| offset < region.hover.end)
    }

    fn candidates(
        &self,
        uri: &Url,
        content: &Arc<str>,
    ) -> &std::result::Result<Vec<CandidateInput>, LspExtractionError> {
        self.candidates.get_or_init(|| match file_kind(uri.path()) {
            FileKind::JavaScript(kind) => Ok(self
                .parsed_js(content, kind)
                .map_err(Clone::clone)?
                .candidates()?
                .into_iter()
                .map(|candidate| {
                    CandidateInput::new(candidate.raw(), candidate.span())
                        .with_extraction_mode(ExtractionMode::Ast)
                })
                .collect()),
            FileKind::Framework(framework) => Ok(extract_for_framework(content, framework)?
                .into_iter()
                .map(|candidate| {
                    CandidateInput::new(candidate.raw(), candidate.span())
                        .with_extraction_mode(ExtractionMode::Static)
                        .with_html_attribute(candidate.needs_html_attribute_decoding())
                })
                .collect()),
        })
    }
}

enum FileKind {
    JavaScript(SwcSourceKind),
    Framework(Framework),
}

fn file_kind(path: &str) -> FileKind {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("js") | Some("mjs") | Some("cjs") => FileKind::JavaScript(SwcSourceKind::JavaScript),
        Some("jsx") | Some("mjsx") | Some("cjsx") => FileKind::JavaScript(SwcSourceKind::Jsx),
        Some("ts") | Some("mts") | Some("cts") => FileKind::JavaScript(SwcSourceKind::TypeScript),
        Some("tsx") | Some("mtsx") | Some("ctsx") => FileKind::JavaScript(SwcSourceKind::Tsx),
        Some("vue") => FileKind::Framework(Framework::Vue),
        Some("svelte") => FileKind::Framework(Framework::Svelte),
        Some("astro") => FileKind::Framework(Framework::Astro),
        _ => FileKind::Framework(Framework::Html),
    }
}

fn error_diagnostic(source: &str, message: String, span: Option<Span>) -> LspDiagnostic {
    LspDiagnostic {
        range: span
            .map(|span| lsp_range(source, span))
            .unwrap_or_else(|| lsp_range(source, Span::empty(0))),
        severity: Some(DiagnosticSeverity::ERROR),
        message,
        ..Default::default()
    }
}

fn lsp_range(source: &str, span: Span) -> Range {
    Range { start: position_at(source, span.start()), end: position_at(source, span.end()) }
}

fn diagnostic_ranges(source: &str, spans: &[Span]) -> Vec<Range> {
    let mut offsets = spans.iter().flat_map(|span| [span.start(), span.end()]).collect::<Vec<_>>();
    offsets.sort_unstable();
    offsets.dedup();
    let mut characters = source.chars().peekable();
    let mut byte = 0usize;
    let mut position = Position::default();
    let mut positions = Vec::with_capacity(offsets.len());
    for &offset in &offsets {
        let target = (offset as usize).min(source.len());
        while let Some(&character) = characters.peek() {
            let next = byte + character.len_utf8();
            if next > target {
                break;
            }
            characters.next();
            byte = next;
            if character == '\n' {
                position.line += 1;
                position.character = 0;
            } else {
                position.character += character.len_utf16() as u32;
            }
        }
        positions.push(if byte == target { position } else { Position::default() });
    }
    let lookup = |offset| positions[offsets.binary_search(&offset).expect("collected endpoint")];
    spans
        .iter()
        .map(|span| Range { start: lookup(span.start()), end: lookup(span.end()) })
        .collect()
}

fn position_at(source: &str, offset: u32) -> Position {
    let offset = usize::try_from(offset).unwrap_or(source.len()).min(source.len());
    let prefix = source.get(..offset).unwrap_or_default();
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let character = prefix[line_start..].encode_utf16().count() as u32;
    Position { line, character }
}

fn hover_for_document(
    compiler: &Arc<Compiler>,
    uri: &Url,
    source: &Arc<str>,
    position: Position,
    analysis: &HostAnalysis,
) -> Option<Hover> {
    let offset = analysis.offset_at(source, position)?;
    let lock = || analysis.hovers.lock().unwrap_or_else(|error| error.into_inner());
    let cached = {
        let mut memo = lock();
        if !memo.matches(compiler) {
            *memo =
                HoverMemo { semantics: Arc::downgrade(compiler), entries: EditorMemo::default() };
        }
        memo.entries.get(offset)
    };
    let content = match cached {
        Some(content) => content,
        None => {
            let content: Option<Arc<str>> =
                hover_markdown(compiler, uri, source, offset, analysis).map(Arc::from);
            let mut memo = lock();
            // Do not overwrite a newer configuration's answers if a request
            // that still owns the old compiler snapshot finishes late.
            if memo.matches(compiler) {
                memo.entries.insert(
                    offset,
                    content.clone(),
                    content.as_ref().map_or(0, |text| text.len()),
                );
            }
            content
        }
    }?;
    Some(Hover {
        contents: HoverContents::Scalar(MarkedString::String(content.to_string())),
        range: None,
    })
}

fn hover_markdown(
    compiler: &Compiler,
    uri: &Url,
    source: &Arc<str>,
    offset: usize,
    analysis: &HostAnalysis,
) -> Option<String> {
    let (word, class_list) = hover_candidate(compiler, uri, source, offset, analysis)?;
    let info = compiler.hover(&word)?;
    let class_list_css = class_list
        .filter(|classes| classes.split_whitespace().nth(1).is_some())
        .and_then(|classes| compiler.preview_class_list(&classes).ok())
        .map(|output| output.css().to_owned())
        .filter(|css| !css.is_empty());
    let mut content = format!("{}\n\n`{}`", info.description, info.candidate);
    if let Some(css) = info.css {
        content.push_str(&format!("\n\n```css\n{css}\n```"));
    }
    if let Some(css) = class_list_css {
        content.push_str(&format!("\n\nGenerated class-list CSS:\n\n```css\n{css}\n```"));
    }
    Some(content)
}

fn hover_candidate(
    compiler: &Compiler,
    uri: &Url,
    source: &Arc<str>,
    offset: usize,
    analysis: &HostAnalysis,
) -> Option<(String, Option<Arc<str>>)> {
    let byte_offset = u32::try_from(offset).ok()?;
    if Path::new(uri.path())
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
    {
        return windrust_stylesheet::apply_candidate_at_offset(source, byte_offset)
            .map(|candidate| (candidate.raw().to_owned(), None));
    }
    if let Some(class_list) = analysed_class_list(uri, source, offset, analysis) {
        let word = word_in_analysis(source, offset, analysis)?;
        if matches!(file_kind(uri.path()), FileKind::Framework(_)) && class_list.contains('&') {
            // The original attribute may encode a class or a separator. Use
            // the compiler's exact candidate span instead of the raw word
            // when extraction confirms this really is an HTML attribute.
            let region = analysis.markup(source, offset)?;
            if let Some(candidates) =
                analysis.candidates(uri, source).as_ref().ok().filter(|candidates| {
                    candidates.iter().any(|candidate| {
                        candidate.needs_html_attribute_decoding()
                            && region.content.contains(&(candidate.span().start() as usize))
                    })
                })
            {
                let candidate =
                    candidates.iter().find(|candidate| candidate.span().contains(byte_offset))?;
                let decoded = windrust_scanner::decode_html_attribute(candidate.raw());
                let decoded_list = windrust_scanner::decode_html_attribute(&class_list);
                let word = if candidate.needs_html_attribute_decoding() {
                    decoded.text()
                } else {
                    candidate.raw()
                };
                return Some((word.to_owned(), Some(Arc::from(decoded_list.text()))));
            }
        }
        return Some((word, Some(class_list)));
    }
    // Template extractors also expose candidate spans for embedded script helpers,
    // class directives, and expression forms the interactive preview does not support.
    let FileKind::Framework(framework) = file_kind(uri.path()) else { return None };
    // Avoid parsing a whole template on arbitrary prose/identifier hovers. This
    // fallback recovers generated CSS for recognized but non-previewable forms.
    let token = word_in_analysis(source, offset, analysis)?;
    let possible_candidate = if framework == Framework::Svelte {
        let token = token.strip_prefix("class:").unwrap_or(&token);
        token.split_once("={").map_or(token, |(class, _)| class)
    } else {
        &token
    };
    compiler.hover(possible_candidate)?.css?;
    analysis
        .candidates(uri, source)
        .as_ref()
        .ok()?
        .iter()
        .find(|candidate| candidate.span().contains(byte_offset))
        .map(|candidate| (candidate.raw().to_owned(), None))
}

#[cfg(test)]
fn class_list_for_document(uri: &Url, source: &str, position: Position) -> Option<String> {
    let analysis = HostAnalysis::default();
    let offset = analysis.offset_at(source, position)?;
    analysed_class_list(uri, &source.into(), offset, &analysis).map(|list| list.to_string())
}

fn analysed_class_list(
    uri: &Url,
    source: &Arc<str>,
    offset: usize,
    analysis: &HostAnalysis,
) -> Option<Arc<str>> {
    if let FileKind::JavaScript(kind) = file_kind(uri.path()) {
        if let (Ok(offset), Ok(parsed)) = (u32::try_from(offset), analysis.parsed_js(source, kind))
        {
            return analysis.js_class_list(parsed, offset);
        }
    }
    markup_class_at(source, offset, analysis).map(Arc::from)
}

fn markup_class_at<'a>(source: &'a str, offset: usize, analysis: &HostAnalysis) -> Option<&'a str> {
    let region = analysis.markup(source, offset)?;
    source.get(region.content.clone())
}

#[cfg(test)]
fn class_list_at_position(source: &str, position: Position) -> Option<String> {
    markup_class_at(source, offset_at(source, position)?, &HostAnalysis::default())
        .map(str::to_owned)
}

#[derive(Debug)]
struct MarkupClass {
    hover: std::ops::Range<usize>,
    content: std::ops::Range<usize>,
    unquoted: Option<std::ops::Range<usize>>,
}

fn markup_classes(source: &str) -> Vec<MarkupClass> {
    let mut regions = Vec::new();
    let bytes = source.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor..].starts_with(b"<!--") {
            let Some(end) = source.get(cursor + 4..).and_then(|tail| tail.find("-->")) else {
                break;
            };
            cursor += end + 7;
            continue;
        }
        if bytes[cursor] != b'<' || !bytes.get(cursor + 1).is_some_and(|b| is_tag_name_start(*b)) {
            cursor += 1;
            continue;
        }
        cursor += 1;
        while bytes.get(cursor).is_some_and(|b| is_tag_name_char(*b)) {
            cursor += 1;
        }
        while cursor < bytes.len() {
            cursor = skip_space(bytes, cursor);
            match bytes.get(cursor) {
                Some(b'>') => {
                    cursor += 1;
                    break;
                }
                Some(b'<') | None => break,
                Some(b'/') => {
                    cursor += 1;
                    continue;
                }
                Some(b'{') => {
                    cursor = braced_expression_end(bytes, cursor);
                    continue;
                }
                _ => {}
            }
            let start = cursor;
            while bytes.get(cursor).is_some_and(|byte| {
                !byte.is_ascii_whitespace() && !matches!(byte, b'=' | b'>' | b'<' | b'/')
            }) {
                cursor += 1;
            }
            if start == cursor {
                cursor += 1;
                continue;
            }
            let Some(attribute) = source.get(start..cursor) else { continue };
            if ["className", "v-bind:class", "class:list", ":class", "class"]
                .iter()
                .any(|name| attribute.eq_ignore_ascii_case(name))
            {
                if let Some((open, close, quote)) = quoted_attribute_value(source, cursor) {
                    if let Some(content) = source.get(open + 1..close) {
                        let dynamic_binding = attribute.starts_with(':')
                            || attribute
                                .get(..7)
                                .is_some_and(|name| name.eq_ignore_ascii_case("v-bind:"));
                        let static_text = if dynamic_binding {
                            static_expression_string(content)
                        } else {
                            Some(content)
                        };
                        if let Some(static_text) = static_text.filter(|text| {
                            !(text.contains('\\') || (quote == b'`' && text.contains("${")))
                        }) {
                            let content_start = open + 1 + usize::from(dynamic_binding);
                            regions.push(MarkupClass {
                                hover: open + 1..close + 1,
                                content: content_start..content_start + static_text.len(),
                                unquoted: None,
                            });
                        }
                    }
                }
                if ["class", "className", "class:list"]
                    .iter()
                    .any(|name| attribute.eq_ignore_ascii_case(name))
                {
                    let equals = skip_space(bytes, cursor);
                    if bytes.get(equals) == Some(&b'=') {
                        let start = skip_space(bytes, equals + 1);
                        if !matches!(
                            bytes.get(start),
                            None | Some(b'"' | b'\'' | b'`' | b'{' | b'>' | b'<')
                        ) {
                            let mut end = start;
                            while bytes.get(end).is_some_and(|byte| {
                                !(byte.is_ascii_whitespace()
                                    || matches!(byte, b'<' | b'>')
                                    || byte == &b'/' && bytes.get(end + 1) == Some(&b'>'))
                            }) {
                                end += 1;
                            }
                            if source
                                .get(start..end)
                                .is_some_and(|value| !value.contains(['{', '}']))
                            {
                                regions.push(MarkupClass {
                                    hover: start..end + 1,
                                    content: start..end,
                                    unquoted: Some(start..end),
                                });
                            }
                        }
                    }
                }
            }
            cursor = skip_space(bytes, cursor);
            if bytes.get(cursor) == Some(&b'=') {
                cursor = skip_attribute_value(bytes, skip_space(bytes, cursor + 1));
            }
        }
    }
    regions
}

fn skip_space(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    cursor
}

fn skip_attribute_value(bytes: &[u8], mut cursor: usize) -> usize {
    match bytes.get(cursor).copied() {
        Some(quote @ (b'"' | b'\'' | b'`')) => {
            cursor += 1;
            while cursor < bytes.len() {
                if quote == b'`' && bytes[cursor] == b'\\' {
                    cursor += 2;
                } else if bytes[cursor] == quote {
                    return cursor + 1;
                } else {
                    cursor += 1;
                }
            }
        }
        Some(b'{') => return braced_expression_end(bytes, cursor),
        _ => {
            while bytes
                .get(cursor)
                .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'<' | b'>'))
            {
                cursor += 1;
            }
        }
    }
    cursor
}

fn static_expression_string(content: &str) -> Option<&str> {
    let bytes = content.as_bytes();
    let quote = *bytes.first().filter(|byte| matches!(byte, b'"' | b'\'' | b'`'))?;
    if bytes.last() != Some(&quote) || content.len() < 2 {
        return None;
    }
    let inner = content.get(1..content.len() - 1)?;
    if inner.bytes().any(|byte| byte == quote) || (quote == b'`' && inner.contains("${")) {
        return None;
    }
    Some(inner)
}

fn braced_expression_end(bytes: &[u8], start: usize) -> usize {
    let mut cursor = start;
    let mut depth = 0_u32;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'{' => depth = depth.saturating_add(1),
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return cursor + 1;
                }
            }
            b'"' | b'\'' | b'`' => {
                let quote = bytes[cursor];
                cursor += 1;
                while cursor < bytes.len() {
                    if bytes[cursor] == b'\\' {
                        cursor += 2;
                        continue;
                    }
                    if bytes[cursor] == quote {
                        break;
                    }
                    cursor += 1;
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    cursor
}

fn is_tag_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_tag_name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b':' | b'_') || byte >= 0x80
}

fn quoted_attribute_value(source: &str, mut index: usize) -> Option<(usize, usize, u8)> {
    let bytes = source.as_bytes();
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    if bytes.get(index) != Some(&b'=') {
        return None;
    }
    index += 1;
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    let braced = bytes.get(index) == Some(&b'{');
    if braced {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
    }
    let quote = *bytes.get(index).filter(|byte| matches!(byte, b'"' | b'\'' | b'`'))?;
    let mut close = index + 1;
    while close < bytes.len() {
        if (braced || quote == b'`') && bytes[close] == b'\\' {
            close += 2;
            continue;
        }
        if bytes[close] == quote {
            if braced {
                let mut expression_end = close + 1;
                while bytes.get(expression_end).is_some_and(u8::is_ascii_whitespace) {
                    expression_end += 1;
                }
                if bytes.get(expression_end) != Some(&b'}') {
                    return None;
                }
            }
            return Some((index, close, quote));
        }
        close += 1;
    }
    None
}

#[cfg(test)]
fn word_at_position(source: &str, position: Position) -> Option<String> {
    word_in_analysis(source, offset_at(source, position)?, &HostAnalysis::default())
}

fn word_in_analysis(source: &str, offset: usize, analysis: &HostAnalysis) -> Option<String> {
    let bytes = source.as_bytes();
    let bounds = analysis
        .markup(source, offset)
        .and_then(|region| region.unquoted.clone())
        .unwrap_or(0..bytes.len());
    let mut start = offset.min(bytes.len());
    let mut end = start;
    while start > bounds.start
        && !bytes[start - 1].is_ascii_whitespace()
        && !matches!(bytes[start - 1], b'"' | b'\'' | b'`' | b'<' | b'>')
    {
        start -= 1;
    }
    while end < bounds.end
        && !bytes[end].is_ascii_whitespace()
        && !matches!(bytes[end], b'"' | b'\'' | b'`' | b'<' | b'>')
    {
        end += 1;
    }
    source.get(start..end).filter(|word| !word.is_empty()).map(str::to_owned)
}

#[cfg(test)]
fn offset_at(source: &str, position: Position) -> Option<usize> {
    let mut line = 0_u32;
    let mut offset = 0_usize;
    for segment in source.split_inclusive('\n') {
        if line == position.line {
            let mut utf16 = 0_u32;
            for (index, character) in segment.char_indices() {
                if utf16 >= position.character {
                    return Some(offset + index);
                }
                utf16 = utf16.saturating_add(character.len_utf16() as u32);
            }
            return Some(offset + segment.trim_end_matches('\n').len());
        }
        line += 1;
        offset += segment.len();
    }
    if line == position.line {
        Some(offset)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{
        class_list_at_position, class_list_for_document, compile_document, compiler_for_uri,
        completion_items, diagnostic_ranges, file_kind, load_reloaded_config,
        load_workspace_config, lsp_range, offset_at, position_at, word_at_position, Backend,
        FileKind, JobResult, ServerState, WorkspaceState, LEGACY_WORKSPACE_CONFIG,
    };
    use std::{
        future::{poll_fn, Future},
        path::PathBuf,
        pin::pin,
        sync::Arc,
        task::Poll,
    };
    use tower_lsp::{
        lsp_types::{
            DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
            HoverParams, InitializeParams, NumberOrString, Position,
            TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
            TextDocumentPositionParams, Url, VersionedTextDocumentIdentifier,
        },
        LanguageServer, LspService,
    };
    use windrust_compiler::BrowserTarget;
    use windrust_compiler::{Compiler, CompilerConfig};
    use windrust_span::Span;

    #[test]
    fn uses_parser_backed_class_list_detection_for_javascript_files() {
        let uri = Url::parse("file:///src/App.tsx").expect("uri parses");

        let dynamic = r#"const html = 'class="flex p-4"';"#;
        let offset = dynamic.find("flex").expect("token exists") as u32;
        assert_eq!(class_list_for_document(&uri, dynamic, position_at(dynamic, offset)), None);

        let static_jsx = r#"const view = <div className="flex p-4" />;"#;
        let offset = static_jsx.find("p-4").expect("token exists") as u32;
        assert_eq!(
            class_list_for_document(&uri, static_jsx, position_at(static_jsx, offset)).as_deref(),
            Some("flex p-4")
        );

        let comparison = r#"const view = <div data-x={a < b} className="flex p-4" />;"#;
        let offset = comparison.find("p-4").expect("token exists") as u32;
        assert_eq!(
            class_list_for_document(&uri, comparison, position_at(comparison, offset)).as_deref(),
            Some("flex p-4")
        );
    }

    #[test]
    fn falls_back_to_heuristic_detection_when_javascript_does_not_parse() {
        let uri = Url::parse("file:///src/App.jsx").expect("uri parses");
        let broken = "const = ;\nconst view = <div className=\"flex p-4\" />;";
        let offset = broken.find("p-4").expect("token exists") as u32;

        assert_eq!(
            class_list_for_document(&uri, broken, position_at(broken, offset)).as_deref(),
            Some("flex p-4")
        );
    }

    #[tokio::test]
    async fn native_editor_queries_share_analysis_and_invalidate_it_on_edit() {
        use tower_lsp::lsp_types::{CompletionParams, CompletionResponse};

        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let uri = Url::parse("untitled:app.tsx").unwrap();
        let first = r#"const view = <div className="flex p-4" />;"#;
        backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(
                    uri.clone(),
                    "typescriptreact".into(),
                    1,
                    first.into(),
                ),
            })
            .await;
        let position = |text: &str, needle: &str, end: usize| TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            position: position_at(text, (text.find(needle).unwrap() + end) as u32),
        };
        let completion = |text: &str, needle: &str, end: usize| CompletionParams {
            text_document_position: position(text, needle, end),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        };
        let hover = |text: &str, needle: &str| HoverParams {
            text_document_position_params: position(text, needle, 1),
            work_done_progress_params: Default::default(),
        };

        let original = backend.lock_state().query_snapshot(&uri).unwrap();
        assert!(original.analysis.parsed_js.get().unwrap().is_ok());
        assert!(original.analysis.candidates.get().is_some());
        assert!(backend.hover(hover(first, "p-4")).await.unwrap().is_some());
        let Some(CompletionResponse::Array(items)) =
            backend.completion(completion(first, "p-4", 1)).await.unwrap()
        else {
            panic!("expected class completions")
        };
        assert!(items.iter().any(|item| item.label == "p-"), "{items:?}");
        let cached_class_list =
            |offset| original.analysis.js_class_lists.lock().unwrap().get(offset);
        let positive = first.find("p-4").unwrap() + 1;
        assert!(matches!(cached_class_list(positive), Some(Some(_))));
        assert!(backend.hover(hover(first, "const")).await.unwrap().is_none());
        assert!(matches!(cached_class_list(1), Some(None)));
        assert!(backend.completion(completion(first, "const", 1)).await.unwrap().is_none());
        let after_query = backend.lock_state().query_snapshot(&uri).unwrap();
        assert!(Arc::ptr_eq(&original.analysis, &after_query.analysis));

        let broken = "const = ;\nconst view = <div className=\"grid p-8\" />;";
        backend
            .did_change(DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier::new(uri.clone(), 2),
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: broken.into(),
                }],
            })
            .await;
        assert!(backend.hover(hover(broken, "p-8")).await.unwrap().is_some());
        let next = backend.lock_state().query_snapshot(&uri).unwrap();
        assert!(!Arc::ptr_eq(&original.analysis, &next.analysis));
        assert!(next.analysis.parsed_js.get().unwrap().is_err());

        backend
            .did_close(DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
            })
            .await;
        assert!(backend.hover(hover(broken, "p-8")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn hover_decodes_class_references_only_in_static_html_attributes() {
        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let uri = Url::parse("untitled:attribute.html").unwrap();
        let source = r#"<div title="p&#45;8" class="p&#45;4&#32;flex">p&#45;4</div>"#;
        backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), "html".into(), 1, source.into()),
            })
            .await;
        let hover = |offset: usize| HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: position_at(source, offset as u32),
            },
            work_done_progress_params: Default::default(),
        };
        let encoded_class = source.find("p&#45;4").unwrap();
        let result = backend.hover(hover(encoded_class + 3)).await.unwrap().unwrap();
        let output = format!("{:?}", result.contents);
        assert!(output.contains(".p-4{padding:1rem;}"), "{output}");
        assert!(output.contains(".flex{display:flex;}"), "{output}");
        let neighbor =
            backend.hover(hover(source.find("flex").unwrap() + 1)).await.unwrap().unwrap();
        let output = format!("{:?}", neighbor.contents);
        assert!(output.contains(".flex{display:flex;}"), "{output}");
        assert!(backend.hover(hover(source.find("p&#45;8").unwrap() + 3)).await.unwrap().is_none());
        assert!(backend
            .hover(hover(source.rfind("p&#45;4").unwrap() + 3))
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn editor_memo_retains_misses_and_respects_entry_and_byte_limits() {
        let mut memo = super::EditorMemo::default();
        memo.insert(0, None, 0);
        assert_eq!(memo.get(0), Some(None));
        for offset in 1..=super::EDITOR_MEMO_ENTRIES {
            memo.insert(offset, Some(offset), 1);
        }
        assert!(memo.get(0).is_none());
        assert_eq!(memo.entries.len(), super::EDITOR_MEMO_ENTRIES);
        memo.insert(100, Some(100), super::EDITOR_MEMO_BYTES);
        assert_eq!(memo.bytes, super::EDITOR_MEMO_BYTES);
        assert_eq!(memo.entries.len(), 1);
        memo.insert(200, Some(200), super::EDITOR_MEMO_BYTES + 1);
        assert!(memo.get(200).is_none());
        assert_eq!(memo.get(100), Some(Some(100)));
    }

    #[tokio::test]
    async fn stylesheet_hover_memo_preserves_misses_and_refreshes_after_semantics_change() {
        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let uri = Url::parse("untitled:app.css").unwrap();
        let source = ".panel { @apply bg-brand; /* flex */ }";
        backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), "css".into(), 1, source.into()),
            })
            .await;
        let offset = |name: &str| source.find(name).unwrap() + 1;
        let hover = |name: &str| HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: position_at(source, offset(name) as u32),
            },
            work_done_progress_params: Default::default(),
        };
        assert!(backend.hover(hover("flex")).await.unwrap().is_none());
        assert!(backend.hover(hover("flex")).await.unwrap().is_none());
        let before = backend.hover(hover("bg-brand")).await.unwrap().unwrap();
        assert!(!format!("{:?}", before.contents).contains("#123456"));
        let original = backend.lock_state().query_snapshot(&uri).unwrap();
        let cache = |offset| original.analysis.hovers.lock().unwrap().entries.get(offset);
        assert!(matches!(cache(offset("flex")), Some(None)));
        let saved = cache(offset("bg-brand")).unwrap().unwrap();
        assert_eq!(backend.hover(hover("bg-brand")).await.unwrap(), Some(before));
        assert!(Arc::ptr_eq(&saved, &cache(offset("bg-brand")).unwrap().unwrap()));

        let config =
            windrust_config::parse_json(r##"{"theme":{"colors":{"brand":"#123456"}}}"##).unwrap();
        backend.lock_state().compiler = Arc::new(Compiler::new(super::compiler_config(&config)));
        let current = backend.lock_state().query_snapshot(&uri).unwrap();
        assert!(Arc::ptr_eq(&original.analysis, &current.analysis));
        let after = backend.hover(hover("bg-brand")).await.unwrap().unwrap();
        assert!(format!("{:?}", after.contents).contains("#123456"));
        assert!(cache(offset("flex")).is_none());
    }

    #[test]
    fn cached_offsets_match_utf16_lookup_across_document_lines() {
        for source in ["", "🚀a\r\nélan\n", "hello\nworld", "\n\n"] {
            let analysis = super::HostAnalysis::default();
            for line in 0..5 {
                for character in 0..12 {
                    let position = Position { line, character };
                    assert_eq!(analysis.offset_at(source, position), offset_at(source, position));
                }
            }
        }
    }

    #[test]
    fn detects_source_kinds_from_editor_paths() {
        assert!(matches!(file_kind("src/App.tsx"), FileKind::JavaScript(_)));
        assert!(matches!(file_kind("src/App.vue"), FileKind::Framework(_)));
        assert!(matches!(file_kind("src/App.html"), FileKind::Framework(_)));
    }

    #[test]
    fn converts_utf8_byte_spans_to_utf16_lsp_positions() {
        let source = "é\n<div class=\"p-4\">";
        let start = source.find("p-4").expect("candidate exists") as u32;
        let range = lsp_range(source, Span::new(start, start + 3).expect("span is valid"));

        assert_eq!(range.start.line, 1);
        assert_eq!(range.start.character, 12);
        assert_eq!(position_at(source, start), range.start);
    }

    #[test]
    fn batches_unicode_diagnostic_endpoints_including_duplicates() {
        let source = "a😀b\né🌍z\n";
        let spans = [
            Span::new(0, 5).unwrap(),
            Span::new(7, 13).unwrap(),
            Span::new(5, 7).unwrap(),
            Span::new(0, 5).unwrap(),
            Span::new(2, 999).unwrap(),
        ];
        let ranges = diagnostic_ranges(source, &spans);
        assert_eq!(ranges, spans.map(|span| lsp_range(source, span)));
        assert_eq!(ranges[0].end, Position { line: 0, character: 3 });
        assert_eq!(ranges[1].end, Position { line: 1, character: 3 });
    }

    #[test]
    #[ignore]
    fn benchmark_diagnostic_ranges() {
        let source = "a😀b\n".repeat(1_000);
        let spans = (0..1_000)
            .map(|index| Span::new(7 * index, 7 * index + 5).unwrap())
            .collect::<Vec<_>>();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let ranges = std::hint::black_box(diagnostic_ranges(
                std::hint::black_box(&source),
                std::hint::black_box(&spans),
            ));
            assert!(ranges.iter().all(|range| range.end.character == 3));
        }
        println!("100 iterations: {:?}", start.elapsed());
    }

    #[tokio::test]
    #[ignore]
    async fn benchmark_repeated_native_hover() {
        use std::time::{Duration, Instant};

        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let cases = [
            (
                "app.tsx",
                r#"const view = <div className="flex p-4" />;"#,
                (0..3_000)
                    .map(|index| format!("const node{index} = <div className=\"flex\" />;\n"))
                    .collect::<String>(),
            ),
            (
                "app.css",
                ".target { @apply p-4 flex; }",
                ".tile { @apply grid items-center; }\n".repeat(3_000),
            ),
        ];
        for (path, suffix, mut source) in cases {
            let uri = Url::parse(&format!("untitled:{path}")).unwrap();
            source.push_str(suffix);
            let offset = (source.rfind("p-4").unwrap() + 1) as u32;
            let params = HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: position_at(&source, offset),
                },
                work_done_progress_params: Default::default(),
            };
            backend
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem::new(uri.clone(), path.into(), 1, source),
                })
                .await;
            let analysis = backend.lock_state().query_snapshot(&uri).unwrap().analysis;
            let expected = backend.hover(params.clone()).await.unwrap().unwrap();
            let mut warm = Vec::<Duration>::new();
            let mut cold = Vec::<Duration>::new();
            for index in 0..240 {
                let clear = index % 4 < 2;
                if clear {
                    *analysis.hovers.lock().unwrap() = super::HoverMemo::default();
                    *analysis.js_class_lists.lock().unwrap() = super::EditorMemo::default();
                }
                let start = Instant::now();
                let result = backend.hover(params.clone()).await.unwrap().unwrap();
                let elapsed = start.elapsed();
                assert_eq!(result, expected);
                if clear {
                    cold.push(elapsed);
                } else {
                    warm.push(elapsed);
                }
            }
            warm.sort_unstable();
            cold.sort_unstable();
            println!(
                "{path} median (120 hover calls each): parsed but unmemoized {:?}; memoized {:?}",
                cold[cold.len() / 2],
                warm[warm.len() / 2]
            );
        }
    }

    #[test]
    fn maps_lsp_positions_and_extracts_hover_words() {
        let source = "<div class=\"p-4\">";
        let position = Position { line: 0, character: 13 };

        assert_eq!(offset_at(source, position), Some(13));
        assert_eq!(word_at_position(source, position).as_deref(), Some("p-4"));
        assert!(Url::parse("file:///src/App.tsx").is_ok());
    }

    #[test]
    fn extracts_static_class_lists_for_generated_css_preview() {
        for (source, expected) in [
            (r#"<div class="flex p-4"></div>"#, "flex p-4"),
            (r#"<p>Don't</p><div class="flex p-4"></div>"#, "flex p-4"),
            (r#"<div title="Don't do it" class="flex p-4"></div>"#, "flex p-4"),
            (r#"<div title="a > b" class="flex p-4"></div>"#, "flex p-4"),
            (r#"<div title="trail\" CLASS="flex p-4"></div>"#, "flex p-4"),
            (r#"<div data-note='he said "hi" > ok' class="flex p-4"></div>"#, "flex p-4"),
            (r#"const view = <_Button className="flex p-4" />;"#, "flex p-4"),
            (r#"const view = <div data-x={a < b} className="flex p-4" />;"#, "flex p-4"),
            (r#"const view = <div style={{ color: 'red' }} className="flex p-4" />;"#, "flex p-4"),
            (
                r#"const x = "<";
const view = <div className="flex p-4" />;"#,
                "flex p-4",
            ),
            (r#"const view = <div className={"flex p-4"} />;"#, "flex p-4"),
            (
                r#"const view = <div className={`flex
p-4`} />;"#,
                "flex\np-4",
            ),
            (r#"<div v-bind:class="'flex p-4'"></div>"#, "flex p-4"),
            (r#"<div class:list="flex p-4"></div>"#, "flex p-4"),
        ] {
            let offset = source.find("p-4").expect("class token exists") as u32;
            let position = position_at(source, offset);
            assert_eq!(class_list_at_position(source, position).as_deref(), Some(expected));
        }

        for dynamic in [
            r#"const view = <div className={`flex ${kind}`} />;"#,
            r#"const view = <div className={"flex " + kind} />;"#,
            r#"<div class:list={'flex ' + kind}></div>"#,
            r#"<div title="class='flex p-4'"></div>"#,
            r#"const html = 'class="flex p-4"';"#,
        ] {
            let offset = dynamic.find("flex").expect("class token exists") as u32;
            assert_eq!(class_list_at_position(dynamic, position_at(dynamic, offset)), None);
        }
    }

    #[test]
    fn previews_classes_after_long_attribute_values() {
        let prefix = "data-text='a <> ' ".repeat(1_000);
        let source = format!(r#"<div {prefix} class="flex p-4"></div>"#);
        let offset = source.find("p-4").unwrap() as u32;
        assert_eq!(
            class_list_at_position(&source, position_at(&source, offset)).as_deref(),
            Some("flex p-4")
        );
    }

    #[test]
    fn completion_is_available_only_at_class_values_and_filters_the_prefix() {
        let compiler = Compiler::default();
        let html = Url::parse("file:///src/index.html").expect("uri parses");
        let jsx = Url::parse("file:///src/App.tsx").expect("uri parses");
        let javascript = Url::parse("file:///src/app.js").expect("uri parses");
        for (uri, source, marker) in [
            (&html, r#"<div class="é grid fl"></div>"#, "fl"),
            (&jsx, r#"const view = <div className={"grid fl"} />;"#, "fl"),
            (&javascript, r#"const styles = clsx("grid fl");"#, "fl"),
        ] {
            let offset = source.find(marker).expect("prefix exists") + marker.len();
            let position = position_at(source, u32::try_from(offset).expect("offset fits"));
            let items = completion_items(&compiler, uri, source, position).expect("class context");
            assert!(items.iter().any(|item| item.label == "flex"));
            assert!(items.iter().all(|item| item.label.starts_with("fl")));
        }

        let empty = r#"<div class=""></div>"#;
        let position = position_at(empty, 12);
        assert!(completion_items(&compiler, &html, empty, position)
            .is_some_and(|items| !items.is_empty()));
        assert!(completion_items(&compiler, &html, empty, Position::default()).is_none());

        let unrelated = r#"const value = "bg-";"#;
        let position = position_at(unrelated, 17);
        assert!(completion_items(&compiler, &javascript, unrelated, position).is_none());
        assert!(completion_items(&compiler, &javascript, "", Position::default()).is_none());
    }

    #[test]
    fn unquoted_classes_support_detection_completion_and_hover_words() {
        let compiler = Compiler::default();
        let html = Url::parse("file:///src/index.html").unwrap();
        for (source, value) in [
            ("<div class=fl/>", "fl"),
            ("<div className=p-4>", "p-4"),
            ("<div class:list=w-1/2/>", "w-1/2"),
            ("<div class =data-[state=open]:p-4>", "data-[state=open]:p-4"),
        ] {
            let offset = source.find(value).unwrap() + value.len();
            let position = position_at(source, offset as u32);
            assert_eq!(class_list_at_position(source, position).as_deref(), Some(value));
            assert_eq!(word_at_position(source, position).as_deref(), Some(value));
        }
        let source = "<div class=fl/>";
        let position = position_at(source, source.find("fl").unwrap() as u32 + 2);
        assert!(completion_items(&compiler, &html, source, position)
            .unwrap()
            .iter()
            .any(|item| item.label == "flex"));
        assert!(compiler
            .hover(
                &word_at_position("<div class=p-4/>", Position { line: 0, character: 13 }).unwrap()
            )
            .is_some());
        for source in [
            "<div :class=dynamic>",
            "<div v-bind:class=dynamic>",
            "<div class={dynamic}>",
            "<div class=foo{bar}>",
        ] {
            let offset = source.find("dynamic").or_else(|| source.find("foo")).unwrap() as u32;
            assert_eq!(class_list_at_position(source, position_at(source, offset)), None);
        }
    }

    #[test]
    fn diagnostics_coalesce_edits_without_committing_stale_text() {
        let uri = Url::parse("file:///src/index.html").expect("uri parses");
        let mut state = ServerState::default();
        assert!(state.update_document(uri.clone(), "one".into(), 1, true));
        let first = state.diagnostic_job(&uri).expect("first compile starts");

        assert!(state.update_document(uri.clone(), "two".into(), 2, false));
        assert!(!state.update_document(uri.clone(), "old".into(), 1, false));
        assert!(state.diagnostic_job(&uri).is_none());
        assert_eq!(state.accept_diagnostics(first, Compiler::default()), JobResult::Retry);

        let latest = state.diagnostic_job(&uri).expect("latest compile starts");
        assert_eq!(latest.version, 2);
        assert_eq!(&*latest.text, "two");
        assert!(latest.compiler.is_some(), "reuses incremental cache");
        assert_eq!(state.accept_diagnostics(latest, Compiler::default()), JobResult::Applied);
    }

    #[test]
    fn opening_preparation_preserves_edits_and_rejects_closed_lifetimes() {
        let uri = Url::parse("file:///src/index.html").unwrap();
        let root = PathBuf::from("/src");
        let mut state = ServerState::default();
        let first = state.begin_open(uri.clone(), "old".into(), 1);
        assert!(state.update_document(uri.clone(), "new".into(), 2, false));
        assert!(state.diagnostic_job(&uri).is_none());
        assert!(state.finish_open(&uri, &first, Some((root.clone(), WorkspaceState::default()))));
        let job = state.diagnostic_job(&uri).unwrap();
        assert_eq!(job.version, 2);
        assert_eq!(&*job.text, "new");
        state.documents.remove(&uri);
        state.implicit_roots.remove(&root);
        state.workspaces.remove(&root);

        let closed = state.begin_open(uri.clone(), "closed".into(), 1);
        state.documents.remove(&uri);
        let reopened = state.begin_open(uri.clone(), "reopened".into(), 1);
        assert!(!state.finish_open(&uri, &closed, Some((root.clone(), WorkspaceState::default()))));
        assert!(state.workspaces.is_empty());
        assert!(state.diagnostic_job(&uri).is_none());
        assert!(state.finish_open(&uri, &reopened, Some((root, WorkspaceState::default()))));
        assert_eq!(&*state.diagnostic_job(&uri).unwrap().text, "reopened");
    }

    #[test]
    fn replaced_workspace_rejects_old_reload_even_at_same_revision() {
        let old = WorkspaceState::default();
        let old_lifetime = Arc::clone(&old.lifetime);
        let replacement = WorkspaceState::default();
        assert_eq!(old.reload_revision, replacement.reload_revision);
        assert!(old.matches_reload(&old_lifetime, old.reload_revision));
        assert!(!replacement.matches_reload(&old_lifetime, old.reload_revision));
    }

    #[test]
    fn diagnostics_discard_old_semantics_and_closed_sessions() {
        let uri = Url::parse("file:///src/index.html").expect("uri parses");
        let mut state = ServerState::default();
        assert!(state.update_document(uri.clone(), "same".into(), 1, true));
        let before_reload = state.diagnostic_job(&uri).expect("compile starts");
        state.compiler = Arc::new(Compiler::default());
        assert_eq!(state.accept_diagnostics(before_reload, Compiler::default()), JobResult::Retry);

        let before_close = state.diagnostic_job(&uri).expect("retries with current semantics");
        assert!(before_close.compiler.is_none());
        state.documents.remove(&uri);
        assert!(state.update_document(uri.clone(), "same".into(), 1, true));
        assert_eq!(state.accept_diagnostics(before_close, Compiler::default()), JobResult::Closed);
        assert!(state.diagnostic_job(&uri).is_some());
    }

    #[tokio::test]
    async fn completed_diagnostics_wait_for_a_queued_document_close() {
        let (service, _socket) = LspService::new(Backend::new);
        let backend = service.inner();
        let uri = Url::parse("file:///src/index.html").expect("uri parses");
        let job = {
            let mut state = backend.state.lock().expect("state is available");
            assert!(state.update_document(uri.clone(), "one".into(), 1, true));
            state.diagnostic_job(&uri).expect("compile starts")
        };

        // Hold the publication slot so the close queues ahead of the finished compile.
        let publication = backend.publication.lock().await;
        let mut close = pin!(backend.did_close(DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
        }));
        let mut publish = pin!(backend.publish_job(&uri, job, Compiler::default(), Vec::new()));
        poll_fn(|cx| {
            assert!(close.as_mut().poll(cx).is_pending());
            assert!(publish.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(publication);

        let ((), result) = tokio::join!(close, publish);
        assert_eq!(result, JobResult::Closed);
        assert!(backend.state.lock().expect("state is available").documents.is_empty());
    }

    #[tokio::test]
    async fn reloads_config_without_client_file_watching() {
        // This test drives the backend directly. Close the client stream because
        // no transport is running to consume the reload notifications.
        let (service, _) = LspService::new(Backend::new);
        let backend = service.inner();
        let root = std::env::temp_dir().join(format!("windrust-lsp-poll-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("workspace exists");
        let config_path = root.join(super::WORKSPACE_CONFIG);
        backend.lock_state().workspaces.insert(
            root.clone(),
            WorkspaceState { config_path: config_path.clone(), ..Default::default() },
        );
        let uri = Url::from_file_path(root.join("index.html")).expect("URI is valid");
        std::fs::write(&config_path, r##"{"theme":{"colors":{"brand":"#123456"}}}"##)
            .expect("configuration writes");

        backend.refresh_unwatched_configs(false).await;
        let compiler = Arc::clone(compiler_for_uri(&backend.lock_state(), &uri));
        assert!(compiler.hover("bg-brand").and_then(|info| info.css).is_some());

        std::fs::remove_file(&config_path).expect("configuration removes");
        backend.refresh_unwatched_configs(false).await;
        let compiler = Arc::clone(compiler_for_uri(&backend.lock_state(), &uri));
        assert!(compiler.hover("bg-brand").and_then(|info| info.css).is_none());
        std::fs::remove_dir(root).expect("workspace removes");
    }

    #[tokio::test]
    async fn reloads_equal_size_configuration_with_identical_modified_time() {
        use std::fs::{self, FileTimes, OpenOptions};

        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let root = std::env::temp_dir().join(format!("windrust-lsp-stamp-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let config_path = root.join(super::WORKSPACE_CONFIG);
        backend.lock_state().workspaces.insert(
            root.clone(),
            WorkspaceState { config_path: config_path.clone(), ..Default::default() },
        );
        fs::write(&config_path, r##"{"theme":{"colors":{"brand":"#111111"}}}"##).unwrap();
        let original = fs::metadata(&config_path).unwrap();
        let uri = Url::from_file_path(root.join("index.html")).unwrap();
        let current_css = || {
            compiler_for_uri(&backend.lock_state(), &uri).hover("bg-brand").unwrap().css.unwrap()
        };
        backend.refresh_unwatched_configs(false).await;
        assert!(current_css().contains("#111111"));

        fs::write(&config_path, r##"{"theme":{"colors":{"brand":"#222222"}}}"##).unwrap();
        OpenOptions::new()
            .write(true)
            .open(&config_path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(original.modified().unwrap()))
            .unwrap();
        let rewritten = fs::metadata(&config_path).unwrap();
        assert_eq!(rewritten.len(), original.len());
        assert_eq!(rewritten.modified().unwrap(), original.modified().unwrap());
        backend.refresh_unwatched_configs(false).await;
        assert!(current_css().contains("#222222"));

        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rootless_documents_use_independent_reloadable_configs() {
        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let root = std::env::temp_dir().join(format!(
            "windrust-lsp-rootless-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let first = root.join("first");
        let second = root.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let first_config = first.join(super::WORKSPACE_CONFIG);
        let legacy = first.join(super::LEGACY_WORKSPACE_CONFIG);
        std::fs::write(&legacy, r##"{"theme":{"colors":{"brand":"#333333"}}}"##).unwrap();
        std::fs::write(&first_config, r##"{"theme":{"colors":{"brand":"#111111"}}}"##).unwrap();
        std::fs::write(
            second.join(super::WORKSPACE_CONFIG),
            r##"{"theme":{"colors":{"brand":"#222222"}}}"##,
        )
        .unwrap();
        let one = Url::from_file_path(first.join("index.html")).unwrap();
        let another = Url::from_file_path(first.join("other.html")).unwrap();
        let two = Url::from_file_path(second.join("index.html")).unwrap();
        for uri in [&one, &another, &two] {
            backend
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: uri.clone(),
                        language_id: "html".into(),
                        version: 1,
                        text: "<div class=\"bg-brand\"></div>".into(),
                    },
                })
                .await;
        }
        let css = |uri: &Url| {
            compiler_for_uri(&backend.lock_state(), uri)
                .hover("bg-brand")
                .and_then(|info| info.css)
                .unwrap_or_default()
        };
        assert!(css(&one).contains("#111111"));
        assert!(css(&two).contains("#222222"));
        assert_eq!(backend.lock_state().implicit_roots.len(), 2);

        backend.watching_config.store(true, std::sync::atomic::Ordering::Relaxed);
        std::fs::write(&first_config, r##"{"theme":{"colors":{"brand":"#abcdef"}}} "##).unwrap();
        let poll = std::time::Instant::now() + std::time::Duration::from_secs(60);
        backend.lock_state().last_config_poll = Some(poll);
        let edit = |version| DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier::new(one.clone(), version),
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: r#"<div class="bg-brand"></div>"#.into(),
            }],
        };
        backend.did_change(edit(2)).await;
        assert_eq!(backend.lock_state().last_config_poll, Some(poll));
        assert_eq!(backend.lock_state().documents[&one].version, 2);
        assert!(css(&one).contains("#111111"));

        backend.lock_state().last_config_poll = None;
        backend.did_change(edit(3)).await;
        assert!(css(&one).contains("#abcdef"));
        assert!(css(&two).contains("#222222"));
        std::fs::remove_file(&first_config).unwrap();
        backend.refresh_unwatched_configs(false).await;
        assert!(css(&one).contains("#333333"));
        std::fs::remove_file(&legacy).unwrap();
        backend.refresh_unwatched_configs(false).await;
        assert!(css(&one).is_empty());
        assert!(css(&two).contains("#222222"));

        for uri in [&one, &another, &two] {
            backend
                .did_close(DidCloseTextDocumentParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                })
                .await;
            if uri == &one {
                assert!(backend.lock_state().implicit_roots.contains(&first));
            }
        }
        assert!(backend.lock_state().implicit_roots.is_empty());
        assert!(backend.lock_state().workspaces.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn hover_is_limited_to_class_list_contexts() {
        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        for (path, text, word, expected) in [
            ("index.html", "<p>mystery</p>", "mystery", None),
            ("index.html", r#"<p title="mystery"></p>"#, "mystery", None),
            ("index.html", r#"<p title="flex"></p>"#, "flex", None),
            ("index.html", "<p>flex</p>", "flex", None),
            (
                "index.html",
                r#"<script>const styles = clsx("flex");</script>"#,
                "flex",
                Some("display:flex"),
            ),
            ("index.html", r#"<script>const title = "flex";</script>"#, "flex", None),
            (
                "index.html",
                r#"<script type="text/plain">const styles = clsx("flex");</script>"#,
                "flex",
                None,
            ),
            ("script.js", "const mystery = 0;", "mystery", None),
            ("script.js", r#"const title = "flex";"#, "flex", None),
            ("widget.astro", r#"<div class:list={['flex']}></div>"#, "flex", Some("display:flex")),
            ("widget.svelte", r#"<div class:flex={visible}></div>"#, "flex", Some("display:flex")),
            (
                "widget.vue",
                r#"<template><div :class="['flex']"></div></template>"#,
                "flex",
                Some("display:flex"),
            ),
            ("styles.css", r#".card { @apply flex; }"#, "flex", Some("display:flex")),
            ("styles.css", r#"page { @apply flex; }"#, "flex", Some("display:flex")),
            ("styles.css", r#"@page { @apply flex; }"#, "flex", None),
            (
                "styles.css",
                r#"@media (min-width: 600px) { .card { @apply flex; } }"#,
                "flex",
                Some("display:flex"),
            ),
            (
                "styles.css",
                "\u{feff}@media (min-width: 600px) { .card { @apply flex; } }",
                "flex",
                Some("display:flex"),
            ),
            ("styles.css", r#".card { content: "@apply flex"; }"#, "flex", None),
            ("styles.css", r#".card { /* @apply flex; */ }"#, "flex", None),
            ("styles.css", r#".card { display: flex; }"#, "flex", None),
            ("styles.css", r#".card { @apply flex }"#, "flex", None),
            ("styles.css", r#".card { &:hover { @apply flex; } }"#, "flex", None),
            (
                "script.js",
                r#"const styles = clsx("mystery");"#,
                "mystery",
                Some("Unknown utility family"),
            ),
            (
                "index.html",
                r#"<div class="mystery"></div>"#,
                "mystery",
                Some("Unknown utility family"),
            ),
            (
                "index.html",
                r#"<div class="flex p-4"></div>"#,
                "flex",
                Some("Generated class-list CSS"),
            ),
        ] {
            let uri = Url::parse(&format!("file:///virtual/{path}")).unwrap();
            backend
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: uri.clone(),
                        language_id: String::new(),
                        version: 1,
                        text: text.into(),
                    },
                })
                .await;
            let position = position_at(text, (text.find(word).unwrap() + 1) as u32);
            let hover = backend
                .hover(HoverParams {
                    text_document_position_params: TextDocumentPositionParams::new(
                        TextDocumentIdentifier::new(uri),
                        position,
                    ),
                    work_done_progress_params: Default::default(),
                })
                .await
                .unwrap();
            match expected {
                None => assert!(hover.is_none(), "unexpected hover for {text}: {hover:?}"),
                Some(message) => {
                    assert!(format!("{hover:?}").contains(message), "{text}: {hover:?}")
                }
            }
        }
    }

    #[tokio::test]
    async fn configured_and_implicit_roots_coexist() {
        let (service, socket) = LspService::new(Backend::new);
        drop(socket);
        let backend = service.inner();
        let root = std::env::temp_dir().join(format!(
            "windrust-lsp-mixed-roots-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let explicit = root.join("explicit");
        let nested = explicit.join("nested");
        let implicit = root.join("implicit");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&implicit).unwrap();
        let configure = |root: &std::path::Path, color: &str| {
            let path = root.join(super::WORKSPACE_CONFIG);
            std::fs::write(path, format!(r#"{{"theme":{{"colors":{{"brand":"{color}"}}}}}}"#))
                .unwrap();
        };
        configure(&explicit, "#111111");
        configure(&nested, "#222222");
        configure(&implicit, "#333333");
        let explicit_uri = Url::from_file_path(&explicit).unwrap();
        backend
            .initialize(InitializeParams {
                workspace_folders: Some(vec![tower_lsp::lsp_types::WorkspaceFolder {
                    uri: explicit_uri,
                    name: "explicit".into(),
                }]),
                ..Default::default()
            })
            .await
            .unwrap();
        backend.watching_config.store(true, std::sync::atomic::Ordering::Relaxed);
        let inside = Url::from_file_path(nested.join("index.html")).unwrap();
        let outside = Url::from_file_path(implicit.join("index.html")).unwrap();
        let source = r#"<div class="bg-brand"></div>"#;
        for uri in [&inside, &outside] {
            backend
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: uri.clone(),
                        language_id: "html".into(),
                        version: 1,
                        text: source.into(),
                    },
                })
                .await;
        }
        let css = |uri: &Url| {
            compiler_for_uri(&backend.lock_state(), uri)
                .hover("bg-brand")
                .and_then(|info| info.css)
                .unwrap_or_default()
        };
        assert!(css(&inside).contains("#111111"));
        assert!(css(&outside).contains("#333333"));
        assert_eq!(backend.lock_state().implicit_roots.len(), 1);

        configure(&implicit, "rebeccapurple");
        backend.refresh_unwatched_configs(false).await;
        assert!(css(&outside).contains("rebeccapurple"));
        assert!(css(&inside).contains("#111111"));
        backend
            .did_close(DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier::new(outside),
            })
            .await;
        assert!(backend.lock_state().implicit_roots.is_empty());
        assert_eq!(backend.lock_state().workspaces.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn recovers_document_compilation_after_poisoned_lock() {
        let (service, _socket) = LspService::new(Backend::new);
        let backend = service.inner();
        let uri = Url::parse("file:///src/index.html").expect("URI is valid");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut state = backend.state.lock().unwrap();
            assert!(state.update_document(uri.clone(), "one".into(), 1, true));
            assert!(state.diagnostic_job(&uri).is_some());
            panic!("simulate interrupted state update");
        }));
        assert!(result.is_err());
        assert!(backend.state.is_poisoned());
        assert!(backend.lock_state().diagnostic_job(&uri).is_some());
        assert!(!backend.state.is_poisoned());
    }

    #[tokio::test]
    async fn poisoned_in_flight_diagnostics_retry_without_touching_new_jobs() {
        let (service, _socket) = LspService::new(Backend::new);
        let backend = service.inner();
        let uri = Url::parse("file:///src/index.html").unwrap();
        let job = {
            let mut state = backend.lock_state();
            state.update_document(uri.clone(), "p-4".into(), 1, true);
            state.diagnostic_job(&uri).unwrap()
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = backend.state.lock().unwrap();
            panic!("poison");
        }));
        assert_eq!(
            backend.lock_state().accept_diagnostics(job, Compiler::default()),
            JobResult::Retry
        );
        let retry = backend.lock_state().diagnostic_job(&uri).unwrap();
        assert_eq!(
            backend.lock_state().accept_diagnostics(retry, Compiler::default()),
            JobResult::Applied
        );

        let old = backend.lock_state().diagnostic_job(&uri).unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = backend.state.lock().unwrap();
            panic!("poison");
        }));
        let current = backend.lock_state().diagnostic_job(&uri).unwrap();
        assert_eq!(
            backend.lock_state().accept_diagnostics(old, Compiler::default()),
            JobResult::Closed
        );
        assert!(backend.lock_state().diagnostic_job(&uri).is_none());
        assert_eq!(
            backend.lock_state().accept_diagnostics(current, Compiler::default()),
            JobResult::Applied
        );

        let old_open = backend.lock_state().diagnostic_job(&uri).unwrap();
        {
            let mut state = backend.lock_state();
            state.documents.remove(&uri);
            state.update_document(uri.clone(), "p-8".into(), 2, true);
        }
        let new_open = backend.lock_state().diagnostic_job(&uri).unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = backend.state.lock().unwrap();
            panic!("poison");
        }));
        assert_eq!(
            backend.lock_state().accept_diagnostics(old_open, Compiler::default()),
            JobResult::Closed
        );
        assert_eq!(
            backend.lock_state().accept_diagnostics(new_open, Compiler::default()),
            JobResult::Retry
        );
        let retry = backend.lock_state().diagnostic_job(&uri).unwrap();
        assert_eq!(
            backend.lock_state().accept_diagnostics(retry, Compiler::default()),
            JobResult::Applied
        );
    }

    #[test]
    fn compiles_editor_documents_with_host_specific_extraction() {
        let uri = Url::parse("file:///src/Button.tsx").expect("URI is valid");
        let mut compiler = Compiler::default();
        let diagnostics = compile_document(
            &mut compiler,
            &uri,
            r#"export const Button = () => <button className="flex p-4" />;"#,
        );

        assert!(diagnostics.is_empty());
        let css = compiler.build().css().to_owned();
        assert!(css.contains(".flex{"));
        assert!(css.contains(".p-4{"));
    }

    #[test]
    fn workspace_configures_and_reloads_compiler_semantics() {
        let root = std::env::temp_dir().join(format!("windrust-lsp-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("temporary workspace exists");
        let config_path = root.join("windrust.json");
        std::fs::write(&config_path, r##"{"theme":{"colors":{"brand":"#123456"}}}"##)
            .expect("configuration writes");

        let config = load_workspace_config(&config_path)
            .expect("configuration parses")
            .expect("configuration exists");
        assert!(config.theme().color("brand").is_some());

        let (compiler, _) = load_reloaded_config(&config_path).expect("configuration reloads");
        assert!(compiler.hover("bg-brand").and_then(|info| info.css).is_some());

        let legacy = root.join(LEGACY_WORKSPACE_CONFIG);
        std::fs::write(&legacy, r##"{"theme":{"colors":{"legacy-brand":"#654321"}}}"##)
            .expect("legacy configuration writes");
        let (compiler, _) =
            load_reloaded_config(&config_path).expect("canonical configuration takes precedence");
        assert!(compiler.hover("bg-brand").and_then(|info| info.css).is_some());
        assert!(compiler.hover("bg-legacy-brand").and_then(|info| info.css).is_none());

        std::fs::remove_file(&config_path).expect("configuration removes");
        let (compiler, _) =
            load_reloaded_config(&config_path).expect("legacy configuration reloads");
        assert!(compiler.hover("bg-legacy-brand").and_then(|info| info.css).is_some());

        std::fs::remove_file(&legacy).expect("legacy configuration removes");
        let (compiler, _) =
            load_reloaded_config(&config_path).expect("missing configuration falls back");
        assert!(compiler.hover("bg-brand").and_then(|info| info.css).is_none());
        std::fs::remove_dir(&root).expect("temporary workspace removes");
    }

    #[test]
    fn uses_workspace_specific_configuration_in_multiroot_sessions() {
        let suffix = std::process::id();
        let first = std::env::temp_dir().join(format!("windrust-lsp-one-{suffix}"));
        let second = std::env::temp_dir().join(format!("windrust-lsp-two-{suffix}"));
        std::fs::create_dir_all(&first).expect("first workspace exists");
        std::fs::create_dir_all(&second).expect("second workspace exists");
        let first_config = first.join("windrust.json");
        let second_config = second.join("windrust.json");
        std::fs::write(&first_config, r##"{"theme":{"colors":{"brand":"#111111"}}}"##)
            .expect("first configuration writes");
        std::fs::write(&second_config, r##"{"theme":{"colors":{"brand":"#222222"}}}"##)
            .expect("second configuration writes");

        let mut state = ServerState::default();
        for (root, path) in
            [(first.clone(), first_config.clone()), (second.clone(), second_config.clone())]
        {
            let config = load_workspace_config(&path)
                .expect("configuration parses")
                .expect("configuration exists");
            let mut workspace = WorkspaceState { config_path: path, ..Default::default() };
            workspace.compiler = Arc::new(Compiler::new(config));
            state.workspaces.insert(root, workspace);
        }

        let first_uri = Url::from_file_path(first.join("index.html")).expect("URI is valid");
        let second_uri = Url::from_file_path(second.join("index.html")).expect("URI is valid");
        let mut first_compiler = compiler_for_uri(&state, &first_uri).as_ref().clone();
        let mut second_compiler = compiler_for_uri(&state, &second_uri).as_ref().clone();
        compile_document(&mut first_compiler, &first_uri, r#"<div class="bg-brand"></div>"#);
        compile_document(&mut second_compiler, &second_uri, r#"<div class="bg-brand"></div>"#);

        let first_css = first_compiler.build().css().to_owned();
        let second_css = second_compiler.build().css().to_owned();
        assert!(first_css.contains("#111111"));
        assert!(!first_css.contains("#222222"));
        assert!(second_css.contains("#222222"));
        assert!(!second_css.contains("#111111"));

        for root in [&first, &second] {
            std::fs::remove_file(root.join("windrust.json")).expect("configuration removes");
            std::fs::remove_dir(root).expect("workspace removes");
        }
    }

    #[test]
    fn reports_global_browser_compatibility_warnings_for_open_documents() {
        let uri = Url::parse("file:///src/App.html").expect("URI is valid");
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        let diagnostics = compile_document(&mut compiler, &uri, r#"<div class="blur-sm"></div>"#);
        assert!(compiler.build().diagnostics().iter().any(|diagnostic| {
            diagnostic.code().as_str() == "browser.unsupported-feature"
                && diagnostic.source().is_none()
        }));

        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.code
                == Some(NumberOrString::String("browser.unsupported-feature".to_owned()))
        }));
    }

    #[test]
    fn reports_source_spans_for_invalid_editor_candidates() {
        let uri = Url::parse("file:///src/App.html").expect("URI is valid");
        let mut compiler = Compiler::default();
        let diagnostics = compile_document(&mut compiler, &uri, r#"<div class="p-[]"></div>"#);

        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            diagnostics[0].code.as_ref().map(|code| match code {
                NumberOrString::String(code) => code.clone(),
                NumberOrString::Number(code) => code.to_string(),
            }),
            Some("syntax.empty-arbitrary-value".to_owned())
        );
        assert_eq!(diagnostics[0].range.start, Position::new(0, 15));
        assert_eq!(diagnostics[0].range.start, diagnostics[0].range.end);
        assert!(diagnostics[0].message.contains("byte 15"));
    }
}
