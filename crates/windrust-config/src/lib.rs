//! Declarative, runtime-independent configuration loading for host adapters.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{collections::BTreeMap, error::Error, fmt, fs, io::Read, path::Path};

use serde::Deserialize;
use windrust_css_ir::{BrowserTarget, CssSerializationMode};
use windrust_theme::{Theme, ThemeBuilder, ThemeValidationError};
use windrust_utilities::{
    ColorKind, Dimension, FilterKind, MaskGradient, MaskKind, MaskStop, SpacingEdge,
    TransformOperation, UtilityDefinition, UtilityRegistry, ValueNamespace,
};
use windrust_variants::{VariantDefinition, VariantRegistry};

mod preset_themes;

use preset_themes::{
    tailwind_v3_theme, tailwind_v3_theme_builder, tailwind_v4_theme, tailwind_v4_theme_builder,
};

/// A named compatibility profile applied before user extensions.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompatibilityPreset {
    /// The native WindRust baseline semantics.
    #[default]
    WindRust,
    /// The documented Tailwind-inspired subset implemented by this release.
    TailwindV4Subset,
    /// The explicitly scoped Tailwind-inspired v3 grammar profile.
    TailwindV3Subset,
}

impl CompatibilityPreset {
    /// Returns the stable preset identifier.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::WindRust => "windrust",
            Self::TailwindV4Subset => "tailwind-v4-subset",
            Self::TailwindV3Subset => "tailwind-v3-subset",
        }
    }
}

/// A composable declarative preset fragment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preset {
    /// Stable preset identifier.
    pub id: String,
    /// Preset semantic version.
    pub version: String,
    /// Utility definitions contributed by the preset.
    pub utilities: UtilityRegistry,
    /// Variant definitions contributed by the preset.
    pub variants: VariantRegistry,
    /// Theme fragment contributed by the preset.
    pub theme: Theme,
    /// Compatibility profile name.
    pub compatibility: CompatibilityPreset,
}

impl Preset {
    /// Returns the native built-in preset.
    #[must_use]
    pub fn native() -> Self {
        Self {
            id: "windrust".to_owned(),
            version: "0.1.0".to_owned(),
            utilities: UtilityRegistry::default(),
            variants: VariantRegistry::default(),
            theme: Theme::default(),
            compatibility: CompatibilityPreset::WindRust,
        }
    }

    /// Returns the scoped Tailwind-v4-like preset.
    #[must_use]
    pub fn tailwind_v4_like() -> Self {
        Self {
            id: "tailwind-v4-subset".to_owned(),
            version: "0.1.0".to_owned(),
            utilities: UtilityRegistry::default(),
            variants: VariantRegistry::default(),
            theme: tailwind_v4_theme(),
            compatibility: CompatibilityPreset::TailwindV4Subset,
        }
    }

    /// Returns the scoped Tailwind-v3-like preset.
    #[must_use]
    pub fn tailwind_v3_like() -> Self {
        Self {
            id: "tailwind-v3-subset".to_owned(),
            version: "0.1.0".to_owned(),
            utilities: UtilityRegistry::default(),
            variants: VariantRegistry::default(),
            theme: tailwind_v3_theme(),
            compatibility: CompatibilityPreset::TailwindV3Subset,
        }
    }
}

/// A validated configuration file ready to be translated into compiler options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigFile {
    preset: CompatibilityPreset,
    theme: Theme,
    theme_overlay: Theme,
    utilities: UtilityRegistry,
    variants: VariantRegistry,
    serialization_mode: CssSerializationMode,
    browser_target: BrowserTarget,
}

impl ConfigFile {
    /// Returns the built-in configuration for a compatibility preset.
    #[must_use]
    pub fn for_preset(preset: CompatibilityPreset) -> Self {
        let preset_data = match preset {
            CompatibilityPreset::WindRust => Preset::native(),
            CompatibilityPreset::TailwindV4Subset => Preset::tailwind_v4_like(),
            CompatibilityPreset::TailwindV3Subset => Preset::tailwind_v3_like(),
        };
        Self {
            preset,
            theme: preset_data.theme,
            theme_overlay: ThemeBuilder::empty().build(),
            utilities: preset_data.utilities,
            variants: preset_data.variants,
            serialization_mode: CssSerializationMode::Minified,
            browser_target: BrowserTarget::Modern,
        }
    }

    /// Returns the selected compatibility profile.
    #[must_use]
    pub const fn preset(&self) -> CompatibilityPreset {
        self.preset
    }

    /// Returns the configured theme.
    #[must_use]
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Returns the utility registry after preset and plugin extensions are applied.
    #[must_use]
    pub const fn utilities(&self) -> &UtilityRegistry {
        &self.utilities
    }

    /// Returns the variant registry after preset and plugin extensions are applied.
    #[must_use]
    pub const fn variants(&self) -> &VariantRegistry {
        &self.variants
    }

    /// Returns the configured output mode.
    #[must_use]
    pub const fn serialization_mode(&self) -> CssSerializationMode {
        self.serialization_mode
    }

    /// Returns the configured browser capability target.
    #[must_use]
    pub const fn browser_target(&self) -> BrowserTarget {
        self.browser_target
    }

    /// Merges a declarative plugin configuration into this configuration.
    ///
    /// Plugin utilities and variants replace same-named entries. Only theme tokens explicitly
    /// authored in the plugin or its extensions are overlaid. The receiving configuration
    /// retains its own preset, output mode, and browser target.
    pub fn extend_with_plugin(&mut self, plugin: &Self) {
        self.theme.extend(&plugin.theme_overlay);
        self.theme_overlay.extend(&plugin.theme_overlay);
        for (name, definition) in plugin.utilities.definitions() {
            self.utilities.register(name, definition.clone());
        }
        for (name, definition) in plugin.variants.definitions() {
            self.variants.register(name, definition.clone());
        }
    }

    /// Returns a deterministic configuration fingerprint.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash = fnv1a(0xcbf29ce484222325_u64, b"utilitycss-config-fingerprint-v3");
        hash = fnv1a(hash, &self.theme.fingerprint().to_le_bytes());
        hash = fnv1a(hash, &self.theme_overlay.fingerprint().to_le_bytes());
        for (name, definition) in self.utilities.definitions() {
            hash = fnv1a_text(hash, name);
            hash = fnv1a(hash, &definition.fingerprint().to_le_bytes());
        }
        hash = fnv1a(hash, &(self.utilities.order_aliases().len() as u64).to_le_bytes());
        for (alias, target) in self.utilities.order_aliases() {
            hash = fnv1a_text(hash, alias);
            hash = fnv1a_text(hash, target);
        }
        for (name, definition) in self.variants.definitions() {
            hash = fnv1a_text(hash, name);
            hash = fnv1a(hash, &definition.fingerprint().to_le_bytes());
        }
        hash = fnv1a_text(hash, self.preset.name());
        hash = fnv1a_text(
            hash,
            match self.serialization_mode {
                CssSerializationMode::Pretty => "pretty",
                CssSerializationMode::Minified => "minified",
            },
        );
        hash = fnv1a_text(hash, self.browser_target.as_str());
        hash
    }

    /// Validates all registry names and configured semantic definitions.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.theme.validate().map_err(ConfigError::InvalidTheme)?;
        self.utilities.validate().map_err(|error| ConfigError::InvalidPlugin {
            name: "utilities".to_owned(),
            message: error.to_string(),
        })?;
        self.variants.validate().map_err(|error| ConfigError::InvalidPlugin {
            name: match &error {
                windrust_variants::VariantRegistryError::InvalidName(name)
                | windrust_variants::VariantRegistryError::DuplicateName(name)
                | windrust_variants::VariantRegistryError::InvalidDefinition { name, .. } => {
                    name.clone()
                }
            },
            message: error.to_string(),
        })?;
        Ok(())
    }
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self::for_preset(CompatibilityPreset::WindRust)
    }
}

/// Errors raised while loading or validating configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// The JSON document could not be decoded.
    InvalidJson(String),
    /// The configuration file could not be read.
    Io {
        /// Path that failed to load.
        path: String,
        /// Host I/O error message.
        message: String,
    },
    /// The configuration path does not identify a regular file.
    NotRegularFile {
        /// Path that failed to load.
        path: String,
    },
    /// The configuration file exceeds the bounded host input size.
    TooLarge {
        /// Path that failed to load.
        path: String,
        /// Maximum accepted size in bytes.
        limit: u64,
    },
    /// The in-memory configuration exceeds the file size limit.
    InputTooLarge {
        /// Maximum accepted size in bytes.
        limit: u64,
    },
    /// The number of authored tokens, definitions, and declarations exceeds the limit.
    TooManyEntries {
        /// Maximum accepted number of entries.
        limit: usize,
    },
    /// The configured output mode is not recognized.
    InvalidMode(String),
    /// The configured compatibility profile is not recognized.
    InvalidPreset(String),
    /// The configured browser target is not recognized.
    InvalidBrowserTarget(String),
    /// A plugin utility or variant definition is invalid.
    InvalidPlugin {
        /// User-provided utility or variant name.
        name: String,
        /// Validation failure detail.
        message: String,
    },
    /// A configured theme token contains an unsafe CSS fragment.
    InvalidTheme(ThemeValidationError),
    /// The CSS-first configuration document is malformed or unsafe.
    InvalidCss(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => {
                write!(formatter, "invalid JSON configuration: {message}")
            }
            Self::Io { path, message } => {
                write!(formatter, "could not read configuration `{path}`: {message}")
            }
            Self::NotRegularFile { path } => {
                write!(formatter, "configuration `{path}` is not a regular file")
            }
            Self::TooLarge { path, limit } => {
                write!(formatter, "configuration `{path}` exceeds the {limit} byte limit")
            }
            Self::InputTooLarge { limit } => {
                write!(formatter, "configuration exceeds the {limit} byte limit")
            }
            Self::TooManyEntries { limit } => {
                write!(formatter, "configuration exceeds the {limit} entry limit")
            }
            Self::InvalidMode(mode) => write!(formatter, "invalid output mode `{mode}`"),
            Self::InvalidPreset(preset) => {
                write!(formatter, "invalid compatibility preset `{preset}`")
            }
            Self::InvalidBrowserTarget(target) => {
                write!(formatter, "invalid browser target `{target}`")
            }
            Self::InvalidPlugin { name, message } => {
                write!(formatter, "invalid plugin definition `{name}`: {message}")
            }
            Self::InvalidTheme(error) => write!(formatter, "invalid theme: {error}"),
            Self::InvalidCss(message) => write!(formatter, "invalid CSS configuration: {message}"),
        }
    }
}

impl Error for ConfigError {}

/// Parses a JSON configuration document.
pub fn parse_json(input: &str) -> Result<ConfigFile, ConfigError> {
    check_config_size(input)?;
    let raw: RawConfig =
        serde_json::from_str(input).map_err(|error| ConfigError::InvalidJson(error.to_string()))?;
    let utility_entries = raw
        .utilities
        .values()
        .map(|definition| match definition {
            RawUtilityDefinition::Composite { declarations, .. }
            | RawUtilityDefinition::Match { declarations, .. } => 1 + declarations.len(),
            RawUtilityDefinition::Static { .. } => 2,
            _ => 1,
        })
        .sum::<usize>();
    check_config_entries(raw.theme.entry_count() + utility_entries + raw.variants.len())?;
    let mode = match raw.mode.as_deref() {
        None | Some("minified") => CssSerializationMode::Minified,
        Some("pretty") => CssSerializationMode::Pretty,
        Some(mode) => return Err(ConfigError::InvalidMode(mode.to_owned())),
    };

    let browser_target = match raw.browser_target.as_deref() {
        None => BrowserTarget::Modern,
        Some(target) => BrowserTarget::parse(target)
            .map_err(|error| ConfigError::InvalidBrowserTarget(error.input().to_owned()))?,
    };

    let preset = match raw.preset.as_deref() {
        None | Some("windrust" | "utilitycss") => CompatibilityPreset::WindRust,
        Some("tailwind-v4-subset") => CompatibilityPreset::TailwindV4Subset,
        Some("tailwind-v3-subset") => CompatibilityPreset::TailwindV3Subset,
        Some(preset) => return Err(ConfigError::InvalidPreset(preset.to_owned())),
    };

    let mut builder = match preset {
        CompatibilityPreset::WindRust => Theme::builder(),
        CompatibilityPreset::TailwindV4Subset => tailwind_v4_theme_builder(),
        CompatibilityPreset::TailwindV3Subset => tailwind_v3_theme_builder(),
    };
    let mut overlay = ThemeBuilder::empty();
    macro_rules! theme_tokens {
        ($field:ident, $method:ident) => {
            for (key, value) in raw.theme.$field {
                builder = builder.$method(key.clone(), value.clone());
                overlay = overlay.$method(key, value);
            }
        };
    }
    theme_tokens!(colors, color);
    theme_tokens!(spacing, spacing);
    theme_tokens!(breakpoints, breakpoint);
    theme_tokens!(radii, radius);
    theme_tokens!(widths, width);
    theme_tokens!(heights, height);
    theme_tokens!(font_families, font_family);
    theme_tokens!(font_sizes, font_size);
    theme_tokens!(line_heights, line_height);
    theme_tokens!(letter_spacings, letter_spacing);
    theme_tokens!(shadows, shadow);
    theme_tokens!(durations, duration);
    theme_tokens!(easings, ease);
    theme_tokens!(z_indices, z_index);
    for (namespace, values) in raw.theme.custom {
        for (key, value) in values {
            builder = builder.token(namespace.clone(), key.clone(), value.clone());
            overlay = overlay.token(namespace.clone(), key, value);
        }
    }
    let mut utilities = UtilityRegistry::default();
    for (name, definition) in raw.utilities {
        utilities.register(name.clone(), utility_definition(&name, definition)?);
    }
    let mut variants = VariantRegistry::default();
    for (name, definition) in raw.variants {
        let definition = variant_definition(definition);
        variants.register(name, definition);
    }
    let config = ConfigFile {
        preset,
        theme: builder.build(),
        theme_overlay: overlay.build(),
        utilities,
        variants,
        serialization_mode: mode,
        browser_target,
    };
    config.validate()?;
    Ok(config)
}

/// Parses the supported CSS-first configuration subset.
///
/// Only `@theme`, `@utility`, and `@variant` directives are interpreted. Other CSS is rejected so
/// that configuration cannot accidentally execute or read host-language content.
pub fn parse_css(input: &str) -> Result<ConfigFile, ConfigError> {
    check_config_size(input)?;
    let mut entries = 0;
    let input = strip_css_comments(input)?;
    validate_css_surface(&input)?;
    let mut builder = Theme::builder();
    let mut overlay = ThemeBuilder::empty();
    for (_, block) in named_named_blocks(&input, "theme")? {
        let declarations = css_declarations(block)?;
        entries += declarations.len();
        check_config_entries(entries)?;
        for (property, value) in declarations {
            let Some(property) = property.strip_prefix("--") else {
                return Err(ConfigError::InvalidCss(
                    "@theme declarations must use custom properties".to_owned(),
                ));
            };
            let (namespace, key) = theme_variable(property);
            builder = builder.token(namespace.clone(), key.clone(), value.clone());
            overlay = overlay.token(namespace, key, value);
        }
    }

    let mut utilities = UtilityRegistry::default();
    for (index, (name, block)) in named_named_blocks(&input, "utility")?.into_iter().enumerate() {
        let declarations = css_declarations(block)?;
        entries += 1 + declarations.len();
        check_config_entries(entries)?;
        if declarations.is_empty() {
            return Err(ConfigError::InvalidCss(format!(
                "@utility `{name}` must contain at least one declaration"
            )));
        }
        let order = u16::try_from(500_usize.saturating_add(index)).unwrap_or(u16::MAX);
        let definition = if declarations.len() == 1 {
            let (property, value) = declarations.into_iter().next().unwrap_or_default();
            UtilityDefinition::static_declaration(property, value, order)
        } else {
            UtilityDefinition::composite(declarations, order)
        };
        utilities.register(name, definition);
    }

    let mut variants = VariantRegistry::default();
    let definitions = named_statements(&input, "variant")?;
    check_config_entries(entries + definitions.len())?;
    for (index, (name, body)) in definitions.into_iter().enumerate() {
        let order = u16::try_from(400_usize.saturating_add(index)).unwrap_or(u16::MAX);
        let body = body.trim();
        let body =
            body.strip_prefix('(').and_then(|body| body.strip_suffix(')')).unwrap_or(body).trim();
        if body.starts_with('@') {
            let body = body.strip_prefix('@').unwrap_or(body);
            let name_end = body
                .char_indices()
                .find(|(_, character)| character.is_whitespace() || *character == '(')
                .map_or(body.len(), |(offset, _)| offset);
            let at_name = body.get(..name_end).unwrap_or_default();
            let prelude = body.get(name_end..).unwrap_or_default().trim();
            if at_name.is_empty()
                || (prelude.is_empty() && !at_name.eq_ignore_ascii_case("starting-style"))
            {
                return Err(ConfigError::InvalidCss(format!(
                    "@variant `{name}` has an invalid at-rule"
                )));
            }
            variants.register(name, VariantDefinition::at_rule(at_name, prelude, order));
        } else if body.is_empty() {
            return Err(ConfigError::InvalidCss(format!("@variant `{name}` is empty")));
        } else {
            variants.register(name, VariantDefinition::selector(body, order));
        }
    }

    let config = ConfigFile {
        preset: CompatibilityPreset::WindRust,
        theme: builder.build(),
        theme_overlay: overlay.build(),
        utilities,
        variants,
        serialization_mode: CssSerializationMode::Minified,
        browser_target: BrowserTarget::Modern,
    };
    config.validate()?;
    Ok(config)
}

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

const MAX_CONFIG_ENTRIES: usize = 16_384;

fn check_config_size(input: &str) -> Result<(), ConfigError> {
    if input.len() as u64 > MAX_CONFIG_BYTES {
        return Err(ConfigError::InputTooLarge { limit: MAX_CONFIG_BYTES });
    }
    Ok(())
}

fn check_config_entries(entries: usize) -> Result<(), ConfigError> {
    if entries > MAX_CONFIG_ENTRIES {
        return Err(ConfigError::TooManyEntries { limit: MAX_CONFIG_ENTRIES });
    }
    Ok(())
}

/// Reads a regular UTF-8 configuration file with the same size limit as [`load`].
///
/// Returns its contents without parsing, for callers that need to compare snapshots.
pub fn read_config_file(path: &Path) -> Result<String, ConfigError> {
    let io_error = |error: std::io::Error| ConfigError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    };
    let not_regular = || ConfigError::NotRegularFile { path: path.display().to_string() };
    if !fs::metadata(path).map_err(io_error)?.is_file() {
        return Err(not_regular());
    }
    // On Unix a path can be swapped for a FIFO between the metadata check
    // and open. Open non-blocking and validate the opened file itself too.
    #[cfg(unix)]
    let file = fs::File::from(
        rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| io_error(error.into()))?,
    );
    #[cfg(not(unix))]
    let file = fs::File::open(path).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(not_regular());
    }
    let mut input = String::new();
    file.take(MAX_CONFIG_BYTES.saturating_add(1)).read_to_string(&mut input).map_err(io_error)?;
    if u64::try_from(input.len()).unwrap_or(u64::MAX) > MAX_CONFIG_BYTES {
        return Err(ConfigError::TooLarge {
            path: path.display().to_string(),
            limit: MAX_CONFIG_BYTES,
        });
    }
    Ok(input)
}

/// Loads a CSS-first configuration file from disk.
pub fn load_css(path: impl AsRef<Path>) -> Result<ConfigFile, ConfigError> {
    let path = path.as_ref();
    parse_css(&read_config_file(path)?)
}

/// Loads and parses a JSON configuration file from disk.
pub fn load(path: impl AsRef<Path>) -> Result<ConfigFile, ConfigError> {
    let path = path.as_ref();
    let input = read_config_file(path)?;
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
    {
        parse_css(&input)
    } else {
        parse_json(&input)
    }
}

fn theme_variable(variable: &str) -> (String, String) {
    let prefixes = [
        ("font-family-", "font-family"),
        ("font-size-", "font-size"),
        ("font-weight-", "font-weight"),
        ("line-height-", "line-height"),
        ("letter-spacing-", "letter-spacing"),
        ("breakpoint-", "breakpoint"),
        ("duration-", "duration"),
        ("z-index-", "z-index"),
        ("spacing-", "spacing"),
        ("radius-", "radius"),
        ("color-", "color"),
        ("max-width-", "max-width"),
        ("width-", "width"),
        ("height-", "height"),
        ("drop-shadow-", "drop-shadow"),
        ("inset-shadow-", "inset-shadow"),
        ("text-shadow-", "text-shadow"),
        ("text-", "font-size"),
        ("shadow-", "shadow"),
        ("ease-", "ease"),
        ("font-", "font-family"),
        ("leading-", "line-height"),
        ("tracking-", "letter-spacing"),
    ];
    if variable == "drop-shadow" {
        return ("drop-shadow".to_owned(), "DEFAULT".to_owned());
    }
    if variable == "text-shadow" {
        return ("text-shadow".to_owned(), "DEFAULT".to_owned());
    }
    for (prefix, namespace) in prefixes {
        if let Some(key) = variable.strip_prefix(prefix) {
            return (namespace.to_owned(), key.to_owned());
        }
    }
    let separator = variable.find('-').unwrap_or(variable.len());
    let namespace = variable[..separator].to_owned();
    let key = variable
        .get(separator + usize::from(separator < variable.len())..)
        .unwrap_or("DEFAULT")
        .to_owned();
    (namespace, if key.is_empty() { "DEFAULT".to_owned() } else { key })
}

fn strip_css_comments(input: &str) -> Result<String, ConfigError> {
    let mut output = String::with_capacity(input.len());
    let mut comment = false;
    let mut quote = None;
    let mut escaped = false;
    let bytes = input.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if comment {
            if bytes.get(cursor..cursor + 2) == Some(b"*/") {
                comment = false;
                cursor += 2;
            } else {
                cursor += input[cursor..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        let character = input[cursor..].chars().next().unwrap_or('\0');
        if escaped {
            output.push(character);
            escaped = false;
            cursor += character.len_utf8();
        } else if character == '\\' && quote.is_some() {
            output.push(character);
            escaped = true;
            cursor += character.len_utf8();
        } else if let Some(active_quote) = quote {
            output.push(character);
            if character == active_quote {
                quote = None;
            }
            cursor += character.len_utf8();
        } else if bytes.get(cursor..cursor + 2) == Some(b"/*") {
            comment = true;
            cursor += 2;
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
            output.push(character);
            cursor += character.len_utf8();
        } else {
            output.push(character);
            cursor += character.len_utf8();
        }
    }
    if comment {
        return Err(ConfigError::InvalidCss("unterminated comment".to_owned()));
    }
    Ok(output)
}

fn named_named_blocks<'a>(
    input: &'a str,
    directive: &str,
) -> Result<Vec<(String, &'a str)>, ConfigError> {
    let marker = format!("@{directive}");
    let mut result = Vec::new();
    let mut cursor = 0;
    while let Some(start) = top_level_directive(input, &marker, cursor) {
        let after = start + marker.len();
        let mut name_start = after;
        while input.as_bytes().get(name_start).is_some_and(u8::is_ascii_whitespace) {
            name_start += 1;
        }
        let mut open = name_start;
        while input
            .as_bytes()
            .get(open)
            .is_some_and(|byte| *byte != b'{' && !byte.is_ascii_whitespace())
        {
            open += 1;
        }
        let name = input.get(name_start..open).unwrap_or_default().trim();
        while input.as_bytes().get(open).is_some_and(u8::is_ascii_whitespace) {
            open += 1;
        }
        if input.as_bytes().get(open) != Some(&b'{') {
            return Err(ConfigError::InvalidCss(format!("@{directive} `{name}` requires a block")));
        }
        let close = balanced_block(input, open)?;
        result.push((name.to_owned(), &input[open + 1..close]));
        cursor = close + 1;
    }
    Ok(result)
}

fn named_statements(input: &str, directive: &str) -> Result<Vec<(String, String)>, ConfigError> {
    let marker = format!("@{directive}");
    let mut result = Vec::new();
    let mut cursor = 0;
    while let Some(start) = top_level_directive(input, &marker, cursor) {
        let after = start + marker.len();
        let mut name_start = after;
        while input.as_bytes().get(name_start).is_some_and(u8::is_ascii_whitespace) {
            name_start += 1;
        }
        let mut name_end = name_start;
        while input
            .as_bytes()
            .get(name_end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
        {
            name_end += 1;
        }
        let name = input.get(name_start..name_end).unwrap_or_default();
        let semicolon = find_statement_end(input, name_end)
            .ok_or_else(|| ConfigError::InvalidCss(format!("@{directive} `{name}` requires `;")))?;
        let body = input.get(name_end..semicolon).unwrap_or_default().trim().to_owned();
        result.push((name.to_owned(), body));
        cursor = semicolon + 1;
    }
    Ok(result)
}

fn top_level_directive(input: &str, marker: &str, start: usize) -> Option<usize> {
    let mut braces = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (relative, character) in input.get(start..)?.char_indices() {
        let index = start + relative;
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '{' => braces = braces.saturating_add(1),
            '}' => braces = braces.saturating_sub(1),
            '@' if braces == 0
                && input.get(index..).is_some_and(|tail| tail.starts_with(marker))
                && input.as_bytes().get(index + marker.len()).is_none_or(|byte| {
                    !byte.is_ascii_alphanumeric() && *byte != b'-' && *byte != b'_'
                }) =>
            {
                return Some(index)
            }
            _ => {}
        }
    }
    None
}

fn validate_css_surface(input: &str) -> Result<(), ConfigError> {
    let bytes = input.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if cursor == bytes.len() {
            break;
        }
        if bytes[cursor] != b'@' {
            return Err(ConfigError::InvalidCss(
                "only top-level @theme, @utility, and @variant directives are allowed".to_owned(),
            ));
        }
        let name_start = cursor + 1;
        let mut name_end = name_start;
        while bytes
            .get(name_end)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
        {
            name_end += 1;
        }
        let name = input.get(name_start..name_end).unwrap_or_default();
        if !matches!(name, "theme" | "utility" | "variant") {
            return Err(ConfigError::InvalidCss(format!(
                "unsupported configuration directive `@{name}`"
            )));
        }
        if name == "variant" {
            let end = find_statement_end(input, name_end).ok_or_else(|| {
                ConfigError::InvalidCss("@variant requires a top-level `;`".to_owned())
            })?;
            cursor = end + 1;
            continue;
        }
        let mut open = name_end;
        if name == "utility" {
            while bytes.get(open).is_some_and(u8::is_ascii_whitespace) {
                open += 1;
            }
            let utility_name_start = open;
            while bytes
                .get(open)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
            {
                open += 1;
            }
            if utility_name_start == open {
                return Err(ConfigError::InvalidCss(
                    "@utility requires a non-empty utility name".to_owned(),
                ));
            }
        }
        while bytes.get(open).is_some_and(u8::is_ascii_whitespace) {
            open += 1;
        }
        if bytes.get(open) != Some(&b'{') {
            if name == "theme" && bytes.get(open).is_some() {
                return Err(ConfigError::InvalidCss(
                    "unsupported @theme modifier; expected @theme { ... }".to_owned(),
                ));
            }
            return Err(ConfigError::InvalidCss(format!("@{name} requires a block")));
        }
        cursor = balanced_block(input, open)?.saturating_add(1);
    }
    Ok(())
}

fn find_statement_end(input: &str, start: usize) -> Option<usize> {
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (relative, character) in input.get(start..)?.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            '[' => brackets = brackets.saturating_add(1),
            ']' => brackets = brackets.saturating_sub(1),
            ';' if parentheses == 0 && brackets == 0 => return Some(start + relative),
            _ => {}
        }
    }
    None
}

fn balanced_block(input: &str, open: usize) -> Result<usize, ConfigError> {
    let mut depth = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (offset, character) in input[open..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(open + offset);
                }
            }
            _ => {}
        }
    }
    Err(ConfigError::InvalidCss("unterminated configuration block".to_owned()))
}

fn css_declarations(block: &str) -> Result<Vec<(String, String)>, ConfigError> {
    let mut result = Vec::new();
    for declaration in split_css_top_level(block, ';') {
        let declaration = declaration.trim();
        if declaration.is_empty() {
            continue;
        }
        let Some(index) = find_css_top_level(declaration, ':') else {
            return Err(ConfigError::InvalidCss(format!(
                "declaration `{declaration}` is missing `:`"
            )));
        };
        let property = declaration[..index].trim();
        let value = declaration[index + 1..].trim();
        if property.is_empty() || value.is_empty() {
            return Err(ConfigError::InvalidCss(format!(
                "declaration `{declaration}` is incomplete"
            )));
        }
        result.push((property.to_owned(), value.to_owned()));
    }
    Ok(result)
}

fn split_css_top_level(input: &str, delimiter: char) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            '[' => brackets = brackets.saturating_add(1),
            ']' => brackets = brackets.saturating_sub(1),
            character if character == delimiter && parentheses == 0 && brackets == 0 => {
                pieces.push(&input[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    pieces.push(&input[start..]);
    pieces
}

fn find_css_top_level(input: &str, delimiter: char) -> Option<usize> {
    let mut pieces = split_css_top_level(input, delimiter);
    if pieces.len() < 2 {
        return None;
    }
    let first = pieces.remove(0);
    Some(first.len())
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn fnv1a_text(hash: u64, value: &str) -> u64 {
    let hash = fnv1a(hash, &u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes());
    fnv1a(hash, value.as_bytes())
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default, rename = "browserTarget")]
    browser_target: Option<String>,
    #[serde(default)]
    theme: RawTheme,
    #[serde(default)]
    utilities: BTreeMap<String, RawUtilityDefinition>,
    #[serde(default)]
    variants: BTreeMap<String, RawVariantDefinition>,
}

// CSS shorthand/longhand precedence depends on the authored declaration order. Deserialize
// directly from the JSON map stream rather than sorting by property as a BTreeMap would.
fn ordered_declarations<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Declarations;
    impl<'de> serde::de::Visitor<'de> for Declarations {
        type Value = Vec<(String, String)>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object mapping CSS properties to declaration values")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            let mut names = std::collections::BTreeSet::new();
            while let Some((property, value)) = map.next_entry::<String, String>()? {
                if !names.insert(property.clone()) {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate CSS declaration `{property}`"
                    )));
                }
                entries.push((property, value));
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Declarations)
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum RawUtilityDefinition {
    Static {
        property: String,
        value: String,
        order: u16,
    },
    Composite {
        #[serde(deserialize_with = "ordered_declarations")]
        declarations: Vec<(String, String)>,
        order: u16,
    },
    Flex {
        order: u16,
    },
    LineClamp {
        order: u16,
    },
    Filter {
        kind: String,
        #[serde(default)]
        backdrop: bool,
        order: u16,
    },
    DropShadow {
        order: u16,
    },
    Transform {
        operation: String,
        order: u16,
    },
    Ring {
        #[serde(default)]
        offset: bool,
        #[serde(default)]
        inset: bool,
        order: u16,
    },
    Reverse {
        variable: String,
        order: u16,
    },
    Spacing {
        margin: bool,
        edge: String,
        order: u16,
    },
    Gap {
        edge: String,
        order: u16,
    },
    Size {
        dimension: String,
        order: u16,
    },
    Color {
        kind: String,
        order: u16,
    },
    Radius {
        order: u16,
    },
    AlignItems {
        order: u16,
    },
    JustifyContent {
        order: u16,
    },
    GridColumns {
        order: u16,
    },
    BorderWidth {
        edge: String,
        order: u16,
    },
    RadiusEdge {
        edge: String,
        order: u16,
    },
    Space {
        edge: String,
        order: u16,
    },
    Divide {
        edge: String,
        order: u16,
    },
    DivideStyleColor {
        order: u16,
    },
    SizeBoth {
        order: u16,
    },
    GridSpan {
        row: bool,
        order: u16,
    },
    GridLine {
        row: bool,
        start: bool,
        order: u16,
    },
    Mask {
        kind: RawMaskKind,
        order: u16,
    },
    ObjectPosition {
        order: u16,
    },
    Functional {
        property: String,
        namespace: String,
        required: bool,
        negative: bool,
        order: u16,
    },
    Match {
        #[serde(deserialize_with = "ordered_declarations")]
        declarations: Vec<(String, String)>,
        namespace: String,
        required: bool,
        negative: bool,
        order: u16,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum RawMaskKind {
    LinearPosition {},
    RadialSize {},
    RadialPosition {},
    ConicPosition {},
    GradientStop { gradient: RawMaskGradient, stop: RawMaskStop },
    EdgeStop { edge: RawMaskEdge, stop: RawMaskStop },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RawMaskGradient {
    Linear,
    Radial,
    Conic,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RawMaskStop {
    From,
    To,
}

impl From<RawMaskStop> for MaskStop {
    fn from(stop: RawMaskStop) -> Self {
        match stop {
            RawMaskStop::From => Self::From,
            RawMaskStop::To => Self::To,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum RawMaskEdge {
    X,
    Y,
    Top,
    Right,
    Bottom,
    Left,
}

impl From<RawMaskKind> for MaskKind {
    fn from(kind: RawMaskKind) -> Self {
        match kind {
            RawMaskKind::LinearPosition {} => Self::LinearPosition,
            RawMaskKind::RadialSize {} => Self::RadialSize,
            RawMaskKind::RadialPosition {} => Self::RadialPosition,
            RawMaskKind::ConicPosition {} => Self::ConicPosition,
            RawMaskKind::GradientStop { gradient, stop } => Self::GradientStop {
                gradient: match gradient {
                    RawMaskGradient::Linear => MaskGradient::Linear,
                    RawMaskGradient::Radial => MaskGradient::Radial,
                    RawMaskGradient::Conic => MaskGradient::Conic,
                },
                stop: stop.into(),
            },
            RawMaskKind::EdgeStop { edge, stop } => Self::EdgeStop {
                edges: match edge {
                    RawMaskEdge::X => &["right", "left"],
                    RawMaskEdge::Y => &["top", "bottom"],
                    RawMaskEdge::Top => &["top"],
                    RawMaskEdge::Right => &["right"],
                    RawMaskEdge::Bottom => &["bottom"],
                    RawMaskEdge::Left => &["left"],
                },
                stop: stop.into(),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum RawVariantDefinition {
    Pseudo { suffix: String, order: u16 },
    Media { name: String, prelude: String, order: u16 },
    Ancestor { prefix: String, order: u16 },
    Selector { pattern: String, order: u16 },
    AtRule { name: String, prelude: String, order: u16 },
}

fn utility_definition(
    name: &str,
    definition: RawUtilityDefinition,
) -> Result<UtilityDefinition, ConfigError> {
    let invalid = |message: &str| ConfigError::InvalidPlugin {
        name: name.to_owned(),
        message: message.to_owned(),
    };
    match definition {
        RawUtilityDefinition::Static { property, value, order } => {
            Ok(UtilityDefinition::static_declaration(property, value, order))
        }
        RawUtilityDefinition::Composite { declarations, order } => {
            Ok(UtilityDefinition::composite(declarations, order))
        }
        RawUtilityDefinition::Flex { order } => Ok(UtilityDefinition::flex(order)),
        RawUtilityDefinition::LineClamp { order } => Ok(UtilityDefinition::line_clamp(order)),
        RawUtilityDefinition::Filter { kind, backdrop, order } => Ok(UtilityDefinition::filter(
            parse_filter_kind(&kind).ok_or_else(|| invalid("unknown filter kind"))?,
            backdrop,
            order,
        )),
        RawUtilityDefinition::DropShadow { order } => Ok(UtilityDefinition::drop_shadow(order)),
        RawUtilityDefinition::Transform { operation, order } => Ok(UtilityDefinition::transform(
            parse_transform_operation(&operation)
                .ok_or_else(|| invalid("unknown transform operation"))?,
            order,
        )),
        RawUtilityDefinition::Ring { offset, inset, order } => match (offset, inset) {
            (true, true) => Err(invalid("ring cannot be both inset and offset")),
            (_, true) => Ok(UtilityDefinition::inset_ring(order)),
            (_, false) => Ok(UtilityDefinition::ring(offset, order)),
        },
        RawUtilityDefinition::Reverse { variable, order } => {
            if !variable.strip_prefix("--").is_some_and(|name| !name.is_empty()) {
                return Err(invalid("reverse variable must be a CSS custom property"));
            }
            Ok(UtilityDefinition::reverse(variable, order))
        }
        RawUtilityDefinition::Spacing { margin, edge, order } => Ok(UtilityDefinition::Spacing {
            margin,
            edge: parse_edge(&edge).ok_or_else(|| invalid("unknown spacing edge"))?,
            order,
        }),
        RawUtilityDefinition::Gap { edge, order } => Ok(UtilityDefinition::Gap {
            edge: parse_edge(&edge)
                .filter(|edge| !matches!(edge, SpacingEdge::Start | SpacingEdge::End))
                .ok_or_else(|| invalid("unknown gap edge"))?,
            order,
        }),
        RawUtilityDefinition::Size { dimension, order } => Ok(UtilityDefinition::Size {
            dimension: parse_dimension(&dimension).ok_or_else(|| invalid("unknown dimension"))?,
            order,
        }),
        RawUtilityDefinition::Color { kind, order } => Ok(UtilityDefinition::Color {
            kind: parse_color_kind(&kind).ok_or_else(|| invalid("unknown color kind"))?,
            order,
        }),
        RawUtilityDefinition::Radius { order } => Ok(UtilityDefinition::Radius { order }),
        RawUtilityDefinition::AlignItems { order } => Ok(UtilityDefinition::AlignItems { order }),
        RawUtilityDefinition::JustifyContent { order } => {
            Ok(UtilityDefinition::JustifyContent { order })
        }
        RawUtilityDefinition::GridColumns { order } => Ok(UtilityDefinition::GridColumns { order }),
        RawUtilityDefinition::BorderWidth { edge, order } => Ok(UtilityDefinition::BorderWidth {
            edge: parse_edge(&edge).ok_or_else(|| invalid("unknown border-width edge"))?,
            order,
        }),
        RawUtilityDefinition::RadiusEdge { edge, order } => Ok(UtilityDefinition::RadiusEdge {
            edge: parse_edge(&edge).ok_or_else(|| invalid("unknown radius edge"))?,
            order,
        }),
        RawUtilityDefinition::Space { edge, order } => Ok(UtilityDefinition::Space {
            edge: parse_sibling_axis(&edge).ok_or_else(|| invalid("space edge must be x or y"))?,
            order,
        }),
        RawUtilityDefinition::Divide { edge, order } => Ok(UtilityDefinition::Divide {
            edge: parse_sibling_axis(&edge).ok_or_else(|| invalid("divide edge must be x or y"))?,
            order,
        }),
        RawUtilityDefinition::DivideStyleColor { order } => {
            Ok(UtilityDefinition::DivideStyleColor { order })
        }
        RawUtilityDefinition::SizeBoth { order } => Ok(UtilityDefinition::SizeBoth { order }),
        RawUtilityDefinition::GridSpan { row, order } => {
            Ok(UtilityDefinition::GridSpan { row, order })
        }
        RawUtilityDefinition::GridLine { row, start, order } => {
            Ok(UtilityDefinition::GridLine { row, start, order })
        }
        RawUtilityDefinition::Mask { kind, order } => {
            Ok(UtilityDefinition::mask(kind.into(), order))
        }
        RawUtilityDefinition::ObjectPosition { order } => {
            Ok(UtilityDefinition::object_position(order))
        }
        RawUtilityDefinition::Functional { property, namespace, required, negative, order } => {
            let namespace =
                parse_namespace(&namespace).ok_or_else(|| invalid("unknown value namespace"))?;
            Ok(UtilityDefinition::functional(property, namespace, required, negative, order))
        }
        RawUtilityDefinition::Match { declarations, namespace, required, negative, order } => {
            let namespace =
                parse_namespace(&namespace).ok_or_else(|| invalid("unknown value namespace"))?;
            Ok(UtilityDefinition::match_utility(declarations, namespace, required, negative, order))
        }
    }
}

fn variant_definition(definition: RawVariantDefinition) -> VariantDefinition {
    match definition {
        RawVariantDefinition::Pseudo { suffix, order } => VariantDefinition::pseudo(suffix, order),
        RawVariantDefinition::Media { name, prelude, order } => {
            VariantDefinition::media(name, prelude, order)
        }
        RawVariantDefinition::Ancestor { prefix, order } => {
            VariantDefinition::ancestor(prefix, order)
        }
        RawVariantDefinition::Selector { pattern, order } => {
            VariantDefinition::selector(pattern, order)
        }
        RawVariantDefinition::AtRule { name, prelude, order } => {
            VariantDefinition::at_rule(name, prelude, order)
        }
    }
}

fn parse_edge(value: &str) -> Option<SpacingEdge> {
    Some(match value {
        "all" => SpacingEdge::All,
        "x" => SpacingEdge::X,
        "y" => SpacingEdge::Y,
        "top" => SpacingEdge::Top,
        "right" => SpacingEdge::Right,
        "bottom" => SpacingEdge::Bottom,
        "left" => SpacingEdge::Left,
        "start" | "inline-start" | "s" => SpacingEdge::Start,
        "end" | "inline-end" | "e" => SpacingEdge::End,
        _ => return None,
    })
}

fn parse_sibling_axis(value: &str) -> Option<SpacingEdge> {
    parse_edge(value).filter(|edge| matches!(edge, SpacingEdge::X | SpacingEdge::Y))
}

fn parse_filter_kind(value: &str) -> Option<FilterKind> {
    Some(match value {
        "blur" => FilterKind::Blur,
        "brightness" => FilterKind::Brightness,
        "contrast" => FilterKind::Contrast,
        "grayscale" => FilterKind::Grayscale,
        "hue-rotate" => FilterKind::HueRotate,
        "invert" => FilterKind::Invert,
        "opacity" => FilterKind::Opacity,
        "saturate" => FilterKind::Saturate,
        "sepia" => FilterKind::Sepia,
        _ => return None,
    })
}

fn parse_transform_operation(value: &str) -> Option<TransformOperation> {
    Some(match value {
        "translate" => TransformOperation::Translate,
        "translate-x" => TransformOperation::TranslateX,
        "translate-y" => TransformOperation::TranslateY,
        "translate-z" => TransformOperation::TranslateZ,
        "rotate" => TransformOperation::Rotate,
        "rotate-x" => TransformOperation::RotateX,
        "rotate-y" => TransformOperation::RotateY,
        "rotate-z" => TransformOperation::RotateZ,
        "scale" => TransformOperation::Scale,
        "scale-x" => TransformOperation::ScaleX,
        "scale-y" => TransformOperation::ScaleY,
        "scale-z" => TransformOperation::ScaleZ,
        "skew" => TransformOperation::Skew,
        "skew-x" => TransformOperation::SkewX,
        "skew-y" => TransformOperation::SkewY,
        _ => return None,
    })
}

fn parse_dimension(value: &str) -> Option<Dimension> {
    Some(match value {
        "width" => Dimension::Width,
        "height" => Dimension::Height,
        "minWidth" => Dimension::MinWidth,
        "maxWidth" => Dimension::MaxWidth,
        "minHeight" => Dimension::MinHeight,
        "maxHeight" => Dimension::MaxHeight,
        _ => return None,
    })
}

fn parse_color_kind(value: &str) -> Option<ColorKind> {
    Some(match value {
        "background" => ColorKind::Background,
        "text" => ColorKind::Text,
        "border" => ColorKind::Border,
        _ => return None,
    })
}

fn parse_namespace(value: &str) -> Option<ValueNamespace> {
    Some(match value {
        "raw" => ValueNamespace::Raw,
        "spacing" => ValueNamespace::Spacing,
        "color" => ValueNamespace::Color,
        "width" => ValueNamespace::Width,
        "height" => ValueNamespace::Height,
        "radius" => ValueNamespace::Radius,
        "font-family" => ValueNamespace::FontFamily,
        "font-size" => ValueNamespace::FontSize,
        "line-height" => ValueNamespace::LineHeight,
        "letter-spacing" => ValueNamespace::LetterSpacing,
        "shadow" => ValueNamespace::Shadow,
        "inset-shadow" => ValueNamespace::InsetShadow,
        "text-shadow" => ValueNamespace::TextShadow,
        "duration" => ValueNamespace::Duration,
        "ease" => ValueNamespace::Ease,
        "z-index" => ValueNamespace::ZIndex,
        "number" => ValueNamespace::Number,
        "length" => ValueNamespace::Length,
        "pixel-length" => ValueNamespace::PixelLength,
        "percentage" => ValueNamespace::Percentage,
        "integer" => ValueNamespace::Integer,
        "keyword" => ValueNamespace::Keyword,
        _ => return None,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTheme {
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    spacing: BTreeMap<String, String>,
    #[serde(default)]
    breakpoints: BTreeMap<String, String>,
    #[serde(default)]
    radii: BTreeMap<String, String>,
    #[serde(default)]
    widths: BTreeMap<String, String>,
    #[serde(default)]
    heights: BTreeMap<String, String>,
    #[serde(default, rename = "fontFamilies")]
    font_families: BTreeMap<String, String>,
    #[serde(default, rename = "fontSizes")]
    font_sizes: BTreeMap<String, String>,
    #[serde(default, rename = "lineHeights")]
    line_heights: BTreeMap<String, String>,
    #[serde(default, rename = "letterSpacings")]
    letter_spacings: BTreeMap<String, String>,
    #[serde(default)]
    shadows: BTreeMap<String, String>,
    #[serde(default)]
    durations: BTreeMap<String, String>,
    #[serde(default)]
    easings: BTreeMap<String, String>,
    #[serde(default, rename = "zIndices")]
    z_indices: BTreeMap<String, String>,
    #[serde(default)]
    custom: BTreeMap<String, BTreeMap<String, String>>,
}

impl RawTheme {
    fn entry_count(&self) -> usize {
        [
            &self.colors,
            &self.spacing,
            &self.breakpoints,
            &self.radii,
            &self.widths,
            &self.heights,
            &self.font_families,
            &self.font_sizes,
            &self.line_heights,
            &self.letter_spacings,
            &self.shadows,
            &self.durations,
            &self.easings,
            &self.z_indices,
        ]
        .into_iter()
        .chain(self.custom.values())
        .map(BTreeMap::len)
        .sum()
    }
}

#[cfg(test)]
mod tests {
    use windrust_css_ir::{BrowserTarget, CssSerializationMode};

    use super::{parse_json, CompatibilityPreset, ConfigError};

    #[test]
    fn json_utility_kinds_match_their_rust_definitions() {
        use windrust_utilities::{
            FilterKind, MaskGradient, MaskKind, MaskStop, SpacingEdge, TransformOperation,
            UtilityDefinition,
        };
        let examples = [
            (r#""type":"flex""#, UtilityDefinition::flex(4)),
            (r#""type":"lineClamp""#, UtilityDefinition::line_clamp(4)),
            (
                r#""type":"filter","kind":"hue-rotate","backdrop":true"#,
                UtilityDefinition::filter(FilterKind::HueRotate, true, 4),
            ),
            (
                r#""type":"filter","kind":"blur""#,
                UtilityDefinition::filter(FilterKind::Blur, false, 4),
            ),
            (r#""type":"dropShadow""#, UtilityDefinition::drop_shadow(4)),
            (
                r#""type":"transform","operation":"scale-z""#,
                UtilityDefinition::transform(TransformOperation::ScaleZ, 4),
            ),
            (r#""type":"ring""#, UtilityDefinition::ring(false, 4)),
            (r#""type":"ring","offset":true"#, UtilityDefinition::ring(true, 4)),
            (r#""type":"ring","inset":true"#, UtilityDefinition::inset_ring(4)),
            (
                r#""type":"reverse","variable":"--custom-reverse""#,
                UtilityDefinition::reverse("--custom-reverse", 4),
            ),
            (
                r#""type":"borderWidth","edge":"start""#,
                UtilityDefinition::BorderWidth { edge: SpacingEdge::Start, order: 4 },
            ),
            (
                r#""type":"radiusEdge","edge":"right""#,
                UtilityDefinition::RadiusEdge { edge: SpacingEdge::Right, order: 4 },
            ),
            (
                r#""type":"space","edge":"x""#,
                UtilityDefinition::Space { edge: SpacingEdge::X, order: 4 },
            ),
            (
                r#""type":"divide","edge":"y""#,
                UtilityDefinition::Divide { edge: SpacingEdge::Y, order: 4 },
            ),
            (r#""type":"divideStyleColor""#, UtilityDefinition::DivideStyleColor { order: 4 }),
            (r#""type":"sizeBoth""#, UtilityDefinition::SizeBoth { order: 4 }),
            (
                r#""type":"gridSpan","row":true"#,
                UtilityDefinition::GridSpan { row: true, order: 4 },
            ),
            (
                r#""type":"gridLine","row":false,"start":true"#,
                UtilityDefinition::GridLine { row: false, start: true, order: 4 },
            ),
            (
                r#""type":"mask","kind":{"type":"linearPosition"}"#,
                UtilityDefinition::mask(MaskKind::LinearPosition, 4),
            ),
            (
                r#""type":"mask","kind":{"type":"radialSize"}"#,
                UtilityDefinition::mask(MaskKind::RadialSize, 4),
            ),
            (
                r#""type":"mask","kind":{"type":"radialPosition"}"#,
                UtilityDefinition::mask(MaskKind::RadialPosition, 4),
            ),
            (
                r#""type":"mask","kind":{"type":"conicPosition"}"#,
                UtilityDefinition::mask(MaskKind::ConicPosition, 4),
            ),
            (
                r#""type":"mask","kind":{"type":"gradientStop","gradient":"radial","stop":"to"}"#,
                UtilityDefinition::mask(
                    MaskKind::GradientStop { gradient: MaskGradient::Radial, stop: MaskStop::To },
                    4,
                ),
            ),
            (
                r#""type":"mask","kind":{"type":"edgeStop","edge":"x","stop":"from"}"#,
                UtilityDefinition::mask(
                    MaskKind::EdgeStop { edges: &["right", "left"], stop: MaskStop::From },
                    4,
                ),
            ),
            (r#""type":"objectPosition""#, UtilityDefinition::object_position(4)),
        ];
        for (shape, expected) in examples {
            let config =
                parse_json(&format!(r#"{{"utilities":{{"example":{{{shape},"order":4}}}}}}"#))
                    .unwrap_or_else(|error| panic!("{shape}: {error}"));
            let definition = config.utilities().get("example").unwrap();
            assert_eq!(definition, &expected, "{shape}");
            assert_eq!(definition.fingerprint(), expected.fingerprint(), "{shape}");
        }
    }

    #[test]
    fn json_utility_kinds_reject_unsupported_parameters() {
        for shape in [
            r#""type":"filter","kind":"unknown""#,
            r#""type":"transform","operation":"unknown""#,
            r#""type":"ring","offset":true,"inset":true"#,
            r#""type":"reverse","variable":"display""#,
            r#""type":"space","edge":"start""#,
            r#""type":"divide","edge":"all""#,
            r#""type":"mask","kind":{"type":"edgeStop","edge":"all","stop":"to"}"#,
            r#""type":"mask","kind":{"type":"linearPosition","unexpected":true}"#,
            r#""type":"flex","unexpected":true"#,
        ] {
            assert!(
                parse_json(&format!(r#"{{"utilities":{{"bad":{{{shape},"order":4}}}}}}"#)).is_err(),
                "{shape}"
            );
        }
    }

    #[test]
    fn json_declarations_preserve_authored_shorthand_and_longhand_order() {
        use windrust_utilities::UtilityDefinition;
        let config = parse_json(r#"{"utilities":{
            "space-left":{"type":"composite","declarations":{"margin-left":"1rem","margin":"0"},"order":4},
            "space-match":{"type":"match","declarations":{"margin-left":"{{value}}","margin":"0"},
                "namespace":"length","required":true,"negative":false,"order":5}
        }}"#).unwrap();
        for name in ["space-left", "space-match"] {
            let utility = config.utilities().get(name).unwrap();
            let declarations = match utility {
                UtilityDefinition::Composite { declarations, .. }
                | UtilityDefinition::Match { declarations, .. } => declarations,
                _ => unreachable!("unexpected utility definition"),
            };
            assert_eq!(declarations[0].0, "margin-left");
            assert_eq!(declarations[1].0, "margin");
        }
        assert!(parse_json(
            r#"{"utilities":{"dup":{"type":"composite","declarations":{
            "margin":"1px","margin":"2px"
        },"order":4}}}"#
        )
        .is_err());
    }

    #[test]
    fn json_plugins_support_logical_spacing_edges() {
        let config = parse_json(
            r#"{"utilities":{
            "sidebar-pad":{"type":"spacing","margin":false,"edge":"start","order":4},
            "toolbar-margin":{"type":"spacing","margin":true,"edge":"inline-end","order":5}
        }}"#,
        )
        .unwrap();
        assert_eq!(
            config.utilities().descriptor("sidebar-pad").unwrap().emitted_properties[0].as_str(),
            "padding-inline-start"
        );
        assert_eq!(
            config.utilities().descriptor("toolbar-margin").unwrap().emitted_properties[0].as_str(),
            "margin-inline-end"
        );
        assert!(
            parse_json(r#"{"utilities":{"bad":{"type":"gap","edge":"start","order":4}}}"#).is_err()
        );
    }

    #[test]
    fn json_and_native_variant_boundaries_agree() {
        for variant in [
            r#""type":"pseudo","suffix":":""#,
            r#""type":"ancestor","prefix":" ""#,
            r#""type":"selector","pattern":" ""#,
            r#""type":"media","name":"media","prelude":" ""#,
            r#""type":"atRule","name":"supports","prelude":"""#,
        ] {
            assert!(
                parse_json(&format!(r#"{{"variants":{{"bad":{{{variant},"order":4}}}}}}"#))
                    .is_err(),
                "{variant}"
            );
        }
        assert!(parse_json(r#"{"variants":{"startup":{"type":"atRule","name":"starting-style","prelude":"","order":4}}}"#).is_ok());
    }

    #[test]
    fn css_variant_wrappers_allow_only_starting_style_without_a_prelude() {
        let config = super::parse_css("@variant startup (@starting-style);").unwrap();
        assert_eq!(
            config.variants().get("startup"),
            Some(&windrust_variants::VariantDefinition::at_rule("starting-style", "", 400))
        );
        assert!(super::parse_css("@variant invalid (@supports);").is_err());
        assert!(super::parse_css("@variant invalid (@starting-style example);").is_err());
        assert!(super::parse_css("@variant valid (@supports (display: grid));").is_ok());
    }

    #[test]
    fn config_fingerprint_hashes_order_aliases_deterministically() {
        let base = super::ConfigFile::default();
        let mut first = base.clone();
        first.utilities.register_order_alias("p-4", "m-4");
        first.utilities.register_order_alias("p-2", "m-2");
        let mut reordered = base.clone();
        reordered.utilities.register_order_alias("p-2", "m-2");
        reordered.utilities.register_order_alias("p-4", "m-4");
        assert_ne!(base.fingerprint(), first.fingerprint());
        assert_eq!(first.fingerprint(), reordered.fingerprint());
        reordered.utilities.register_order_alias("p-4", "m-5");
        assert_ne!(first.fingerprint(), reordered.fingerprint());
    }

    #[test]
    fn string_parsers_enforce_file_size_limit() {
        let input = " ".repeat(super::MAX_CONFIG_BYTES as usize + 1);
        for parse in [parse_json, super::parse_css] {
            assert!(matches!(parse(&input), Err(ConfigError::InputTooLarge { .. })));
        }
    }

    #[test]
    fn css_configuration_limits_authored_entries() {
        let input = format!(
            "@theme {{ {} }}",
            "--spacing-item: 1px;".repeat(super::MAX_CONFIG_ENTRIES + 1)
        );
        assert!(matches!(super::parse_css(&input), Err(ConfigError::TooManyEntries { .. })));
    }

    #[test]
    fn custom_aliases_write_the_same_typed_theme_tokens_as_primary_fields() {
        let config = parse_json(
            r#"{"theme":{"colors":{"brand":"blue"},"custom":{"colors":{"brand":"red"},"font":{"brand":"Inter"}}}}"#,
        )
        .expect("theme aliases are valid");
        assert_eq!(config.theme().color("brand"), Some("red"));
        assert_eq!(config.theme().token("colors", "brand"), Some("red"));
        assert_eq!(config.theme().font_family("brand"), Some("Inter"));
        assert_eq!(config.theme().tokens().iter().filter(|token| token.key == "brand").count(), 2);

        let mut combined = parse_json("{}").expect("base configuration is valid");
        combined.extend_with_plugin(&config);
        assert_eq!(combined.theme().color("brand"), config.theme().color("brand"));
        assert_eq!(combined.theme().font_family("brand"), config.theme().font_family("brand"));
    }

    #[test]
    fn css_theme_routes_font_weight_and_text_size_to_their_namespaces() {
        let config = super::parse_css(
            "@theme { --font-weight-bold: 650; --text-lg: 2rem; --text-shadow-lg: 0 1px 2px red; }",
        )
        .expect("theme configuration is valid");
        assert_eq!(config.theme().token("font-weight", "bold"), Some("650"));
        assert_eq!(config.theme().font_family("weight-bold"), None);
        assert_eq!(config.theme().font_size("lg"), Some("2rem"));
        assert_eq!(config.theme().token("text-shadow", "lg"), Some("0 1px 2px red"));
    }

    #[test]
    fn functional_and_match_utilities_accept_shadow_and_pixel_length_namespaces() {
        use windrust_utilities::ValueNamespace;

        let config = parse_json(r#"
            {"utilities":{
                "frame": {"type":"functional","property":"box-shadow","namespace":"inset-shadow","required":true,"negative":false,"order":100},
                "glow": {"type":"match","declarations":{"text-shadow":"{{value}}"},"namespace":"text-shadow","required":true,"negative":false,"order":101},
                "rim": {"type":"functional","property":"outline-width","namespace":"pixel-length","required":true,"negative":false,"order":102}
            }}
        "#).expect("built-in value namespaces are available to JSON plugins");
        for (name, namespace) in [
            ("frame", ValueNamespace::InsetShadow),
            ("glow", ValueNamespace::TextShadow),
            ("rim", ValueNamespace::PixelLength),
        ] {
            let descriptor = config.utilities().descriptor(name).expect("utility is registered");
            assert_eq!(descriptor.value_schema.namespace, namespace);
        }
    }

    #[test]
    fn extending_a_plugin_includes_its_merged_theme_overlays_without_its_preset() {
        let mut plugin = parse_json(
            r#"{
            "preset":"tailwind-v4-subset","theme":{"colors":{"brand":"blue","accent":"purple"}}
        }"#,
        )
        .expect("plugin configuration is valid");
        let extension = parse_json(r#"{"theme":{"colors":{"brand":"red"}}}"#)
            .expect("extension configuration is valid");
        let mut project = parse_json("{}").expect("project configuration is valid");
        let original_red =
            project.theme().color("red-500").expect("native token is present").to_owned();
        plugin.extend_with_plugin(&extension);
        project.extend_with_plugin(&plugin);
        assert_eq!(project.theme().color("brand"), Some("red"));
        assert_eq!(project.theme().color("accent"), Some("purple"));
        assert_eq!(project.theme().color("red-500"), Some(original_red.as_str()));
    }

    #[test]
    fn explicitly_restated_theme_defaults_change_fingerprint_and_overlay_behavior() {
        let omitted = parse_json("{}").expect("default configuration is valid");
        let restated = parse_json(r##"{"theme":{"colors":{"red-500":"#ef4444"}}}"##)
            .expect("restated default token is valid");

        assert_eq!(omitted.theme(), restated.theme());
        assert_ne!(omitted.fingerprint(), restated.fingerprint());

        let mut project_without_overlay =
            parse_json(r#"{"theme":{"colors":{"red-500":"hotpink"}}}"#)
                .expect("project configuration is valid");
        project_without_overlay.extend_with_plugin(&omitted);
        assert_eq!(project_without_overlay.theme().color("red-500"), Some("hotpink"));

        let mut project_with_overlay = parse_json(r#"{"theme":{"colors":{"red-500":"hotpink"}}}"#)
            .expect("project configuration is valid");
        project_with_overlay.extend_with_plugin(&restated);
        assert_eq!(project_with_overlay.theme().color("red-500"), Some("#ef4444"));
    }

    #[test]
    fn css_configuration_rejects_every_theme_modifier() {
        for modifier in ["banana", "inline", "reference", "inline reference"] {
            let input = format!("@theme {modifier} {{ --color-brand: red; }}");
            assert!(matches!(
                super::parse_css(&input),
                Err(ConfigError::InvalidCss(message)) if message.contains("unsupported @theme modifier")
            ));
        }
    }

    #[test]
    fn blank_theme_tokens_are_rejected_before_compilation() {
        for (input, expected) in [
            (r#"{"theme":{"colors":{"":"red"}}}"#, "blank key"),
            (r#"{"theme":{"colors":{"brand":"  "}}}"#, "blank value"),
            (r#"{"theme":{"custom":{" ":{"brand":"red"}}}}"#, "blank namespace"),
        ] {
            assert!(matches!(
                parse_json(input),
                Err(ConfigError::InvalidTheme(error)) if error.to_string().contains(expected)
            ));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn loading_a_fifo_returns_a_file_type_error_without_waiting_for_a_writer() {
        use rustix::fs::{mknodat, FileType, Mode, CWD};
        use std::{sync::mpsc, thread, time::Duration};

        let path =
            std::env::temp_dir().join(format!("windrust-config-{}.fifo", std::process::id()));
        mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0)
            .expect("test FIFO is created");
        let (send, receive) = mpsc::channel();
        let worker_path = path.clone();
        let reader = thread::spawn(move || {
            let _ = send.send(super::load(worker_path));
        });
        let result = receive.recv_timeout(Duration::from_secs(5));
        std::fs::remove_file(path).expect("test FIFO is removed");
        assert!(matches!(result, Ok(Err(ConfigError::NotRegularFile { .. }))));
        reader.join().expect("reader exits after returning the error");
    }

    #[test]
    fn parses_typed_theme_overrides_and_mode() {
        let config = parse_json(
            r##"{
                "mode": "pretty",
                "theme": {
                    "colors": { "brand-500": "#123456" },
                    "spacing": { "4": "1.25rem" }
                }
            }"##,
        )
        .expect("configuration is valid");

        assert_eq!(config.serialization_mode(), CssSerializationMode::Pretty);
        assert_eq!(config.theme().color("brand-500"), Some("#123456"));
        assert_eq!(config.theme().spacing("4"), Some("1.25rem"));
        assert_eq!(config.theme().spacing("8"), Some("2rem"));
    }

    #[test]
    fn parses_versioned_preset_and_plugin_registries() {
        let config = parse_json(
            r##"{
                "preset": "tailwind-v4-subset",
                "utilities": {
                    "content-center": {
                        "type": "static",
                        "property": "place-content",
                        "value": "center",
                        "order": 63
                    }
                },
                "variants": {
                    "motion-safe": {
                        "type": "media",
                        "name": "media",
                        "prelude": "(prefers-reduced-motion: no-preference)",
                        "order": 170
                    }
                }
            }"##,
        )
        .expect("preset and plugin definitions are valid");

        assert_eq!(config.preset(), CompatibilityPreset::TailwindV4Subset);
        assert!(config.utilities().contains("content-center"));
        assert!(config.variants().get("motion-safe").is_some());
    }

    #[test]
    fn plugin_extension_overlays_only_authored_plugin_theme_tokens() {
        let mut base = parse_json(
            r##"{
                "preset": "tailwind-v4-subset",
                "theme": { "colors": { "brand": "blue" } }
            }"##,
        )
        .expect("base config is valid");
        let plugin = parse_json(
            r##"{
                "theme": { "colors": { "plugin": "rebeccapurple" } },
                "utilities": {
                    "plugin-card": {
                        "type": "static",
                        "property": "display",
                        "value": "grid",
                        "order": 10
                    }
                }
            }"##,
        )
        .expect("plugin config is valid");

        base.extend_with_plugin(&plugin);

        assert_eq!(base.theme().color("plugin"), Some("rebeccapurple"));
        assert_eq!(base.theme().color("brand"), Some("blue"));
        assert_eq!(base.theme().color("red-500"), Some("oklch(63.7% 0.237 25.331)"));
        assert!(base.utilities().contains("plugin-card"));
    }

    #[test]
    fn parses_match_utility_templates() {
        let config = parse_json(
            r##"{
                "utilities": {
                    "scroll-m": {
                        "type": "match",
                        "declarations": {
                            "scroll-margin-top": "{{value}}",
                            "scroll-margin-bottom": "{{value}}"
                        },
                        "namespace": "length",
                        "required": true,
                        "negative": false,
                        "order": 240
                    }
                }
            }"##,
        )
        .expect("match utility is valid");

        assert!(config.utilities().contains("scroll-m"));
        assert!(parse_json(
            r##"{
                "utilities": {
                    "broken": {
                        "type": "match",
                        "declarations": { "margin": "1px" },
                        "namespace": "length",
                        "required": true,
                        "negative": false,
                        "order": 240
                    }
                }
            }"##,
        )
        .is_err());
    }

    #[test]
    fn legacy_native_preset_name_resolves_to_windrust() {
        let canonical = parse_json(r#"{"preset":"windrust"}"#).expect("WindRust preset is valid");
        let legacy = parse_json(r#"{"preset":"utilitycss"}"#).expect("legacy preset is valid");

        assert_eq!(canonical.preset().name(), "windrust");
        assert_eq!(canonical.preset(), legacy.preset());
    }

    #[test]
    fn compatibility_presets_supply_distinct_theme_tokens_and_accept_overrides() {
        let v4 = parse_json(r#"{"preset":"tailwind-v4-subset"}"#).expect("v4 preset is valid");
        assert_eq!(v4.theme().color("red-500"), Some("oklch(63.7% 0.237 25.331)"));
        assert_eq!(v4.theme().breakpoint("sm"), Some("40rem"));
        assert_eq!(v4.theme().spacing("5"), None);
        assert_eq!(v4.theme().spacing("px"), Some("1px"));
        assert_eq!(v4.theme().color("brand-600"), None);
        assert_eq!(v4.theme().token("text-shadow", "DEFAULT"), None);
        assert_eq!(
            v4.theme().token("inset-shadow", "sm"),
            Some("inset 0 2px 4px rgb(0 0 0 / 0.05)")
        );
        assert_eq!(v4.theme().token("inset-shadow", "DEFAULT"), None);
        assert_eq!(v4.theme().token("max-width", "3xs"), Some("16rem"));
        assert_eq!(v4.theme().token("max-width", "prose"), Some("65ch"));
        assert_eq!(v4.theme().radius("full"), Some("calc(infinity * 1px)"));
        assert_eq!(v4.theme().line_height("5"), None);

        let v3 = parse_json(r#"{"preset":"tailwind-v3-subset"}"#).expect("v3 preset is valid");
        assert_eq!(v3.theme().color("red-500"), Some("#ef4444"));
        assert_eq!(v3.theme().breakpoint("sm"), Some("640px"));
        assert_eq!(v3.theme().radius("sm"), Some("0.125rem"));
        assert_eq!(v3.theme().token("text-shadow", "sm"), None);
        assert_eq!(v3.theme().token("inset-shadow", "sm"), None);
        assert_eq!(v3.theme().token("max-width", "3xs"), None);
        assert_eq!(v3.theme().token("max-width", "prose"), Some("65ch"));
        assert_eq!(v3.theme().color("light-blue-500"), None);
        assert_eq!(v3.theme().line_height("5"), Some("1.25rem"));
        assert_eq!(v3.theme().spacing("5"), Some("1.25rem"));

        let override_config = parse_json(
            r##"{
                "preset": "tailwind-v4-subset",
                "theme": {
                    "colors": { "red-500": "#ff0000" },
                    "breakpoints": { "sm": "35rem" }
                }
            }"##,
        )
        .expect("override configuration is valid");
        assert_eq!(override_config.theme().color("red-500"), Some("#ff0000"));
        assert_eq!(override_config.theme().breakpoint("sm"), Some("35rem"));
        assert_eq!(override_config.theme().color("blue-500"), Some("oklch(62.3% 0.214 259.815)"));
    }

    #[test]
    fn rejects_unknown_presets_and_invalid_plugin_shapes() {
        assert!(matches!(
            parse_json(r#"{"preset":"tailwind"}"#),
            Err(ConfigError::InvalidPreset(preset)) if preset == "tailwind"
        ));
        assert!(matches!(
            parse_json(
                r#"{"variants":{"bad":{"type":"pseudo","suffix":"hover","order":1}}}"#
            ),
            Err(ConfigError::InvalidPlugin { name, .. }) if name == "bad"
        ));
    }

    #[test]
    fn rejects_unknown_output_modes() {
        let error = parse_json(r#"{"mode":"compact"}"#).expect_err("mode is unsupported");

        assert!(matches!(error, ConfigError::InvalidMode(mode) if mode == "compact"));
    }

    #[test]
    fn parses_and_fingerprints_browser_target_policy() {
        let modern = parse_json(r#"{"browserTarget":"modern"}"#).expect("target is valid");
        let legacy = parse_json(r#"{"browserTarget":"legacy"}"#).expect("target is valid");

        assert_eq!(modern.browser_target(), BrowserTarget::Modern);
        assert_eq!(legacy.browser_target(), BrowserTarget::Legacy);
        assert_ne!(modern.fingerprint(), legacy.fingerprint());
        assert!(matches!(
            parse_json(r#"{"browserTarget":"ancient"}"#),
            Err(ConfigError::InvalidBrowserTarget(target)) if target == "ancient"
        ));
    }

    #[test]
    fn parses_css_first_theme_utilities_and_selector_variants() {
        let config = super::parse_css(
            r#"
                @theme {
                    --color-brand-500: oklch(62% 0.2 260);
                    --spacing-card: 1.125rem;
                    --font-display: "Inter", sans-serif;
                    --drop-shadow-md: 0 8px 8px rgb(0 0 0 / 0.2);
                    --text-shadow-lg: 0 6px 12px rgb(0 0 0 / 0.3);
                }
                @utility content-auto { content-visibility: auto; }
                @utility card-composite {
                    overflow: hidden;
                    border-radius: 0.5rem;
                    box-shadow: 0 1px 2px rgb(0 0 0 / 0.1);
                }
                @variant theme-midnight (&:where([data-theme="midnight"] *));
            "#,
        )
        .expect("CSS configuration is valid");

        assert_eq!(config.theme().color("brand-500"), Some("oklch(62% 0.2 260)"));
        assert_eq!(config.theme().spacing("card"), Some("1.125rem"));
        assert_eq!(config.theme().font_family("display"), Some("\"Inter\", sans-serif"));
        assert_eq!(config.theme().token("drop-shadow", "md"), Some("0 8px 8px rgb(0 0 0 / 0.2)"));
        assert_eq!(config.theme().token("text-shadow", "lg"), Some("0 6px 12px rgb(0 0 0 / 0.3)"));
        assert!(config.utilities().contains("content-auto"));
        let composite = config
            .utilities()
            .descriptor("card-composite")
            .expect("composite utility descriptor exists");
        assert_eq!(
            composite
                .emitted_properties
                .iter()
                .map(|property| property.as_str())
                .collect::<Vec<_>>(),
            ["overflow", "border-radius", "box-shadow"]
        );
        assert!(config.variants().get("theme-midnight").is_some());
    }

    #[test]
    fn css_first_parser_preserves_utf8_and_rejects_unterminated_comments() {
        let config = super::parse_css(r#"@theme { --font-display: "Inter Élite", sans-serif; }"#)
            .expect("UTF-8 CSS configuration is valid");
        assert_eq!(config.theme().font_family("display"), Some("\"Inter Élite\", sans-serif"));
        assert!(matches!(
            super::parse_css("/* missing"),
            Err(ConfigError::InvalidCss(message)) if message == "unterminated comment"
        ));
        let config = super::parse_css(
            r#"@theme {
                --content-example: "literal /* not a comment */";
                /* this comment is removed */
                --spacing-card: 1rem;
            }"#,
        )
        .expect("comment markers inside strings are preserved");
        assert_eq!(
            config.theme().token("content", "example"),
            Some("\"literal /* not a comment */\"")
        );
        assert_eq!(config.theme().spacing("card"), Some("1rem"));
        assert!(matches!(
            super::parse_css("body { color: red; }"),
            Err(ConfigError::InvalidCss(message)) if message.contains("top-level")
        ));
    }

    #[test]
    fn css_first_parser_ignores_directive_text_inside_theme_values() {
        let config = super::parse_css(
            r#"@theme {
                --content-example: "@utility fake { color: red; }";
                --font-display: "literal @variant fake (&)";
            }"#,
        )
        .expect("quoted directive text is not a top-level directive");

        assert_eq!(
            config.theme().token("content", "example"),
            Some("\"@utility fake { color: red; }\"")
        );
        assert!(!config.utilities().contains("fake"));
        assert!(!config.variants().names().contains(&"fake"));
    }

    #[test]
    fn bounded_file_reads_reject_oversized_configuration() {
        let path = std::env::temp_dir()
            .join(format!("windrust-oversized-config-{}.json", std::process::id()));
        std::fs::write(
            &path,
            serde_json::json!({ "theme": { "colors": { "large": "x".repeat(1024 * 1024) } } })
                .to_string(),
        )
        .expect("oversized fixture writes");
        let error = super::load(&path).expect_err("oversized configuration is rejected");
        assert!(matches!(error, ConfigError::TooLarge { .. }));
        std::fs::remove_file(path).expect("oversized fixture removes");
    }

    #[test]
    fn rejects_unsafe_theme_values_before_compilation() {
        assert!(matches!(
            parse_json(r#"{"theme":{"breakpoints":{"evil":"0px){body{color:red}"}}}"#),
            Err(ConfigError::InvalidTheme(error)) if error.namespace() == "breakpoint" && error.key() == "evil"
        ));
        assert!(matches!(
            parse_json(r#"{"theme":{"radii":{"DEFAULT":"0px;display:block"}}}"#),
            Err(ConfigError::InvalidTheme(error)) if error.namespace() == "radius" && error.key() == "DEFAULT"
        ));
    }
}
