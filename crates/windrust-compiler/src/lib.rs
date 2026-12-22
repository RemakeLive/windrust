//! Runtime-independent compiler facade.
//!
//! This crate coordinates source indexing, candidate parsing, semantic resolution, and CSS output.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    sync::Arc,
};

use serde::Serialize;
use windrust_css_ir::{CssDeclaration, CssDocument, CssRule, CssSerializationMode, OrderKey};
use windrust_diagnostics::{Diagnostic, DiagnosticBag, DiagnosticCode, Severity};
use windrust_scanner::{decode_html_attribute, scan_checked, ExtractionMode};
use windrust_span::{validate_source_len, SourceSizeError};
use windrust_span::{SourceId, Span};
use windrust_syntax::{
    parse, selector_subject_end, CandidateAstOwned, ParseError, GRAMMAR_VERSION,
};
use windrust_theme::Theme;
use windrust_utilities::{resolve, ResolvedUtility, UtilityErrorKind, UtilityRegistry};
use windrust_variants::{
    apply, container_width_constraint_ordering, ordered_theme_breakpoints, validate_selector,
    width_variant_ordering, VariantRegistry,
};

pub use windrust_css_ir::{BrowserSupportReport, BrowserTarget, CssFeature};

/// Maximum explicitly supplied candidates accepted in one adapter source update.
pub const MAX_ADAPTER_CANDIDATES: usize = 100_000;

const MAX_ADAPTER_SOURCES: usize = 4_096;
const MAX_ADAPTER_BYTES: usize = 128 * 1024 * 1024;
const ADAPTER_CANDIDATE_OVERHEAD: usize = 64;

/// Per-instance source and payload accounting for bounded host adapters.
///
/// All source updates and removals for the associated compiler must go through this budget.
/// The core compiler itself remains unrestricted by these adapter limits.
#[derive(Default, Debug)]
pub struct AdapterSourceBudget {
    lengths: BTreeMap<SourceId, usize>,
    bytes: usize,
}

/// Failure to update an adapter source.
#[derive(Debug)]
pub enum AdapterUpdateError {
    /// The underlying compiler rejected the source or its candidate spans.
    Compiler(CompilerError),
    /// The adapter already contains the maximum number of source units.
    TooManySources,
    /// The adapter source payload exceeds its byte budget.
    TooManyBytes,
}

impl fmt::Display for AdapterUpdateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compiler(error) => error.fmt(formatter),
            Self::TooManySources => {
                write!(formatter, "adapter exceeds {MAX_ADAPTER_SOURCES} sources")
            }
            Self::TooManyBytes => {
                write!(formatter, "adapter source payload exceeds {MAX_ADAPTER_BYTES} bytes")
            }
        }
    }
}

impl Error for AdapterUpdateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Compiler(error) => Some(error),
            Self::TooManySources | Self::TooManyBytes => None,
        }
    }
}

impl AdapterSourceBudget {
    /// Inserts or replaces a source, enforcing adapter limits atomically.
    pub fn update(
        &mut self,
        compiler: &mut Compiler,
        source: SourceInput,
        candidates: Option<Vec<CandidateInput>>,
    ) -> Result<(), AdapterUpdateError> {
        self.update_with_limits(
            compiler,
            source,
            candidates,
            MAX_ADAPTER_SOURCES,
            MAX_ADAPTER_BYTES,
        )
    }

    fn update_with_limits(
        &mut self,
        compiler: &mut Compiler,
        source: SourceInput,
        candidates: Option<Vec<CandidateInput>>,
        max_sources: usize,
        max_bytes: usize,
    ) -> Result<(), AdapterUpdateError> {
        let id = source.id().clone();
        let old = self.lengths.get(&id).copied();
        if old.is_none() && self.lengths.len() >= max_sources {
            return Err(AdapterUpdateError::TooManySources);
        }
        let size = source
            .id()
            .as_str()
            .len()
            .saturating_add(source.path().map_or(0, str::len))
            .saturating_add(source.content().len());
        let size = candidates.as_ref().map_or(size, |candidates| {
            candidates.iter().fold(size, |total, candidate| {
                total
                    .saturating_add(candidate.raw().len())
                    .saturating_add(ADAPTER_CANDIDATE_OVERHEAD)
            })
        });
        let total = self.bytes.saturating_sub(old.unwrap_or(0)).saturating_add(size);
        if total > max_bytes {
            return Err(AdapterUpdateError::TooManyBytes);
        }
        match candidates {
            Some(candidates) => compiler.update_source_with_candidates(source, candidates),
            None => compiler.update_source(source),
        }
        .map_err(AdapterUpdateError::Compiler)?;
        self.lengths.insert(id, size);
        self.bytes = total;
        Ok(())
    }

    /// Removes an adapter source, reclaiming its budget when it existed.
    pub fn remove(&mut self, compiler: &mut Compiler, id: &SourceId) -> bool {
        if !compiler.remove_source(id) {
            return false;
        }
        if let Some(size) = self.lengths.remove(id) {
            self.bytes = self.bytes.saturating_sub(size);
        }
        true
    }
}

/// Compatibility label attached to candidate reports.
///
/// The label does not change parser, theme, utility, variant, or CSS semantics. Select a
/// declarative preset and load its theme into the compiler configuration to change behavior.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub enum CompatibilityProfile {
    /// Reports the native WindRust configuration.
    #[default]
    Native,
    /// Reports the Tailwind v4 subset configuration.
    TailwindV4Like,
    /// Reports the Tailwind v3 subset configuration.
    TailwindV3Like,
    /// A host-defined report label.
    Custom(String),
}

/// A compatibility label that is neither built in nor an explicitly named custom label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompatibilityProfileError {
    value: String,
}

impl fmt::Display for CompatibilityProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "unknown compatibility profile `{}`; use native, tailwind-v3-like, tailwind-v4-like, or custom:<name>",
            self.value
        )
    }
}

impl Error for CompatibilityProfileError {}

impl CompatibilityProfile {
    /// Parses a built-in profile or an explicit `custom:<name>` label.
    ///
    /// Built-in preset aliases with the `-subset` suffix are accepted. A custom name
    /// contains only ASCII letters, numbers, periods, hyphens, or underscores.
    pub fn parse(value: &str) -> Result<Self, CompatibilityProfileError> {
        if let Some(profile) = Self::builtin(value) {
            return Ok(profile);
        }
        if let Some(name) = value.strip_prefix("custom:") {
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            {
                return Ok(Self::Custom(name.to_owned()));
            }
        }
        Err(CompatibilityProfileError { value: value.to_owned() })
    }

    fn builtin(value: &str) -> Option<Self> {
        match value {
            "native" | "windrust" | "utilitycss" => Some(Self::Native),
            "tailwind-v4-like" | "tailwind-v4-subset" => Some(Self::TailwindV4Like),
            "tailwind-v3-like" | "tailwind-v3-subset" => Some(Self::TailwindV3Like),
            _ => None,
        }
    }

    /// Returns the stable report label. A custom label omits its input prefix.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Native => "native",
            Self::TailwindV4Like => "tailwind-v4-like",
            Self::TailwindV3Like => "tailwind-v3-like",
            Self::Custom(name) => name,
        }
    }
}

/// Request for one structured candidate explanation.
pub struct ExplainRequest<'a> {
    /// Candidate source text.
    pub candidate: &'a str,
    /// Optional configuration override for this request.
    pub config: Option<&'a CompilerConfig>,
    /// Compatibility label attached to the explanation.
    pub compatibility: CompatibilityProfile,
}

impl<'a> ExplainRequest<'a> {
    /// Creates a request against the compiler's current configuration with a native report label.
    #[must_use]
    pub fn new(candidate: &'a str) -> Self {
        Self { candidate, config: None, compatibility: CompatibilityProfile::Native }
    }

    /// Selects the compatibility report label. Use `with_config` to change semantics.
    #[must_use]
    pub fn with_compatibility(mut self, compatibility: CompatibilityProfile) -> Self {
        self.compatibility = compatibility;
        self
    }

    /// Uses a request-local compiler configuration.
    #[must_use]
    pub fn with_config(mut self, config: &'a CompilerConfig) -> Self {
        self.config = Some(config);
        self
    }
}

/// Resolution classification returned by explain and validation APIs.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ResolutionStatus {
    /// Candidate parsed, resolved, and emitted successfully.
    Valid,
    /// Candidate syntax is invalid.
    InvalidSyntax,
    /// Candidate syntax is valid but no semantic definition resolved it.
    Unresolved,
    /// Candidate is accepted by the language but needs a browser capability warning.
    UnsupportedBrowser,
    /// Reserved for reporting deprecated compatibility behavior. The current compiler does not
    /// return this status.
    Deprecated,
    /// Reserved for reporting behavior exclusive to a compatibility profile. The current compiler
    /// does not return this status.
    CompatibilityOnly,
}

/// A serializable diagnostic view used by explain/validate and adapters.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ExplainDiagnostic {
    /// Severity name.
    pub severity: String,
    /// Stable diagnostic code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Optional source span.
    pub span: Option<Span>,
    /// Optional help text.
    pub help: Option<String>,
    /// Optional longer explanation.
    pub explanation: Option<String>,
    /// Deterministic suggestions.
    pub suggestions: Vec<ExplainSuggestion>,
}

/// A ranked correction suggestion for a candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ExplainSuggestion {
    /// Suggested candidate text.
    pub candidate: String,
    /// Lower scores are better.
    pub score: u32,
    /// Why this alternative was selected.
    pub reason: String,
}

/// Provenance describing which semantic source introduced a behavior.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ProvenanceEntry {
    /// Source category (`utility`, `variant`, `theme`, or `preset`).
    pub kind: String,
    /// Stable source key.
    pub key: String,
    /// Optional detail.
    pub detail: Option<String>,
}

/// Complete result of explaining one candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ExplainResult {
    /// Original candidate text.
    pub candidate: String,
    /// Grammar version used to parse the candidate.
    pub grammar_version: u16,
    /// Owned parsed AST when syntax was valid.
    pub parsed: Option<CandidateAstOwned>,
    /// Stable normalized candidate representation.
    pub normalized: String,
    /// Resolution classification.
    pub status: ResolutionStatus,
    /// CSS emitted for a valid candidate.
    pub css: Option<String>,
    /// Structured diagnostics.
    pub diagnostics: Vec<ExplainDiagnostic>,
    /// Ranked alternatives.
    pub alternatives: Vec<ExplainSuggestion>,
    /// Semantic provenance entries.
    pub provenance: Vec<ProvenanceEntry>,
    /// Compatibility label attached to this report.
    pub compatibility: String,
    /// Browser target used for compatibility analysis.
    pub browser_target: String,
}

/// Result of validating one candidate against a compiled configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ValidationResult {
    /// Candidate text.
    pub candidate: String,
    /// Whether the candidate is valid and emitted.
    pub valid: bool,
    /// Resolution classification.
    pub status: ResolutionStatus,
    /// Structured diagnostics.
    pub diagnostics: Vec<ExplainDiagnostic>,
    /// Ranked corrections.
    pub alternatives: Vec<ExplainSuggestion>,
}

/// One protocol-neutral completion item derived from semantic metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CompletionItem {
    /// Candidate label to insert.
    pub label: String,
    /// Short detail string.
    pub detail: String,
    /// Human-readable documentation.
    pub documentation: String,
}

/// Protocol-neutral hover information for a candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct HoverInfo {
    /// Candidate being described.
    pub candidate: String,
    /// Semantic description.
    pub description: String,
    /// Optional generated CSS.
    pub css: Option<String>,
    /// Provenance entries.
    pub provenance: Vec<ProvenanceEntry>,
}

/// Machine-readable registry, grammar, theme, and diagnostics capabilities.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CapabilityManifest {
    /// Manifest schema version.
    pub schema_version: u16,
    /// Native grammar version.
    pub grammar_version: u16,
    /// Compact grammar summary for clients that do not load the EBNF document.
    pub grammar: String,
    /// Compiler package version.
    pub compiler_version: String,
    /// Active declarative preset identifier.
    pub active_preset: String,
    /// Built-in utility descriptors.
    pub utilities: Vec<windrust_utilities::UtilityDescriptor>,
    /// Built-in variant descriptors.
    pub variants: Vec<windrust_variants::VariantDescriptor>,
    /// Available theme tokens.
    pub theme: Vec<windrust_theme::ThemeToken>,
    /// Stable diagnostic catalog.
    pub diagnostics: Vec<DiagnosticDescriptor>,
    /// Compatibility profiles exposed by this build.
    pub compatibility_profiles: Vec<String>,
    /// Extraction modes supported by the compiler facade.
    pub extraction_modes: Vec<String>,
    /// Browser target configured for this compiler instance.
    pub browser_target: String,
}

/// One stable diagnostic code in the capability manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DiagnosticDescriptor {
    /// Stable code.
    pub code: String,
    /// Default severity.
    pub severity: String,
    /// Short explanation.
    pub explanation: String,
}

/// Reproducible generated documentation and machine artifacts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedArtifacts {
    /// Capability manifest JSON.
    pub capabilities_json: String,
    /// JSON Schema for capability consumers.
    pub schema_json: String,
    /// Generated Markdown reference.
    pub reference_markdown: String,
    /// Compact LLM reference.
    pub llms_txt: String,
    /// Expanded LLM reference.
    pub llms_full_txt: String,
    /// Compatibility report JSON.
    pub compatibility_report_json: String,
}

/// Configuration for a compiler instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompilerConfig {
    theme: Arc<Theme>,
    utilities: Arc<UtilityRegistry>,
    variants: Arc<VariantRegistry>,
    serialization_mode: CssSerializationMode,
    preset: Arc<str>,
    browser_target: BrowserTarget,
    scope: Option<Arc<str>>,
    layerless_reset: bool,
}

impl CompilerConfig {
    /// Creates configuration with the built-in theme and registries.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the theme used for semantic resolution.
    #[must_use]
    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = Arc::new(theme);
        self
    }

    /// Replaces the utility registry.
    #[must_use]
    pub fn with_utility_registry(mut self, utilities: UtilityRegistry) -> Self {
        self.utilities = Arc::new(utilities);
        self
    }

    /// Replaces the variant registry.
    #[must_use]
    pub fn with_variant_registry(mut self, variants: VariantRegistry) -> Self {
        self.variants = Arc::new(variants);
        self
    }

    /// Selects the CSS serialization mode.
    #[must_use]
    pub fn with_serialization_mode(mut self, mode: CssSerializationMode) -> Self {
        self.serialization_mode = mode;
        self
    }

    /// Records the declarative preset that contributed the active semantics.
    #[must_use]
    pub fn with_preset_name(mut self, preset: impl Into<String>) -> Self {
        let preset: String = preset.into();
        self.preset = Arc::from(preset);
        self
    }

    /// Selects the browser capability target used for warnings and lowering policy.
    #[must_use]
    pub const fn with_browser_target(mut self, target: BrowserTarget) -> Self {
        self.browser_target = target;
        self
    }

    /// Scopes every emitted style selector under `scope` as a descendant ancestor.
    ///
    /// Hosts embedding several independently compiled documents in one page (plugins,
    /// widgets) use this to keep each compilation's rules inside its own subtree.
    /// Document-level selectors (`:root`, `html`, `body`) fold onto the scope itself;
    /// `@keyframes` subtrees are never rewritten because keyframe names are global.
    #[must_use]
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        let scope: String = scope.into();
        self.scope = Some(Arc::from(scope));
        self.layerless_reset = false;
        self
    }

    /// Scope rules for embedded hosts that prohibit document-global cascade layers.
    ///
    /// Resets precede utility rules in the same scope. Only use this with unlayered
    /// stylesheets, since unlayered declarations take priority over layered rules.
    #[must_use]
    pub fn with_layerless_scope(self, scope: impl Into<String>) -> Self {
        let mut config = self.with_scope(scope);
        config.layerless_reset = true;
        config
    }

    /// Whether the host requires a scoped reset without a global cascade layer.
    #[must_use]
    pub const fn layerless_reset(&self) -> bool {
        self.layerless_reset
    }

    /// Returns the selector scope every rule is emitted under, when configured.
    #[must_use]
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    /// Returns the configured theme.
    #[must_use]
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Returns the configured utility registry.
    #[must_use]
    pub fn utilities(&self) -> &UtilityRegistry {
        &self.utilities
    }

    /// Returns the configured variant registry.
    #[must_use]
    pub fn variants(&self) -> &VariantRegistry {
        &self.variants
    }

    /// Returns the selected CSS serialization mode.
    #[must_use]
    pub const fn serialization_mode(&self) -> CssSerializationMode {
        self.serialization_mode
    }

    /// Returns the active preset identifier.
    #[must_use]
    pub fn preset_name(&self) -> &str {
        &self.preset
    }

    /// Returns the default compatibility report label for the active preset.
    #[must_use]
    pub fn compatibility_profile(&self) -> CompatibilityProfile {
        let preset = self.preset_name();
        CompatibilityProfile::builtin(preset)
            .unwrap_or_else(|| CompatibilityProfile::Custom(preset.to_owned()))
    }

    /// Returns the configured browser capability target.
    #[must_use]
    pub const fn browser_target(&self) -> BrowserTarget {
        self.browser_target
    }

    /// Returns a deterministic fingerprint for semantic configuration.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash =
            stable_hash_with_seed(0xcbf29ce484222325_u64, b"utilitycss-compiler-fingerprint-v3");
        hash = stable_hash_with_seed(hash, &self.theme.fingerprint().to_le_bytes());
        for (name, definition) in self.utilities.definitions() {
            hash = stable_hash_text(hash, name);
            hash = stable_hash_with_seed(hash, &definition.fingerprint().to_le_bytes());
        }
        hash = stable_hash_with_seed(
            hash,
            &(self.utilities.order_aliases().len() as u64).to_le_bytes(),
        );
        for (alias, target) in self.utilities.order_aliases() {
            hash = stable_hash_text(hash, alias);
            hash = stable_hash_text(hash, target);
        }
        for (name, definition) in self.variants.definitions() {
            hash = stable_hash_text(hash, name);
            hash = stable_hash_with_seed(hash, &definition.fingerprint().to_le_bytes());
        }
        hash = stable_hash_text(
            hash,
            match self.serialization_mode {
                CssSerializationMode::Pretty => "pretty",
                CssSerializationMode::Minified => "minified",
            },
        );
        hash = stable_hash_text(hash, &self.preset);
        hash = stable_hash_text(hash, self.browser_target.as_str());
        let hash = stable_hash_text(hash, self.scope.as_deref().unwrap_or(""));
        if self.layerless_reset {
            stable_hash_text(hash, "layerless-reset")
        } else {
            hash
        }
    }
}

impl Default for CompilerConfig {
    fn default() -> Self {
        Self {
            theme: Arc::default(),
            utilities: Arc::default(),
            variants: Arc::default(),
            serialization_mode: CssSerializationMode::Minified,
            preset: Arc::from("windrust"),
            browser_target: BrowserTarget::Modern,
            scope: None,
            layerless_reset: false,
        }
    }
}

/// Source content supplied by a host application.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceInput {
    id: SourceId,
    path: Option<String>,
    content: String,
}

impl SourceInput {
    /// Creates a source input without path metadata.
    #[must_use]
    pub fn new(id: SourceId, content: impl Into<String>) -> Self {
        Self { id, path: None, content: content.into() }
    }

    /// Adds optional path metadata without making the compiler depend on a filesystem.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Returns the stable source identity.
    #[must_use]
    pub fn id(&self) -> &SourceId {
        &self.id
    }

    /// Returns optional path metadata.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// Returns the source content.
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }
}

/// A candidate supplied by an optional host-language extractor.
///
/// The candidate text MUST be an exact slice of the associated [`SourceInput`] content. This
/// keeps extractor adapters thin while preserving source-aware diagnostics in the compiler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandidateInput {
    raw: String,
    span: Span,
    mode: ExtractionMode,
    html_attribute: bool,
}

/// Provenance for one candidate in an incremental source index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandidateOrigin {
    /// Stable source identity.
    pub source_id: SourceId,
    /// Source-relative candidate span.
    pub span: Span,
    /// Extraction mode that produced the candidate.
    pub extraction_mode: ExtractionMode,
}

/// One candidate explicitly supplied to an `@apply` composition operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyCandidate {
    raw: String,
    span: Span,
}

impl ApplyCandidate {
    /// Creates an apply candidate with its source-relative byte span.
    #[must_use]
    pub fn new(raw: impl Into<String>, span: Span) -> Self {
        Self { raw: raw.into(), span }
    }

    /// Returns the candidate text.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Returns the candidate's byte span.
    #[must_use]
    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Input to one selector-aware composition batch.
pub struct CompositionInput<'a> {
    /// Source identity used by diagnostics.
    pub source: &'a SourceId,
    /// The selector receiving the composed declarations.
    pub selector: &'a str,
    /// Candidates in the directive's source order.
    pub candidates: &'a [ApplyCandidate],
}

/// CSS rules and diagnostics produced by one composition batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositionOutput {
    /// Rules lowered through the normal utility and variant engines.
    pub rules: Vec<windrust_css_ir::CssRule>,
    /// Explicit composition diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    /// Whether the composed rules use composable filter custom properties.
    pub uses_filter_custom_properties: bool,
    /// Whether the composed rules use composable transform custom properties.
    pub uses_transform_custom_properties: bool,
    /// Whether the composed rules use composable ring custom properties.
    pub uses_ring_custom_properties: bool,
    /// Whether the composed rules use composable mask custom properties.
    pub uses_mask_custom_properties: bool,
    /// Whether the composed rules use composable containment custom properties.
    pub uses_contain_custom_properties: bool,
    /// Whether the composed rules use space/divide reverse custom properties.
    pub uses_reverse_custom_properties: bool,
}

impl CandidateInput {
    /// Creates a candidate from its source text and byte span.
    #[must_use]
    pub fn new(raw: impl Into<String>, span: Span) -> Self {
        Self { raw: raw.into(), span, mode: ExtractionMode::Text, html_attribute: false }
    }

    /// Marks this candidate as produced by a particular extraction mode.
    #[must_use]
    pub const fn with_extraction_mode(mut self, mode: ExtractionMode) -> Self {
        self.mode = mode;
        self
    }

    /// Interprets the verified original bytes as a class from an HTML attribute.
    /// Character references are decoded by the compiler, not supplied by the host.
    #[must_use]
    pub const fn with_html_attribute(mut self, html_attribute: bool) -> Self {
        self.html_attribute = html_attribute;
        self
    }

    /// Returns the candidate text.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Returns the candidate's byte span.
    #[must_use]
    pub const fn span(&self) -> Span {
        self.span
    }

    /// Returns whether this raw source slice comes from an encoded HTML attribute.
    #[must_use]
    pub const fn needs_html_attribute_decoding(&self) -> bool {
        self.html_attribute
    }

    /// Returns the extraction mode attached to this candidate.
    #[must_use]
    pub const fn extraction_mode(&self) -> ExtractionMode {
        self.mode
    }
}

/// Errors raised before a compiler build can begin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompilerError {
    /// The source identity was empty and could not support stable indexing.
    EmptySourceId,
    /// The source is larger than the 32-bit source-location model can represent.
    SourceTooLarge {
        /// Rejected source length in bytes.
        length: usize,
    },
    /// An extractor supplied a span that does not exactly match its candidate text.
    InvalidCandidateSpan {
        /// Candidate text supplied by the extractor.
        raw: String,
        /// Candidate span supplied by the extractor.
        span: Span,
    },
}

impl fmt::Display for CompilerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptySourceId => formatter.write_str("source identity must not be empty"),
            Self::SourceTooLarge { length } => {
                write!(formatter, "{length} bytes: source is too large for 32-bit source locations")
            }
            Self::InvalidCandidateSpan { raw, span } => write!(
                formatter,
                "candidate `{raw}` does not match source span {}..{}",
                span.start(),
                span.end()
            ),
        }
    }
}

impl Error for CompilerError {}

/// The result of one compiler build.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompileOutput {
    css: String,
    diagnostics: DiagnosticBag,
    stats: CompileStats,
}

impl CompileOutput {
    /// Returns the serialized CSS output.
    #[must_use]
    pub fn css(&self) -> &str {
        &self.css
    }

    /// Returns diagnostics emitted during the build.
    #[must_use]
    pub const fn diagnostics(&self) -> &DiagnosticBag {
        &self.diagnostics
    }

    /// Returns counters for the work performed during this build.
    #[must_use]
    pub const fn stats(&self) -> &CompileStats {
        &self.stats
    }
}

/// Cascade layer used for low-precedence composable custom-property resets.
pub const COMPOSABLE_RESET_LAYER: &str = "utilitycss-reset";

/// Counters describing source scanning, candidate caching, and rule generation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompileStats {
    sources_scanned: usize,
    bytes_scanned: usize,
    candidates_found: usize,
    unique_candidates: usize,
    candidates_parsed: usize,
    cache_hits: usize,
    rules_generated: usize,
    rules_removed: usize,
}

impl CompileStats {
    /// Returns the number of source updates that required scanning.
    #[must_use]
    pub const fn sources_scanned(&self) -> usize {
        self.sources_scanned
    }

    /// Returns the number of source bytes scanned during updates.
    #[must_use]
    pub const fn bytes_scanned(&self) -> usize {
        self.bytes_scanned
    }

    /// Returns the number of candidate occurrences found during updates.
    #[must_use]
    pub const fn candidates_found(&self) -> usize {
        self.candidates_found
    }

    /// Returns the number of unique candidates active at build time.
    #[must_use]
    pub const fn unique_candidates(&self) -> usize {
        self.unique_candidates
    }

    /// Returns the number of candidates parsed and resolved on this build.
    #[must_use]
    pub const fn candidates_parsed(&self) -> usize {
        self.candidates_parsed
    }

    /// Returns the number of active candidates served from the cache.
    #[must_use]
    pub const fn cache_hits(&self) -> usize {
        self.cache_hits
    }

    /// Returns the number of active rules emitted.
    #[must_use]
    pub const fn rules_generated(&self) -> usize {
        self.rules_generated
    }

    /// Returns the number of cached candidate rules removed from active references.
    #[must_use]
    pub const fn rules_removed(&self) -> usize {
        self.rules_removed
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct CandidateCacheEntry {
    rules: Vec<windrust_css_ir::CssRule>,
    diagnostics: Vec<Diagnostic>,
    syntax_error: Option<ParseError>,
}

/// A compiler instance with deterministic source identity storage.
#[derive(Clone, Debug, Default)]
pub struct Compiler {
    config: CompilerConfig,
    sources: BTreeMap<SourceId, SourceInput>,
    source_candidates: BTreeMap<SourceId, BTreeMap<String, Vec<Span>>>,
    source_origins: BTreeMap<SourceId, Vec<CandidateOrigin>>,
    scanner_sources: BTreeSet<SourceId>,
    candidate_sources: BTreeMap<String, BTreeSet<SourceId>>,
    candidate_cache: BTreeMap<String, CandidateCacheEntry>,
    pending_stats: CompileStats,
}

impl Compiler {
    /// Creates an empty compiler instance.
    #[must_use]
    pub fn new(config: CompilerConfig) -> Self {
        Self {
            config,
            sources: BTreeMap::new(),
            source_candidates: BTreeMap::new(),
            source_origins: BTreeMap::new(),
            scanner_sources: BTreeSet::new(),
            candidate_sources: BTreeMap::new(),
            candidate_cache: BTreeMap::new(),
            pending_stats: CompileStats::default(),
        }
    }

    /// Inserts or replaces source content by stable source identity using automatic scanning.
    ///
    /// Identical scanner-derived updates retain their indexed candidates and provenance without
    /// rescanning. Calling this after a host-supplied update replaces that selection, even when
    /// the source text has not changed.
    pub fn update_source(&mut self, source: SourceInput) -> Result<(), CompilerError> {
        if source.id().as_str().is_empty() {
            return Err(CompilerError::EmptySourceId);
        }
        validate_source_len(source.content().len()).map_err(source_size_error)?;
        let source_id = source.id().clone();
        if let Some(previous) = self.sources.get(&source_id) {
            if self.scanner_sources.contains(&source_id) && previous.content() == source.content() {
                self.sources.insert(source_id, source);
                return Ok(());
            }
        }

        let tokens = scan_checked(source.content())
            .map_err(source_size_error)?
            .into_iter()
            .map(|token| CandidateInput::new(token.raw(), token.span()))
            .collect::<Vec<_>>();
        self.update_source_with_candidates(source, tokens)?;
        self.scanner_sources.insert(source_id);
        Ok(())
    }

    /// Inserts or replaces source content using candidates supplied by a host-language extractor.
    ///
    /// This operation retains the same indexes and cache behavior as [`Self::update_source`]. It
    /// is useful for AST-assisted adapters that already know which string literals are static.
    pub fn update_source_with_candidates<I>(
        &mut self,
        source: SourceInput,
        candidates: I,
    ) -> Result<(), CompilerError>
    where
        I: IntoIterator<Item = CandidateInput>,
    {
        if source.id().as_str().is_empty() {
            return Err(CompilerError::EmptySourceId);
        }
        validate_source_len(source.content().len()).map_err(source_size_error)?;
        let source_id = source.id().clone();

        let mut new_candidates: BTreeMap<String, Vec<Span>> = BTreeMap::new();
        let mut origins = Vec::new();
        let mut candidates_found = 0;
        for candidate in candidates {
            validate_candidate(&source, &candidate)?;
            candidates_found += 1;
            let class = if candidate.html_attribute {
                decode_html_attribute(&candidate.raw).text().to_owned()
            } else {
                candidate.raw
            };
            new_candidates.entry(class).or_default().push(candidate.span);
            origins.push(CandidateOrigin {
                source_id: source_id.clone(),
                span: candidate.span,
                extraction_mode: candidate.mode,
            });
        }
        let previous_candidates = self.source_candidates.remove(&source_id).unwrap_or_default();
        for raw in previous_candidates.keys() {
            if !new_candidates.contains_key(raw) {
                self.remove_candidate_reference(raw, &source_id);
            }
        }
        for raw in new_candidates.keys() {
            if !previous_candidates.contains_key(raw) {
                self.candidate_sources.entry(raw.clone()).or_default().insert(source_id.clone());
            }
        }
        self.source_candidates.insert(source_id.clone(), new_candidates);
        self.source_origins.insert(source_id.clone(), origins);
        self.scanner_sources.remove(&source_id);
        self.pending_stats.sources_scanned += 1;
        self.pending_stats.bytes_scanned += source.content().len();
        self.pending_stats.candidates_found += candidates_found;
        self.sources.insert(source_id, source);
        Ok(())
    }

    /// Removes a source and returns whether it was present.
    pub fn remove_source(&mut self, id: &SourceId) -> bool {
        self.scanner_sources.remove(id);
        let Some(previous_candidates) = self.source_candidates.remove(id) else {
            self.source_origins.remove(id);
            return self.sources.remove(id).is_some();
        };
        for raw in previous_candidates.keys() {
            self.remove_candidate_reference(raw, id);
        }
        self.source_origins.remove(id);
        self.sources.remove(id).is_some()
    }

    /// Replaces compiler configuration and invalidates semantic candidate caches.
    pub fn replace_config(&mut self, config: CompilerConfig) {
        self.config = config;
        self.candidate_cache.clear();
    }

    /// Removes all sources, indexes, and cached semantic results.
    pub fn reset(&mut self) {
        self.sources.clear();
        self.source_candidates.clear();
        self.source_origins.clear();
        self.scanner_sources.clear();
        self.candidate_sources.clear();
        self.candidate_cache.clear();
        self.pending_stats = CompileStats::default();
    }

    /// Returns the number of source units currently registered.
    #[must_use]
    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    /// Returns candidate ownership and extraction origins for a source.
    #[must_use]
    pub fn candidate_origins(&self, source_id: &SourceId) -> &[CandidateOrigin] {
        self.source_origins.get(source_id).map(Vec::as_slice).unwrap_or_default()
    }

    /// Builds all known source units into deterministic CSS and diagnostics.
    #[must_use]
    pub fn build(&mut self) -> CompileOutput {
        self.build_inner(true)
    }

    /// Builds diagnostics for all known sources without serializing CSS.
    ///
    /// Uses the same candidate cache and reports the same diagnostics as [`Self::build`],
    /// including warnings for synthesized reset rules.
    #[must_use]
    pub fn build_diagnostics(&mut self) -> DiagnosticBag {
        self.build_inner(false).diagnostics
    }

    fn build_inner(&mut self, emit_css: bool) -> CompileOutput {
        let mut stats = std::mem::take(&mut self.pending_stats);
        stats.unique_candidates = self.candidate_sources.len();
        // Populate cache misses before borrowing cached rules for the output.
        for (raw, source_ids) in &self.candidate_sources {
            if source_ids.is_empty() {
                continue;
            }
            if self.candidate_cache.contains_key(raw) {
                stats.cache_hits += 1;
            } else {
                self.candidate_cache.insert(raw.clone(), compile_candidate(raw, &self.config));
                stats.candidates_parsed += 1;
            }
        }

        let mut rules = Vec::new();
        let mut uses_filter_custom_properties = false;
        let mut uses_transform_custom_properties = false;
        let mut uses_ring_custom_properties = false;
        let mut uses_mask_custom_properties = false;
        let mut uses_contain_custom_properties = false;
        let mut uses_reverse_custom_properties = false;
        let mut animation_names = BTreeSet::new();
        let mut diagnostics = DiagnosticBag::new();
        let mut diagnostic_sources = BTreeMap::new();
        for (raw, source_ids) in &self.candidate_sources {
            if source_ids.is_empty() {
                continue;
            }
            let Some(entry) = self.candidate_cache.get(raw) else { continue };
            for rule in &entry.rules {
                uses_filter_custom_properties =
                    uses_filter_custom_properties || rule_uses_filter_custom_properties(rule);
                uses_transform_custom_properties =
                    uses_transform_custom_properties || rule_uses_transform_custom_properties(rule);
                uses_ring_custom_properties =
                    uses_ring_custom_properties || rule_uses_ring_custom_properties(rule);
                uses_mask_custom_properties =
                    uses_mask_custom_properties || rule_uses_mask_custom_properties(rule);
                uses_contain_custom_properties =
                    uses_contain_custom_properties || rule_uses_contain_custom_properties(rule);
                uses_reverse_custom_properties =
                    uses_reverse_custom_properties || rule_uses_reverse_custom_properties(rule);
                if emit_css {
                    collect_animation_names(rule, &mut animation_names);
                    rules.push(rule);
                }
            }
            if entry.syntax_error.is_some() || !entry.diagnostics.is_empty() {
                for source_id in source_ids {
                    if let Some(spans) = self
                        .source_candidates
                        .get(source_id)
                        .and_then(|candidates| candidates.get(raw))
                    {
                        let source = (!entry.diagnostics.is_empty()).then(|| {
                            &*diagnostic_sources
                                .entry(source_id)
                                .or_insert_with(|| Arc::new(source_id.clone()))
                        });
                        for span in spans {
                            if let Some(error) = &entry.syntax_error {
                                diagnostics.push(candidate_syntax_diagnostic(
                                    error,
                                    source_id,
                                    *span,
                                    raw,
                                    self.sources.get(source_id),
                                ));
                            }
                            if let Some(source) = source {
                                for diagnostic in &entry.diagnostics {
                                    diagnostics.push(
                                        diagnostic
                                            .clone()
                                            .with_shared_source(Arc::clone(source))
                                            .with_span(*span),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut synthesized = Vec::new();
        if uses_filter_custom_properties
            || uses_transform_custom_properties
            || uses_ring_custom_properties
            || uses_mask_custom_properties
            || uses_contain_custom_properties
            || uses_reverse_custom_properties
        {
            let reset_rule = if self.config.layerless_reset() {
                composable_custom_property_reset_style
            } else {
                composable_custom_property_reset_rule_with_contain
            };
            let reset = reset_rule(
                uses_filter_custom_properties,
                uses_transform_custom_properties,
                uses_ring_custom_properties,
                uses_mask_custom_properties,
                uses_reverse_custom_properties,
                uses_contain_custom_properties,
            );
            for diagnostic in
                browser_diagnostics(&reset.browser_support(self.config.browser_target()))
            {
                diagnostics.push(diagnostic);
            }
            if emit_css {
                synthesized.push(reset);
            }
        }

        let css = if emit_css {
            synthesized.extend(animation_keyframe_rules(&animation_names));
            rules.extend(synthesized.iter());
            stats.rules_generated = rules.len();
            CssDocument::serialize_rules(
                rules,
                self.config.serialization_mode(),
                self.config.scope(),
            )
        } else {
            String::new()
        };
        CompileOutput { css, diagnostics, stats }
    }

    /// Builds deterministic CSS for one whitespace-separated class list without registering a
    /// source in this compiler instance.
    ///
    /// The preview uses the same resolution, ordering, cache-independent lowering, and browser
    /// diagnostics as a normal build. Syntactically invalid class tokens are represented in the
    /// returned diagnostics rather than being silently omitted.
    pub fn preview_class_list(&self, class_list: &str) -> Result<CompileOutput, CompilerError> {
        validate_source_len(class_list.len()).map_err(source_size_error)?;
        let candidates = class_list_candidates(class_list);
        let mut preview = Compiler::new(self.config.clone());
        preview.update_source_with_candidates(
            SourceInput::new(SourceId::new("windrust-preview"), class_list),
            candidates,
        )?;
        Ok(preview.build())
    }

    /// Compiles one explicit composition candidate into a caller-owned selector.
    ///
    /// Unlike normal source scanning, an unknown utility is an error here because the caller has
    /// explicitly requested that the candidate be composed.
    #[allow(clippy::result_large_err)]
    pub fn compose_candidate(
        &mut self,
        raw: &str,
        selector: &str,
        source: SourceId,
        span: Span,
    ) -> Result<Vec<windrust_css_ir::CssRule>, Diagnostic> {
        validate_composition_selector(raw, selector, &source, span)?;
        self.compose_candidate_for_valid_selector(raw, selector, source, span)
    }

    #[allow(clippy::result_large_err)]
    fn compose_candidate_for_valid_selector(
        &mut self,
        raw: &str,
        selector: &str,
        source: SourceId,
        span: Span,
    ) -> Result<Vec<windrust_css_ir::CssRule>, Diagnostic> {
        let candidate = parse(raw).map_err(|error| {
            apply_diagnostic(
                "apply.invalid-syntax",
                format!("invalid @apply candidate `{raw}`: {error}"),
                source.clone(),
                span,
                Some("use a utility candidate supported by the active registry"),
            )
        })?;
        let utility =
            resolve(&candidate, self.config.theme(), self.config.utilities()).map_err(|error| {
                let (code, help) = if error.kind() == UtilityErrorKind::UnknownUtility {
                    (
                        "apply.unknown-utility",
                        Some("remove the utility or register it before applying it"),
                    )
                } else {
                    ("apply.unsupported", Some("use a utility value supported by the active theme"))
                };
                apply_diagnostic(code, error.to_string(), source.clone(), span, help)
            })?;

        lower_candidate_rules(
            &candidate,
            utility,
            Some(selector),
            self.config.theme(),
            self.config.variants(),
            self.config.utilities(),
        )
        .map_err(|error| {
            apply_diagnostic(
                "apply.variant-error",
                error.to_string(),
                source.clone(),
                span,
                Some("use a variant supported by the active variant registry"),
            )
        })
    }

    /// Applies a parsed candidate's variants to authored declarations in an `@apply` batch.
    #[allow(clippy::result_large_err)]
    pub fn compose_authored_declarations(
        &self,
        candidate: &windrust_syntax::CandidateAst<'_>,
        selector: &str,
        declarations: Vec<CssDeclaration>,
        source: SourceId,
        span: Span,
    ) -> Result<CssRule, Diagnostic> {
        validate_composition_selector(candidate.raw(), selector, &source, span)?;
        let theme = self.config.theme();
        let variants = self.config.variants();
        let order = OrderKey::new(0, variants.order(candidate, theme), 0, 0)
            .with_width_order(windrust_variants::width_variant_ordering(candidate, theme, variants))
            .with_container_width_order(windrust_variants::container_width_constraint_ordering(
                candidate, theme,
            ));
        let rule = CssRule::style(order, selector, declarations);
        windrust_variants::apply(candidate, rule, theme, variants)
            .map_err(|error| error.to_diagnostic(source, span))
    }

    /// Compiles all candidates in one explicit composition batch.
    ///
    /// Candidates within the same layer and variant context retain their authored sequence.
    #[must_use]
    pub fn compose(&mut self, input: CompositionInput<'_>) -> CompositionOutput {
        let mut rules = Vec::new();
        let mut diagnostics = Vec::new();
        let selector_problem = composition_selector_problem(input.selector);
        for candidate in input.candidates {
            if let Some(problem) = selector_problem {
                diagnostics.push(invalid_composition_selector(
                    candidate.raw(),
                    problem,
                    input.source,
                    candidate.span(),
                ));
                continue;
            }
            match self.compose_candidate_for_valid_selector(
                candidate.raw(),
                input.selector,
                input.source.clone(),
                candidate.span(),
            ) {
                Ok(composed) => rules.extend(composed),
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
        let uses_filter_custom_properties = rules.iter().any(rule_uses_filter_custom_properties);
        let uses_transform_custom_properties =
            rules.iter().any(rule_uses_transform_custom_properties);
        let uses_ring_custom_properties = rules.iter().any(rule_uses_ring_custom_properties);
        let uses_mask_custom_properties = rules.iter().any(rule_uses_mask_custom_properties);
        let uses_contain_custom_properties = rules.iter().any(rule_uses_contain_custom_properties);
        let uses_reverse_custom_properties = rules.iter().any(rule_uses_reverse_custom_properties);
        let mut animation_names = BTreeSet::new();
        for rule in &rules {
            collect_animation_names(rule, &mut animation_names);
        }
        rules.extend(animation_keyframe_rules(&animation_names));
        rules.sort_by(CssRule::compare_variant_order);
        for (index, rule) in rules.iter_mut().enumerate() {
            rule.set_composition_order(index as u64);
        }
        CompositionOutput {
            rules,
            diagnostics,
            uses_filter_custom_properties,
            uses_transform_custom_properties,
            uses_ring_custom_properties,
            uses_mask_custom_properties,
            uses_contain_custom_properties,
            uses_reverse_custom_properties,
        }
    }

    /// Returns browser-support diagnostics for one generated rule under the active target.
    #[must_use]
    pub fn browser_support_diagnostics(&self, rule: &CssRule) -> Vec<Diagnostic> {
        browser_diagnostics(&rule.browser_support(self.config.browser_target()))
    }

    /// Returns the current compiler configuration.
    #[must_use]
    pub const fn config(&self) -> &CompilerConfig {
        &self.config
    }

    /// Explains one candidate using the current compiler configuration.
    #[must_use]
    pub fn explain_candidate(&self, candidate: &str) -> ExplainResult {
        self.explain(
            ExplainRequest::new(candidate).with_compatibility(self.config.compatibility_profile()),
        )
    }

    /// Parses, resolves, and explains one candidate without mutating compiler indexes.
    #[must_use]
    pub fn explain(&self, request: ExplainRequest<'_>) -> ExplainResult {
        let config = request.config.unwrap_or(&self.config);
        let candidate_text = request.candidate.to_owned();
        let parsed = match parse(request.candidate) {
            Ok(candidate) => candidate,
            Err(error) => {
                let diagnostic = error.to_diagnostic(SourceId::new(""), Span::empty(0));
                return ExplainResult {
                    candidate: candidate_text,
                    grammar_version: GRAMMAR_VERSION,
                    parsed: None,
                    normalized: request.candidate.to_owned(),
                    status: ResolutionStatus::InvalidSyntax,
                    css: None,
                    diagnostics: vec![diagnostic_to_explain(&diagnostic)],
                    alternatives: Vec::new(),
                    provenance: Vec::new(),
                    compatibility: request.compatibility.name().to_owned(),
                    browser_target: config.browser_target().as_str().to_owned(),
                };
            }
        };
        let parsed_owned = parsed.to_owned_ast();
        let normalized = parsed.normalized();
        let mut provenance = vec![
            ProvenanceEntry {
                kind: "preset".to_owned(),
                key: config.preset_name().to_owned(),
                detail: None,
            },
            ProvenanceEntry {
                kind: "utility".to_owned(),
                key: if parsed.utility().is_arbitrary_property() {
                    "[arbitrary-property]".to_owned()
                } else {
                    parsed.utility().family().to_owned()
                },
                detail: None,
            },
        ];
        for variant in parsed.variants() {
            let key = match variant.kind() {
                windrust_syntax::VariantKind::Named { name, .. } => name.to_owned(),
                windrust_syntax::VariantKind::Arbitrary { .. } => "[arbitrary-selector]".to_owned(),
                windrust_syntax::VariantKind::ArbitraryAtRule { name, .. } => {
                    format!("@{name}")
                }
            };
            provenance.push(ProvenanceEntry { kind: "variant".to_owned(), key, detail: None });
        }

        let utility = match resolve(&parsed, config.theme(), config.utilities()) {
            Ok(utility) => utility,
            Err(error) => {
                let diagnostic = error.to_diagnostic(SourceId::new(""), Span::empty(0));
                let mut alternatives = candidate_alternatives(
                    parsed.utility().family(),
                    config.utilities().families(),
                    "same utility family",
                );
                if error.kind() == UtilityErrorKind::UnknownThemeValue {
                    alternatives.extend(theme_alternatives(&parsed, config));
                    alternatives.sort_by(|left, right| {
                        left.score
                            .cmp(&right.score)
                            .then_with(|| left.candidate.cmp(&right.candidate))
                    });
                    alternatives.dedup_by(|left, right| left.candidate == right.candidate);
                    alternatives.truncate(8);
                }
                return ExplainResult {
                    candidate: candidate_text,
                    grammar_version: GRAMMAR_VERSION,
                    parsed: Some(parsed_owned),
                    normalized,
                    status: ResolutionStatus::Unresolved,
                    css: None,
                    diagnostics: vec![diagnostic_to_explain(&diagnostic)],
                    alternatives,
                    provenance,
                    compatibility: request.compatibility.name().to_owned(),
                    browser_target: config.browser_target().as_str().to_owned(),
                };
            }
        };
        if let Some(value) = parsed.utility().value() {
            provenance.push(value_provenance(&parsed, value, config));
        }
        let rules = match lower_candidate_rules(
            &parsed,
            utility,
            None,
            config.theme(),
            config.variants(),
            config.utilities(),
        ) {
            Ok(rules) => rules,
            Err(error) => {
                let diagnostic = error.to_diagnostic(SourceId::new(""), Span::empty(0));
                let alternatives = candidate_alternatives(
                    parsed.variants().first().map_or("", |variant| variant.raw()),
                    config.variants().names(),
                    "same variant context",
                );
                return ExplainResult {
                    candidate: candidate_text,
                    grammar_version: GRAMMAR_VERSION,
                    parsed: Some(parsed_owned),
                    normalized,
                    status: ResolutionStatus::Unresolved,
                    css: None,
                    diagnostics: vec![diagnostic_to_explain(&diagnostic)],
                    alternatives,
                    provenance,
                    compatibility: request.compatibility.name().to_owned(),
                    browser_target: config.browser_target().as_str().to_owned(),
                };
            }
        };
        let mut diagnostics = Vec::new();
        let mut supported = true;
        let mut document = CssDocument::new();
        for rule in rules {
            let browser_report = rule.browser_support(config.browser_target());
            supported = supported && browser_report.is_supported();
            extend_browser_diagnostics(&mut diagnostics, &browser_report);
            document.push(rule);
        }
        let status =
            if supported { ResolutionStatus::Valid } else { ResolutionStatus::UnsupportedBrowser };
        ExplainResult {
            candidate: candidate_text,
            grammar_version: GRAMMAR_VERSION,
            parsed: Some(parsed_owned),
            normalized,
            status,
            css: Some(document.to_css(config.serialization_mode())),
            diagnostics: diagnostics.iter().map(diagnostic_to_explain).collect(),
            alternatives: Vec::new(),
            provenance,
            compatibility: request.compatibility.name().to_owned(),
            browser_target: config.browser_target().as_str().to_owned(),
        }
    }

    /// Validates one candidate and returns only the machine-oriented validation view.
    #[must_use]
    pub fn validate(&self, request: ExplainRequest<'_>) -> ValidationResult {
        let candidate = request.candidate.to_owned();
        let explanation = self.explain(request);
        ValidationResult {
            candidate,
            valid: explanation.css.is_some()
                && !explanation.diagnostics.iter().any(|diagnostic| diagnostic.severity == "error"),
            status: explanation.status,
            diagnostics: explanation.diagnostics,
            alternatives: explanation.alternatives,
        }
    }

    /// Returns deterministic completion items derived from utility and variant descriptors.
    #[must_use]
    pub fn completions(&self, prefix: &str) -> Vec<CompletionItem> {
        let mut items = BTreeMap::new();
        for descriptor in self.config.utilities().descriptors() {
            for name in descriptor.names {
                let label =
                    if descriptor.value_schema.required { format!("{name}-") } else { name };
                if label.starts_with(prefix) {
                    items.insert(
                        label.clone(),
                        CompletionItem {
                            label,
                            detail: descriptor.description.clone(),
                            documentation: descriptor.docs_key.clone(),
                        },
                    );
                }
            }
        }
        for descriptor in self.config.variants().descriptors() {
            for name in descriptor.names {
                let label = format!("{name}:");
                if label.starts_with(prefix) {
                    items.insert(
                        label.clone(),
                        CompletionItem {
                            label,
                            detail: descriptor.description.clone(),
                            documentation: descriptor.examples.join(", "),
                        },
                    );
                }
            }
        }
        for name in
            self.config.theme().namespace("breakpoint").into_iter().flat_map(|tokens| tokens.keys())
        {
            let label = format!("{name}:");
            if label.starts_with(prefix) {
                items.insert(
                    label.clone(),
                    CompletionItem {
                        label,
                        detail: "Responsive breakpoint variant".to_owned(),
                        documentation: "Wraps the rule in a min-width media query".to_owned(),
                    },
                );
            }
        }
        for (label, detail) in [
            ("data-[...]:", "Data attribute variant"),
            ("aria-[...]:", "ARIA attribute variant"),
            ("[&...]:", "Arbitrary selector variant"),
            ("[@supports(...)]:", "Arbitrary at-rule variant"),
        ] {
            if label.starts_with(prefix) {
                items.insert(
                    label.to_owned(),
                    CompletionItem {
                        label: label.to_owned(),
                        detail: detail.to_owned(),
                        documentation: "Use a validated selector or at-rule fragment".to_owned(),
                    },
                );
            }
        }
        items.into_values().collect()
    }

    /// Returns hover information for a valid or unresolved candidate.
    #[must_use]
    pub fn hover(&self, candidate: &str) -> Option<HoverInfo> {
        let explanation = self.explain_candidate(candidate);
        let parsed = explanation.parsed.as_ref()?;
        let description = self.config.utilities().descriptor(&parsed.utility.family).map_or_else(
            || "Unknown utility family".to_owned(),
            |descriptor| descriptor.description,
        );
        Some(HoverInfo {
            candidate: candidate.to_owned(),
            description,
            css: explanation.css,
            provenance: explanation.provenance,
        })
    }

    /// Returns the complete machine-readable capability manifest.
    #[must_use]
    pub fn capability_manifest(&self) -> CapabilityManifest {
        let mut variants = self.config.variants().descriptors();
        for (name, _) in
            self.config.theme().namespace("breakpoint").into_iter().flat_map(|tokens| tokens.iter())
        {
            if !variants.iter().any(|variant| variant.names.iter().any(|known| known == name)) {
                variants.push(windrust_variants::VariantDescriptor {
                    id: windrust_variants::VariantId::new(name.clone()),
                    names: vec![name.clone()],
                    description: "Responsive breakpoint variant".to_owned(),
                    composable: true,
                    ordering: windrust_variants::breakpoint_rank(name, self.config.theme())
                        .map_or(0, u32::from),
                    allowed_nesting: vec!["named".to_owned()],
                    compatibility_profile: "native".to_owned(),
                    examples: vec![format!("{name}:p-4")],
                    category: windrust_variants::VariantCategory::AtRule,
                });
            }
        }
        for (name, description, category) in [
            (
                "data-[...]",
                "Data attribute variant with an arbitrary attribute expression",
                windrust_variants::VariantCategory::Selector,
            ),
            (
                "aria-[...]",
                "ARIA attribute variant with an arbitrary attribute expression",
                windrust_variants::VariantCategory::Selector,
            ),
            ("[&...]", "Arbitrary selector variant", windrust_variants::VariantCategory::Selector),
            (
                "[@supports(...)]",
                "Arbitrary at-rule variant",
                windrust_variants::VariantCategory::AtRule,
            ),
        ] {
            if !variants.iter().any(|variant| variant.names.iter().any(|known| known == name)) {
                variants.push(windrust_variants::VariantDescriptor {
                    id: windrust_variants::VariantId::new(name),
                    names: vec![name.to_owned()],
                    description: description.to_owned(),
                    composable: true,
                    ordering: 500,
                    allowed_nesting: vec!["named".to_owned()],
                    compatibility_profile: "native".to_owned(),
                    examples: vec![format!("{name}:p-4")],
                    category,
                });
            }
        }
        variants.sort_by(|left, right| left.id.as_str().cmp(right.id.as_str()));
        CapabilityManifest {
            schema_version: 1,
            grammar_version: GRAMMAR_VERSION,
            grammar: "candidate = [\"!\"] , { variant , \" : \" } , utility , [\"!\"] ; arbitrary = \"[\" , balanced-css , \"]\" ; custom-property = \"(\" , custom-property-name , \")\" ;".to_owned(),
            compiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            active_preset: self.config.preset_name().to_owned(),
            utilities: self.config.utilities().descriptors(),
            variants,
            theme: self.config.theme().tokens(),
            diagnostics: diagnostic_catalog(),
            compatibility_profiles: vec![
                "native".to_owned(),
                "tailwind-v4-like".to_owned(),
                "tailwind-v3-like".to_owned(),
            ],
            extraction_modes: ["text", "static", "ast", "hybrid"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            browser_target: self.config.browser_target().as_str().to_owned(),
        }
    }

    /// Serializes the capability manifest using stable pretty JSON.
    #[must_use]
    pub fn capability_manifest_json(&self) -> String {
        serde_json::to_string_pretty(&self.capability_manifest())
            .unwrap_or_else(|_| "{}".to_owned())
    }

    /// Generates all vNext documentation and machine artifacts.
    #[must_use]
    pub fn generated_artifacts(&self) -> GeneratedArtifacts {
        let manifest = self.capability_manifest_json();
        let schema = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": "https://utilitycss.dev/schema/capabilities-v1.json",
            "title": "WindRust capabilities",
            "description": "Generated capability manifest for the versioned WindRust language.",
            "type": "object",
            "additionalProperties": false,
            "required": [
                "schema_version",
                "grammar_version",
                "grammar",
                "compiler_version",
                "active_preset",
                "utilities",
                "variants",
                "theme",
                "diagnostics",
                "compatibility_profiles",
                "extraction_modes",
                "browser_target"
            ],
            "properties": {
                "schema_version": {"type": "integer", "minimum": 1},
                "grammar_version": {"type": "integer", "minimum": 1},
                "grammar": {"type": "string", "minLength": 1},
                "compiler_version": {"type": "string", "minLength": 1},
                "active_preset": {"type": "string", "minLength": 1},
                "utilities": {
                    "type": "array",
                    "items": {"$ref": "#/$defs/utilityDescriptor"}
                },
                "variants": {
                    "type": "array",
                    "items": {"$ref": "#/$defs/variantDescriptor"}
                },
                "theme": {
                    "type": "array",
                    "items": {"$ref": "#/$defs/themeToken"}
                },
                "diagnostics": {
                    "type": "array",
                    "items": {"$ref": "#/$defs/diagnosticDescriptor"}
                },
                "compatibility_profiles": {
                    "type": "array",
                    "items": {"type": "string", "minLength": 1}
                },
                "extraction_modes": {
                    "type": "array",
                    "items": {"enum": ["text", "static", "ast", "hybrid"]}
                },
                "browser_target": {
                    "enum": ["modern", "evergreen", "safari-15", "legacy"]
                }
            },
            "$defs": {
                "valueNamespace": {
                    "enum": [
                        "Raw",
                        "Spacing",
                        "Color",
                        "Width",
                        "Height",
                        "Radius",
                        "FontFamily",
                        "FontSize",
                        "LineHeight",
                        "LetterSpacing",
                        "Shadow",
                        "Duration",
                        "Ease",
                        "ZIndex",
                        "Number",
                        "Length",
                        "Percentage",
                        "Integer",
                        "Keyword"
                    ]
                },
                "arbitraryPolicy": {
                    "enum": ["Unsupported", "Allowed", "Typed"]
                },
                "utilityCategory": {
                    "enum": [
                        "Layout",
                        "FlexGrid",
                        "SpacingSizing",
                        "Typography",
                        "BackgroundBorder",
                        "Effects",
                        "TransformsTransitions",
                        "Interactivity",
                        "TablesSvg",
                        "ModernCss",
                        "Custom"
                    ]
                },
                "negativePolicy": {"enum": ["Unsupported", "Allowed"]},
                "modifierKind": {
                    "enum": [
                        "Unsupported",
                        "Numeric",
                        "Percentage",
                        "ThemeBacked",
                        "Arbitrary",
                        "UtilitySpecific"
                    ]
                },
                "stability": {
                    "enum": ["Stable", "Experimental", "Deprecated", "CompatibilityOnly"]
                },
                "valueSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["namespace", "required", "arbitrary", "allowed_values", "description"],
                    "properties": {
                        "namespace": {"$ref": "#/$defs/valueNamespace"},
                        "required": {"type": "boolean"},
                        "arbitrary": {"$ref": "#/$defs/arbitraryPolicy"},
                        "allowed_values": {"type": "array", "items": {"type": "string"}},
                        "description": {"type": "string"}
                    }
                },
                "modifierSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "supported",
                        "required",
                        "namespace",
                        "kind",
                        "arbitrary",
                        "description"
                    ],
                    "properties": {
                        "supported": {"type": "boolean"},
                        "required": {"type": "boolean"},
                        "namespace": {"$ref": "#/$defs/valueNamespace"},
                        "kind": {"$ref": "#/$defs/modifierKind"},
                        "arbitrary": {"$ref": "#/$defs/arbitraryPolicy"},
                        "description": {"type": "string"}
                    }
                },
                "utilityExample": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["candidate", "description"],
                    "properties": {
                        "candidate": {"type": "string"},
                        "description": {"type": "string"}
                    }
                },
                "utilityDescriptor": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "id",
                        "names",
                        "category",
                        "description",
                        "value_schema",
                        "modifier_schema",
                        "negative_policy",
                        "arbitrary_policy",
                        "theme_namespaces",
                        "emitted_properties",
                        "dependencies",
                        "ordering_group",
                        "examples",
                        "docs_key",
                        "stability"
                    ],
                    "properties": {
                        "id": {"type": "string"},
                        "names": {"type": "array", "items": {"type": "string"}},
                        "category": {"$ref": "#/$defs/utilityCategory"},
                        "description": {"type": "string"},
                        "value_schema": {"$ref": "#/$defs/valueSchema"},
                        "modifier_schema": {"$ref": "#/$defs/modifierSchema"},
                        "negative_policy": {"$ref": "#/$defs/negativePolicy"},
                        "arbitrary_policy": {"$ref": "#/$defs/arbitraryPolicy"},
                        "theme_namespaces": {"type": "array", "items": {"type": "string"}},
                        "emitted_properties": {
                            "type": "array",
                            "items": {"type": "string"}
                        },
                        "dependencies": {"type": "array", "items": {"type": "string"}},
                        "ordering_group": {"type": "integer", "minimum": 0},
                        "examples": {
                            "type": "array",
                            "items": {"$ref": "#/$defs/utilityExample"}
                        },
                        "docs_key": {"type": "string"},
                        "stability": {"$ref": "#/$defs/stability"}
                    }
                },
                "variantCategory": {"enum": ["Pseudo", "Selector", "AtRule"]},
                "variantDescriptor": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "id",
                        "names",
                        "description",
                        "composable",
                        "ordering",
                        "allowed_nesting",
                        "compatibility_profile",
                        "examples",
                        "category"
                    ],
                    "properties": {
                        "id": {"type": "string"},
                        "names": {"type": "array", "items": {"type": "string"}},
                        "description": {"type": "string"},
                        "composable": {"type": "boolean"},
                        "ordering": {"type": "integer", "minimum": 0},
                        "allowed_nesting": {"type": "array", "items": {"type": "string"}},
                        "compatibility_profile": {"type": "string"},
                        "examples": {"type": "array", "items": {"type": "string"}},
                        "category": {"$ref": "#/$defs/variantCategory"}
                    }
                },
                "themeToken": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["namespace", "key", "value"],
                    "properties": {
                        "namespace": {"type": "string"},
                        "key": {"type": "string"},
                        "value": {"type": "string"}
                    }
                },
                "diagnosticDescriptor": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["code", "severity", "explanation"],
                    "properties": {
                        "code": {"type": "string"},
                        "severity": {"enum": ["error", "warning", "note", "help"]},
                        "explanation": {"type": "string"}
                    }
                }
            }
        });
        let reference = reference_markdown(&self.capability_manifest());
        let compact = llm_reference(&self.capability_manifest(), false);
        let full = llm_reference(&self.capability_manifest(), true);
        let compatibility = compatibility_report_json(&self.capability_manifest());
        GeneratedArtifacts {
            capabilities_json: manifest,
            schema_json: serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_owned()),
            reference_markdown: reference,
            llms_txt: compact,
            llms_full_txt: full,
            compatibility_report_json: compatibility,
        }
    }

    fn remove_candidate_reference(&mut self, raw: &str, source_id: &SourceId) {
        let mut remove_candidate = false;
        if let Some(source_ids) = self.candidate_sources.get_mut(raw) {
            source_ids.remove(source_id);
            remove_candidate = source_ids.is_empty();
        }
        if remove_candidate {
            self.candidate_sources.remove(raw);
            let removed_rules =
                self.candidate_cache.remove(raw).map_or(0, |entry| entry.rules.len());
            self.pending_stats.rules_removed += removed_rules;
        }
    }
}

fn collect_animation_names(rule: &CssRule, names: &mut BTreeSet<String>) {
    if let Some(declarations) = rule.declarations() {
        for declaration in declarations {
            if !matches!(declaration.property(), "animation" | "animation-name") {
                continue;
            }
            // Built-in animation names are plain identifiers. Timing functions,
            // strings containing whitespace, and var() arguments are single components.
            for component in top_level_css_items(declaration.value(), |byte| {
                byte == b',' || byte.is_ascii_whitespace()
            }) {
                let name = component
                    .strip_prefix('"')
                    .and_then(|name| name.strip_suffix('"'))
                    .or_else(|| {
                        component.strip_prefix('\'').and_then(|name| name.strip_suffix('\''))
                    })
                    .unwrap_or(component);
                if matches!(name, "spin" | "ping" | "pulse" | "bounce") {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    if let Some(children) = rule.children() {
        for child in children {
            collect_animation_names(child, names);
        }
    }
}

fn animation_keyframe_rules(names: &BTreeSet<String>) -> Vec<CssRule> {
    names
        .iter()
        .map(|name| {
            let frames = match name.as_str() {
                "spin" => vec![("to", vec![("transform", "rotate(360deg)")])],
                "ping" => vec![("75%, 100%", vec![("transform", "scale(2)"), ("opacity", "0")])],
                "pulse" => vec![("50%", vec![("opacity", ".5")])],
                "bounce" => vec![
                    (
                        "0%, 100%",
                        vec![
                            ("transform", "translateY(-25%)"),
                            ("animation-timing-function", "cubic-bezier(0.8, 0, 1, 1)"),
                        ],
                    ),
                    (
                        "50%",
                        vec![
                            ("transform", "none"),
                            ("animation-timing-function", "cubic-bezier(0, 0, 0.2, 1)"),
                        ],
                    ),
                ],
                _ => unreachable!("only built-in animation names are collected"),
            };
            let children = frames
                .into_iter()
                .map(|(selector, declarations)| {
                    CssRule::style(
                        OrderKey::new(0, 0, 210, 0),
                        selector,
                        declarations
                            .into_iter()
                            .map(|(property, value)| CssDeclaration::new(property, value))
                            .collect(),
                    )
                })
                .collect();
            CssRule::at_rule(OrderKey::new(0, 0, 210, 0), "keyframes", name, children)
        })
        .collect()
}

fn rule_uses_filter_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            declaration
                .dependencies()
                .iter()
                .any(|dependency| is_filter_custom_property(&dependency.name))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_filter_custom_properties))
}

fn rule_uses_transform_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            declaration
                .dependencies()
                .iter()
                .any(|dependency| is_transform_custom_property(&dependency.name))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_transform_custom_properties))
}

fn rule_uses_ring_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            is_ring_custom_property(declaration.property())
                || declaration
                    .dependencies()
                    .iter()
                    .any(|dependency| is_ring_custom_property(&dependency.name))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_ring_custom_properties))
}

fn rule_uses_reverse_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            is_reverse_custom_property(declaration.property())
                || declaration
                    .dependencies()
                    .iter()
                    .any(|dependency| is_reverse_custom_property(&dependency.name))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_reverse_custom_properties))
}

fn is_reverse_custom_property(name: &str) -> bool {
    matches!(
        name,
        "--tw-space-x-reverse"
            | "--tw-space-y-reverse"
            | "--tw-divide-x-reverse"
            | "--tw-divide-y-reverse"
    )
}

fn rule_uses_contain_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            declaration.property().starts_with("--tw-contain")
                || declaration
                    .dependencies()
                    .iter()
                    .any(|dependency| dependency.name.starts_with("--tw-contain"))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_contain_custom_properties))
}

fn rule_uses_mask_custom_properties(rule: &CssRule) -> bool {
    rule.declarations().is_some_and(|declarations| {
        declarations.iter().any(|declaration| {
            declaration.property().starts_with("--tw-mask")
                || declaration
                    .dependencies()
                    .iter()
                    .any(|dependency| dependency.name.starts_with("--tw-mask"))
        })
    }) || rule
        .children()
        .is_some_and(|children| children.iter().any(rule_uses_mask_custom_properties))
}

fn is_ring_custom_property(name: &str) -> bool {
    matches!(
        name,
        "--tw-ring-inset"
            | "--tw-ring-offset-width"
            | "--tw-ring-offset-color"
            | "--tw-ring-width"
            | "--tw-ring-color"
            | "--tw-inset-ring-width"
            | "--tw-inset-ring-color"
            | "--tw-shadow-color"
            | "--tw-inset-shadow"
            | "--tw-inset-shadow-colored"
            | "--tw-inset-shadow-color"
            | "--tw-text-shadow"
            | "--tw-text-shadow-colored"
            | "--tw-text-shadow-color"
            | "--tw-shadow"
            | "--tw-shadow-colored"
    )
}

fn is_transform_custom_property(name: &str) -> bool {
    matches!(
        name,
        "--tw-translate-x"
            | "--tw-translate-y"
            | "--tw-translate-z"
            | "--tw-rotate-x"
            | "--tw-rotate-y"
            | "--tw-rotate-z"
            | "--tw-skew-x"
            | "--tw-skew-y"
            | "--tw-scale-x"
            | "--tw-scale-y"
            | "--tw-scale-z"
    )
}

fn is_filter_custom_property(name: &str) -> bool {
    let name = name.strip_prefix("--tw-").unwrap_or(name);
    let name = name.strip_prefix("backdrop-").unwrap_or(name);
    matches!(
        name,
        "blur"
            | "brightness"
            | "contrast"
            | "drop-shadow"
            | "grayscale"
            | "hue-rotate"
            | "invert"
            | "opacity"
            | "saturate"
            | "sepia"
    )
}

/// Builds the low-precedence reset rule for composable custom properties.
///
/// Hosts that compose utilities outside normal candidate scanning can use this rule to keep
/// composable variables from inheriting into unrelated descendants.
#[must_use]
pub fn composable_custom_property_reset_rule(
    filters: bool,
    transforms: bool,
    rings: bool,
) -> CssRule {
    composable_custom_property_reset_rule_with_masks(filters, transforms, rings, false)
}

/// Builds the low-precedence reset rule for composable custom properties, including masks.
#[must_use]
pub fn composable_custom_property_reset_rule_with_masks(
    filters: bool,
    transforms: bool,
    rings: bool,
    masks: bool,
) -> CssRule {
    composable_custom_property_reset_rule_with_layout(filters, transforms, rings, masks, false)
}

/// Builds the low-precedence reset rule for composable custom properties, including layout reversal.
#[must_use]
pub fn composable_custom_property_reset_rule_with_layout(
    filters: bool,
    transforms: bool,
    rings: bool,
    masks: bool,
    layout_reverse: bool,
) -> CssRule {
    composable_custom_property_reset_rule_with_contain(
        filters,
        transforms,
        rings,
        masks,
        layout_reverse,
        false,
    )
}

/// Builds the low-precedence reset rule for composable custom properties, including containment.
#[must_use]
pub fn composable_custom_property_reset_rule_with_contain(
    filters: bool,
    transforms: bool,
    rings: bool,
    masks: bool,
    layout_reverse: bool,
    contain: bool,
) -> CssRule {
    let reset = composable_custom_property_reset_style(
        filters,
        transforms,
        rings,
        masks,
        layout_reverse,
        contain,
    );
    CssRule::at_rule(OrderKey::new(0, 0, 0, 0), "layer", COMPOSABLE_RESET_LAYER, vec![reset])
}

/// Builds the inner reset style for hosts that scope selectors without defining a global layer.
/// Apply the same selector scope as the utility rules and emit this style before those rules.
#[must_use]
pub fn composable_custom_property_reset_style(
    filters: bool,
    transforms: bool,
    rings: bool,
    masks: bool,
    layout_reverse: bool,
    contain: bool,
) -> CssRule {
    let mut declarations = Vec::new();
    if contain {
        declarations.extend(
            [
                "--tw-contain-size",
                "--tw-contain-layout",
                "--tw-contain-paint",
                "--tw-contain-style",
            ]
            .into_iter()
            .map(|property| CssDeclaration::new(property, " ")),
        );
    }
    if filters {
        declarations.extend(
            [
                "--tw-blur",
                "--tw-brightness",
                "--tw-contrast",
                "--tw-drop-shadow",
                "--tw-grayscale",
                "--tw-hue-rotate",
                "--tw-invert",
                "--tw-saturate",
                "--tw-sepia",
                "--tw-backdrop-blur",
                "--tw-backdrop-brightness",
                "--tw-backdrop-contrast",
                "--tw-backdrop-grayscale",
                "--tw-backdrop-hue-rotate",
                "--tw-backdrop-invert",
                "--tw-backdrop-opacity",
                "--tw-backdrop-saturate",
                "--tw-backdrop-sepia",
            ]
            .into_iter()
            .map(|property| CssDeclaration::new(property, " ")),
        );
    }
    if transforms {
        declarations.extend(
            [
                ("--tw-translate-x", "0"),
                ("--tw-translate-y", "0"),
                ("--tw-translate-z", "0"),
                ("--tw-rotate-x", "0deg"),
                ("--tw-rotate-y", "0deg"),
                ("--tw-rotate-z", "0deg"),
                ("--tw-skew-x", "0deg"),
                ("--tw-skew-y", "0deg"),
                ("--tw-scale-x", "1"),
                ("--tw-scale-y", "1"),
                ("--tw-scale-z", "1"),
            ]
            .into_iter()
            .map(|(property, value)| CssDeclaration::new(property, value)),
        );
    }
    if rings {
        declarations.push(CssDeclaration::new("--tw-ring-inset", " "));
        declarations.extend(
            [
                ("--tw-ring-offset-width", "0px"),
                ("--tw-ring-offset-color", "#fff"),
                ("--tw-ring-width", "0px"),
                ("--tw-ring-color", "rgb(59 130 246 / 0.5)"),
                ("--tw-inset-ring-width", "0px"),
                ("--tw-inset-ring-color", "currentColor"),
                ("--tw-shadow-color", " "),
                ("--tw-inset-shadow-color", " "),
                ("--tw-text-shadow-color", " "),
                ("--tw-inset-shadow", "0 0 #0000"),
                ("--tw-inset-shadow-colored", "0 0 #0000"),
                ("--tw-text-shadow", "0 0 #0000"),
                ("--tw-text-shadow-colored", "0 0 #0000"),
                ("--tw-shadow", "0 0 #0000"),
                ("--tw-shadow-colored", "0 0 #0000"),
            ]
            .into_iter()
            .map(|(property, value)| CssDeclaration::new(property, value)),
        );
    }
    if layout_reverse {
        declarations.extend(
            [
                "--tw-space-x-reverse",
                "--tw-space-y-reverse",
                "--tw-divide-x-reverse",
                "--tw-divide-y-reverse",
            ]
            .into_iter()
            .map(|property| CssDeclaration::new(property, "0")),
        );
    }
    if masks {
        declarations.extend(
            [
                ("--tw-mask-linear", "linear-gradient(transparent,transparent)"),
                ("--tw-mask-radial", "linear-gradient(transparent,transparent)"),
                ("--tw-mask-conic", "linear-gradient(transparent,transparent)"),
                ("--tw-mask-composite", "initial"),
                ("--tw-mask-composite-layers", "initial"),
                ("--tw-mask-linear-composite", "initial"),
                ("--tw-mask-radial-composite", "initial"),
                ("--tw-mask-conic-composite", "initial"),
                ("--tw-mask-linear-stops", "var(--tw-mask-linear-position), black 0%, transparent 100%"),
                ("--tw-mask-linear-position", "0deg"),
                ("--tw-mask-linear-from-position", "0%"),
                ("--tw-mask-linear-to-position", "100%"),
                ("--tw-mask-linear-from-color", "black"),
                ("--tw-mask-linear-to-color", "transparent"),
                ("--tw-mask-radial-stops", "var(--tw-mask-radial-shape, ) var(--tw-mask-radial-size) at var(--tw-mask-radial-position), black 0%, transparent 100%"),
                ("--tw-mask-radial-from-position", "0%"),
                ("--tw-mask-radial-to-position", "100%"),
                ("--tw-mask-radial-from-color", "black"),
                ("--tw-mask-radial-to-color", "transparent"),
                ("--tw-mask-radial-shape", " "),
                ("--tw-mask-radial-size", "farthest-corner"),
                ("--tw-mask-radial-position", "center"),
                ("--tw-mask-conic-stops", "from var(--tw-mask-conic-position), black 0%, transparent 100%"),
                ("--tw-mask-conic-position", "0deg"),
                ("--tw-mask-conic-from-position", "0%"),
                ("--tw-mask-conic-to-position", "100%"),
                ("--tw-mask-conic-from-color", "black"),
                ("--tw-mask-conic-to-color", "transparent"),
            ]
            .into_iter()
            .map(|(property, value)| CssDeclaration::new(property, value)),
        );
        for edge in ["left", "right", "bottom", "top"] {
            declarations.push(CssDeclaration::new(
                format!("--tw-mask-{edge}"),
                "linear-gradient(transparent,transparent)",
            ));
            declarations
                .push(CssDeclaration::new(format!("--tw-mask-{edge}-composite"), "initial"));
            for (stop, position, color) in [("from", "0%", "black"), ("to", "100%", "transparent")]
            {
                declarations.push(CssDeclaration::new(
                    format!("--tw-mask-{edge}-{stop}-position"),
                    position,
                ));
                declarations
                    .push(CssDeclaration::new(format!("--tw-mask-{edge}-{stop}-color"), color));
            }
        }
    }
    CssRule::style(OrderKey::new(0, 0, 0, 0), "*, ::before, ::after", declarations)
}

fn source_size_error(error: SourceSizeError) -> CompilerError {
    CompilerError::SourceTooLarge { length: error.length() }
}

fn container_rule_bases(base: CssRule, theme: &Theme) -> Vec<(CssRule, u16)> {
    let Some(selector) = base.selector().map(str::to_owned) else {
        return vec![(base, 0)];
    };
    let important = base
        .declarations()
        .and_then(|declarations| declarations.first())
        .is_some_and(CssDeclaration::is_important);
    let mut rules = vec![(base.clone(), 0)];
    for (index, (_, breakpoint)) in ordered_theme_breakpoints(theme)
        .into_iter()
        .filter(|(_, breakpoint)| validate_selector(breakpoint).is_ok())
        .enumerate()
    {
        let order_delta = u16::try_from(index.saturating_add(1)).unwrap_or(u16::MAX);
        let child = CssRule::style(
            base.order(),
            selector.clone(),
            vec![CssDeclaration::new("max-width", breakpoint).with_important(important)],
        );
        rules.push((
            CssRule::at_rule(
                base.order(),
                "media",
                format!("(min-width: {breakpoint})"),
                vec![child],
            ),
            order_delta,
        ));
    }
    rules
}

fn top_level_comma_items(selector: &str) -> Vec<&str> {
    top_level_css_items(selector, |byte| byte == b',')
}

fn top_level_css_items(value: &str, delimiter: impl Fn(u8) -> bool) -> Vec<&str> {
    let bytes = value.as_bytes();
    let (mut items, mut start, mut index, mut parentheses, mut brackets) =
        (Vec::new(), 0, 0, 0_u32, 0_u32);
    let mut quote = None;
    while index < bytes.len() {
        if let Some(active_quote) = quote {
            if bytes[index] == b'\\' {
                index += 2;
            } else {
                if bytes[index] == active_quote {
                    quote = None;
                }
                index += 1;
            }
            continue;
        }
        match bytes[index] {
            b'\'' | b'"' => {
                quote = Some(bytes[index]);
                index += 1;
            }
            b'\\' => {
                index += 1;
                let hex_count = bytes[index..]
                    .iter()
                    .take(6)
                    .take_while(|byte| byte.is_ascii_hexdigit())
                    .count();
                if hex_count == 0 {
                    index += 1;
                } else {
                    index += hex_count;
                    if bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
                        index += 1;
                    }
                }
            }
            b'(' if brackets == 0 => {
                parentheses += 1;
                index += 1;
            }
            b')' if parentheses > 0 => {
                parentheses -= 1;
                index += 1;
            }
            b'[' => {
                brackets += 1;
                index += 1;
            }
            b']' if brackets > 0 => {
                brackets -= 1;
                index += 1;
            }
            byte if parentheses == 0 && brackets == 0 && delimiter(byte) => {
                items.push(value[start..index].trim());
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    items.push(value[start..].trim());
    items
}

fn lower_candidate_rules(
    candidate: &windrust_syntax::CandidateAst<'_>,
    utility: ResolvedUtility,
    selector_override: Option<&str>,
    theme: &Theme,
    variants: &VariantRegistry,
    utilities: &UtilityRegistry,
) -> Result<Vec<CssRule>, windrust_variants::VariantError> {
    let utility_order = utility.order();
    let width_order = width_variant_ordering(candidate, theme, variants);
    let container_width_order = container_width_constraint_ordering(candidate, theme);
    let utility_order_key = utilities.order_key_candidate(candidate.utility().raw());
    let mut canonical_order_key;
    let order_key = if utility_order_key == candidate.utility().raw() {
        candidate.raw()
    } else {
        let trailing_important = usize::from(candidate.raw().ends_with('!'));
        let prefix_len =
            candidate.raw().len() - candidate.utility().raw().len() - trailing_important;
        canonical_order_key =
            String::with_capacity(prefix_len + utility_order_key.len() + trailing_important);
        canonical_order_key.push_str(&candidate.raw()[..prefix_len]);
        canonical_order_key.push_str(utility_order_key);
        if trailing_important == 1 {
            canonical_order_key.push('!');
        }
        canonical_order_key.as_str()
    };
    let tie_breaker = stable_hash(order_key.as_bytes());
    let builtin_container = candidate.utility().raw() == "container"
        && utility.order() == 9
        && utility.declarations().len() == 1
        && utility.declarations()[0].property() == "width"
        && utility.declarations()[0].value() == "100%";
    let utility_selector = utility.selector().to_owned();
    let base = utility.into_rule(tie_breaker);
    let base = if let Some(selector) = selector_override {
        let subject_end = selector_subject_end(&utility_selector);
        let relational_suffix = &utility_selector[subject_end..];
        let selector = if relational_suffix.is_empty() {
            selector.to_owned()
        } else {
            top_level_comma_items(selector)
                .into_iter()
                .map(|item| format!("{item}{relational_suffix}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        base.with_selector(selector).unwrap_or(base)
    } else {
        base
    };
    let bases = if builtin_container { container_rule_bases(base, theme) } else { vec![(base, 0)] };
    let variant_order = variants.order(candidate, theme);
    let mut rules = Vec::new();
    for (base, order_delta) in bases {
        let rule = apply(candidate, base, theme, variants)?;
        rules.push(
            rule.with_order(
                OrderKey::new(
                    0,
                    variant_order,
                    utility_order,
                    tie_breaker.saturating_add(u64::from(order_delta)),
                )
                .with_width_order(width_order)
                .with_container_width_order(container_width_order.clone()),
            ),
        );
    }
    Ok(rules)
}

fn compile_candidate(raw: &str, config: &CompilerConfig) -> CandidateCacheEntry {
    let diagnostic_source = SourceId::new("");
    let diagnostic_span = Span::empty(0);
    let candidate = match parse(raw) {
        Ok(candidate) => candidate,
        Err(error) => {
            return CandidateCacheEntry {
                syntax_error: Some(error),
                ..CandidateCacheEntry::default()
            };
        }
    };
    let utility = match resolve(&candidate, config.theme(), config.utilities()) {
        Ok(utility) => utility,
        Err(error) if error.kind() == UtilityErrorKind::UnknownUtility => {
            return CandidateCacheEntry::default();
        }
        // Bare dynamic families can be author-owned classes rather than mistyped utilities.
        Err(error)
            if error.kind() == UtilityErrorKind::MissingValue
                && candidate.variants().is_empty()
                && !candidate.is_important()
                && candidate.utility().value().is_none()
                && candidate.utility().modifier().is_none()
                && !candidate.utility().is_negative() =>
        {
            return CandidateCacheEntry::default();
        }
        Err(error) => {
            return CandidateCacheEntry {
                diagnostics: vec![error.to_diagnostic(diagnostic_source, diagnostic_span)],
                ..CandidateCacheEntry::default()
            };
        }
    };
    let rules = match lower_candidate_rules(
        &candidate,
        utility,
        None,
        config.theme(),
        config.variants(),
        config.utilities(),
    ) {
        Ok(rules) => rules,
        Err(error) => {
            return CandidateCacheEntry {
                diagnostics: vec![error.to_diagnostic(diagnostic_source, diagnostic_span)],
                ..CandidateCacheEntry::default()
            };
        }
    };
    let mut diagnostics = Vec::new();
    for rule in &rules {
        extend_browser_diagnostics(
            &mut diagnostics,
            &rule.browser_support(config.browser_target()),
        );
    }
    CandidateCacheEntry { rules, diagnostics, ..CandidateCacheEntry::default() }
}

fn extend_browser_diagnostics(diagnostics: &mut Vec<Diagnostic>, report: &BrowserSupportReport) {
    for diagnostic in browser_diagnostics(report) {
        if !diagnostics.contains(&diagnostic) {
            diagnostics.push(diagnostic);
        }
    }
}

fn browser_diagnostics(report: &BrowserSupportReport) -> Vec<Diagnostic> {
    report
        .unsupported
        .iter()
        .map(|feature| {
            Diagnostic::new(
                Severity::Warning,
                DiagnosticCode::new("browser.unsupported-feature"),
                format!(
                    "browser target `{}` does not guarantee support for `{}`",
                    report.target.as_str(),
                    feature.as_str()
                ),
            )
            .with_help("select a modern target or provide a compatibility fallback")
            .with_explanation(
                "The candidate remains valid, but the configured browser target may ignore part of the generated CSS.",
            )
        })
        .collect()
}

type CompositionSelectorProblem = (&'static str, &'static str);

fn composition_selector_problem(selector: &str) -> Option<CompositionSelectorProblem> {
    if selector.trim().is_empty() {
        return Some(("an empty selector", "add @apply inside a style rule with a selector"));
    }
    if validate_selector(selector).is_err() {
        return Some(("an unsafe selector", "use a valid CSS style-rule selector"));
    }
    None
}

fn invalid_composition_selector(
    raw: &str,
    (reason, help): CompositionSelectorProblem,
    source: &SourceId,
    span: Span,
) -> Diagnostic {
    apply_diagnostic(
        "apply.invalid-selector",
        format!("cannot compose `{raw}` into {reason}"),
        source.clone(),
        span,
        Some(help),
    )
}

#[allow(clippy::result_large_err)]
fn validate_composition_selector(
    raw: &str,
    selector: &str,
    source: &SourceId,
    span: Span,
) -> Result<(), Diagnostic> {
    match composition_selector_problem(selector) {
        Some(problem) => Err(invalid_composition_selector(raw, problem, source, span)),
        None => Ok(()),
    }
}

fn apply_diagnostic(
    code: &'static str,
    message: impl Into<String>,
    source: SourceId,
    span: Span,
    help: Option<&str>,
) -> Diagnostic {
    let diagnostic = Diagnostic::error(DiagnosticCode::new(code), message)
        .with_source(source)
        .with_span(span)
        .with_explanation("The explicit composition request could not be lowered safely.");
    help.map_or(diagnostic.clone(), |help| diagnostic.with_help(help))
}

fn class_list_candidates(source: &str) -> Vec<CandidateInput> {
    let mut candidates = Vec::new();
    let mut cursor = 0;
    while cursor < source.len() {
        while cursor < source.len() {
            let character = source[cursor..].chars().next().expect("cursor is a UTF-8 boundary");
            if !character.is_whitespace() {
                break;
            }
            cursor += character.len_utf8();
        }
        if cursor == source.len() {
            break;
        }
        let start = cursor;
        cursor = class_list_token_end(source, cursor);
        if let (Ok(start_u32), Ok(end_u32), Some(raw)) =
            (u32::try_from(start), u32::try_from(cursor), source.get(start..cursor))
        {
            if let Some(span) = Span::new(start_u32, end_u32) {
                candidates.push(CandidateInput::new(raw, span));
            }
        }
    }
    candidates
}

fn class_list_token_end(source: &str, start: usize) -> usize {
    let mut cursor = start;
    let mut bracket_depth = 0_u32;
    let mut escaped = false;
    let mut quote = None;
    while cursor < source.len() {
        let character = source[cursor..].chars().next().expect("cursor is a UTF-8 boundary");
        if escaped {
            escaped = false;
            cursor += character.len_utf8();
            continue;
        }
        if character == '\\' {
            escaped = true;
            cursor += character.len_utf8();
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            cursor += character.len_utf8();
            continue;
        }
        if bracket_depth > 0 {
            match character {
                '[' => bracket_depth = bracket_depth.saturating_add(1),
                ']' => bracket_depth = bracket_depth.saturating_sub(1),
                '\'' | '"' => quote = Some(character),
                _ => {}
            }
            cursor += character.len_utf8();
            continue;
        }
        if character.is_whitespace() {
            break;
        }
        if character == '[' {
            bracket_depth = 1;
        }
        cursor += character.len_utf8();
    }
    cursor
}

fn candidate_syntax_diagnostic(
    error: &ParseError,
    source_id: &SourceId,
    span: Span,
    class: &str,
    source: Option<&SourceInput>,
) -> Diagnostic {
    let original =
        source.and_then(|source| source.content().get(span.start() as usize..span.end() as usize));
    if let Some(original) = original.filter(|original| *original != class) {
        let decoded = decode_html_attribute(original);
        let offset = error.offset().min(class.len());
        let mapped = decoded
            .source_range(offset..offset)
            .and_then(|range| u32::try_from(range.start).ok())
            .map_or(span, |relative| Span::empty(span.start() + relative));
        return error.to_diagnostic_at_source_span(source_id.clone(), mapped);
    }
    error.to_diagnostic(source_id.clone(), span)
}

fn validate_candidate(
    source: &SourceInput,
    candidate: &CandidateInput,
) -> Result<(), CompilerError> {
    let start = usize::try_from(candidate.span.start()).unwrap_or(usize::MAX);
    let end = usize::try_from(candidate.span.end()).unwrap_or(usize::MAX);
    let matches_source = source.content().get(start..end) == Some(candidate.raw.as_str());
    if matches_source {
        Ok(())
    } else {
        Err(CompilerError::InvalidCandidateSpan {
            raw: candidate.raw.clone(),
            span: candidate.span,
        })
    }
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn stable_hash_with_seed(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn stable_hash_text(seed: u64, value: &str) -> u64 {
    let hash =
        stable_hash_with_seed(seed, &u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes());
    stable_hash_with_seed(hash, value.as_bytes())
}

fn diagnostic_to_explain(diagnostic: &Diagnostic) -> ExplainDiagnostic {
    ExplainDiagnostic {
        severity: severity_name(diagnostic.severity()).to_owned(),
        code: diagnostic.code().to_string(),
        message: diagnostic.message().to_owned(),
        span: diagnostic.span(),
        help: diagnostic.help().map(str::to_owned),
        explanation: diagnostic.explanation().map(str::to_owned),
        suggestions: diagnostic
            .suggestions()
            .iter()
            .map(|suggestion| ExplainSuggestion {
                candidate: suggestion.replacement.clone(),
                score: 0,
                reason: suggestion.description.clone(),
            })
            .collect(),
    }
}

fn value_provenance(
    candidate: &windrust_syntax::CandidateAst<'_>,
    value: windrust_syntax::ValueAst<'_>,
    config: &CompilerConfig,
) -> ProvenanceEntry {
    let utility = candidate.utility();
    let descriptor_name = if utility.raw() != utility.family()
        && config.utilities().descriptor(utility.raw()).is_some()
    {
        utility.raw()
    } else {
        utility.family()
    };
    let namespace = config
        .utilities()
        .descriptor(descriptor_name)
        .and_then(|descriptor| descriptor.theme_namespaces.into_iter().next());
    if let (Some(namespace), windrust_syntax::ValueAst::Named(key)) = (namespace, value) {
        if let Some(resolved) = config.theme().token(&namespace, key) {
            return ProvenanceEntry {
                kind: "theme".to_owned(),
                key: format!("{namespace}:{key}"),
                detail: Some(format!("resolved to {resolved}")),
            };
        }
    }
    ProvenanceEntry {
        kind: "value".to_owned(),
        key: value.content().to_owned(),
        detail: value.type_hint().map(|hint| format!("typed as {hint}")),
    }
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
        Severity::Help => "help",
    }
}

fn candidate_alternatives(
    input: &str,
    candidates: Vec<&str>,
    reason: &str,
) -> Vec<ExplainSuggestion> {
    let mut alternatives = candidates
        .into_iter()
        .map(|candidate| ExplainSuggestion {
            candidate: candidate.to_owned(),
            score: edit_distance(input, candidate),
            reason: reason.to_owned(),
        })
        .collect::<Vec<_>>();
    alternatives.sort_by(|left, right| {
        left.score.cmp(&right.score).then_with(|| left.candidate.cmp(&right.candidate))
    });
    alternatives.truncate(8);
    alternatives
}

fn theme_alternatives(
    candidate: &windrust_syntax::CandidateAst<'_>,
    config: &CompilerConfig,
) -> Vec<ExplainSuggestion> {
    let utility = candidate.utility();
    let descriptor_name = if utility.raw() != utility.family()
        && config.utilities().descriptor(utility.raw()).is_some()
    {
        utility.raw()
    } else {
        utility.family()
    };
    let Some(namespace) = config
        .utilities()
        .descriptor(descriptor_name)
        .and_then(|descriptor| descriptor.theme_namespaces.into_iter().next())
    else {
        return Vec::new();
    };
    let Some(tokens) = config.theme().namespace(&namespace) else {
        return Vec::new();
    };
    let value = utility.value().map(|value| value.content()).unwrap_or_default();
    let prefix = utility.family().to_owned();
    tokens
        .keys()
        .map(|key| ExplainSuggestion {
            candidate: format!("{prefix}-{key}"),
            score: edit_distance(value, key),
            reason: format!("known {namespace} theme value"),
        })
        .collect()
}

fn edit_distance(left: &str, right: &str) -> u32 {
    let right = right.chars().collect::<Vec<_>>();
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    for (row, left_character) in left.chars().enumerate() {
        let mut current = vec![row + 1; right.len() + 1];
        for (column, right_character) in right.iter().enumerate() {
            current[column + 1] = if left_character == *right_character {
                previous[column]
            } else {
                1 + previous[column].min(previous[column + 1]).min(current[column])
            };
        }
        previous = current;
    }
    u32::try_from(*previous.last().unwrap_or(&usize::MAX)).unwrap_or(u32::MAX)
}

fn diagnostic_catalog() -> Vec<DiagnosticDescriptor> {
    [
        ("syntax.empty-candidate", "error", "The candidate is empty."),
        ("syntax.empty-variant", "error", "A variant segment is empty."),
        ("syntax.empty-utility", "error", "The utility segment is empty."),
        ("syntax.missing-name", "error", "A utility or variant name is missing."),
        ("syntax.missing-value", "error", "The utility value is missing."),
        ("syntax.unterminated-arbitrary-value", "error", "An arbitrary bracket is not closed."),
        ("syntax.empty-arbitrary-value", "error", "An arbitrary value is empty."),
        (
            "syntax.unexpected-trailing-characters",
            "error",
            "Characters follow a complete arbitrary value.",
        ),
        (
            "syntax.invalid-arbitrary-property",
            "error",
            "An arbitrary property lacks a property/value separator.",
        ),
        (
            "syntax.invalid-custom-property",
            "error",
            "A parenthesized value is not a valid custom-property reference.",
        ),
        ("syntax.invalid-utf8", "error", "Candidate bytes are not valid UTF-8."),
        ("utility.unknown", "error", "No registered utility matches the candidate."),
        ("utility.missing-value", "error", "The utility requires a value."),
        ("utility.unknown-theme-value", "error", "The value is absent from the active theme."),
        (
            "utility.invalid-arbitrary-value",
            "error",
            "The arbitrary CSS value is unsafe or malformed.",
        ),
        ("utility.unsupported-negative", "error", "The utility does not support negative values."),
        ("utility.invalid-value", "error", "The value is not accepted by the utility."),
        ("utility.unexpected-value", "error", "The utility does not accept a value."),
        ("utility.invalid-declaration", "error", "The generated declaration is unsafe."),
        ("utility.unsupported-modifier", "error", "The utility does not support this modifier."),
        ("utility.invalid-modifier", "error", "The modifier has an invalid value."),
        ("variant.unknown", "error", "No registered variant matches the candidate."),
        ("variant.invalid-value", "error", "The variant value is invalid."),
        ("variant.unsafe-selector", "error", "The selector or at-rule is unsafe."),
        (
            "browser.unsupported-feature",
            "warning",
            "The configured browser target may not support a generated CSS feature.",
        ),
    ]
    .into_iter()
    .map(|(code, severity, explanation)| DiagnosticDescriptor {
        code: code.to_owned(),
        severity: severity.to_owned(),
        explanation: explanation.to_owned(),
    })
    .collect()
}

fn reference_markdown(manifest: &CapabilityManifest) -> String {
    let mut output = String::from("# WindRust generated reference\n\n");
    output.push_str(&format!("- Grammar version: `{}`\n", manifest.grammar_version));
    output.push_str(&format!("- Active preset: `{}`\n", manifest.active_preset));
    output.push_str(&format!("- Browser target: `{}`\n", manifest.browser_target));
    output.push_str(&format!("- Compiler version: `{}`\n\n", manifest.compiler_version));
    output.push_str("## Utilities\n\n");
    for utility in &manifest.utilities {
        output.push_str(&format!("- `{}` — {}\n", utility.names.join("`, `"), utility.description));
    }
    output.push_str("\n## Variants\n\n");
    for variant in &manifest.variants {
        output.push_str(&format!("- `{}` — {}\n", variant.names.join("`, `"), variant.description));
    }
    output
}

fn llm_reference(manifest: &CapabilityManifest, full: bool) -> String {
    let mut output = String::from("WindRust candidate language\n");
    output.push_str(&format!(
        "grammar=v{}; preset={}; syntax=[important] [variant:] utility[-value][/modifier]\n",
        manifest.grammar_version, manifest.active_preset
    ));
    output.push_str(&format!(
        "browser-target={}; unsupported features are reported, not silently lowered\n",
        manifest.browser_target
    ));
    output.push_str("native-important=trailing !; arbitrary=[...]; arbitrary-property=[property:value]; arbitrary-at-rule=[@name(prelude)]\n");
    output.push_str("utilities:\n");
    for utility in &manifest.utilities {
        output.push_str(&format!(
            "- {}: {}; value={}; allowed={:?}; negative={:?}; arbitrary={:?}; modifier={:?}; dependencies={:?}\n",
            utility.names.join(","),
            utility.description,
            utility.value_schema.namespace.as_str(),
            utility.value_schema.allowed_values,
            utility.negative_policy,
            utility.arbitrary_policy,
            utility.modifier_schema.kind,
            utility.dependencies,
        ));
    }
    output.push_str("variants:\n");
    for variant in &manifest.variants {
        output.push_str(&format!(
            "- {}: {}; category={:?}\n",
            variant.names.join(","),
            variant.description,
            variant.category
        ));
    }
    if full {
        output.push_str("diagnostic-codes:\n");
        for diagnostic in &manifest.diagnostics {
            output.push_str(&format!("- {}: {}\n", diagnostic.code, diagnostic.explanation));
        }
        output.push_str("theme-tokens:\n");
        for token in &manifest.theme {
            output.push_str(&format!("- {}:{} = {}\n", token.namespace, token.key, token.value));
        }
    }
    output
}

fn compatibility_report_json(manifest: &CapabilityManifest) -> String {
    let report = serde_json::json!({
        "schema_version": 1,
        "profiles": manifest.compatibility_profiles,
        "native_utility_count": manifest.utilities.len(),
        "native_variant_count": manifest.variants.len(),
        "active_preset": manifest.active_preset,
        "browser_target": manifest.browser_target,
        "claims": [],
        "status": "scoped-fixtures-required-for-compatibility-claims"
    });
    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use windrust_css_ir::{BrowserTarget, CssSerializationMode};
    use windrust_span::SourceId;
    use windrust_utilities::{UtilityDefinition, UtilityRegistry};

    use windrust_span::Span;

    use super::{
        ApplyCandidate, CandidateInput, Compiler, CompilerConfig, CompilerError, CompositionInput,
        ExplainRequest, SourceInput,
    };

    #[test]
    fn adapter_budget_is_atomic_and_counts_utf8_candidates_and_paths() {
        use super::{AdapterSourceBudget, AdapterUpdateError, ADAPTER_CANDIDATE_OVERHEAD};
        let mut budget = AdapterSourceBudget::default();
        let mut compiler = Compiler::default();
        let id = SourceId::new("é");
        let source = SourceInput::new(id.clone(), "é p-4").with_path("文件");
        let candidate = CandidateInput::new("p-4", Span::new(3, 6).unwrap());
        budget.update_with_limits(&mut compiler, source, Some(vec![candidate]), 2, 100).unwrap();
        let expected = "é".len() + "文件".len() + "é p-4".len() + 3 + ADAPTER_CANDIDATE_OVERHEAD;
        assert_eq!(budget.bytes, expected);
        assert!(compiler.build().css().contains(".p-4{"));

        let invalid = CandidateInput::new("p-8", Span::new(0, 3).unwrap());
        let error = budget
            .update_with_limits(
                &mut compiler,
                SourceInput::new(id.clone(), "p-4"),
                Some(vec![invalid]),
                2,
                100,
            )
            .unwrap_err();
        assert!(matches!(
            error,
            AdapterUpdateError::Compiler(CompilerError::InvalidCandidateSpan { .. })
        ));
        assert_eq!(budget.bytes, expected);
        assert!(compiler.build().css().contains(".p-4{"));

        assert!(matches!(
            budget.update_with_limits(
                &mut compiler,
                SourceInput::new(id.clone(), "x".repeat(101)),
                None,
                2,
                100
            ),
            Err(AdapterUpdateError::TooManyBytes)
        ));
        assert_eq!(budget.bytes, expected);
        assert!(compiler.build().css().contains(".p-4{"));
        budget
            .update_with_limits(&mut compiler, SourceInput::new(id.clone(), "m-2"), None, 2, 100)
            .unwrap();
        assert_eq!(budget.bytes, "é".len() + "m-2".len());
        assert!(!compiler.build().css().contains(".p-4{"));
        assert!(budget.remove(&mut compiler, &id));
        assert_eq!(budget.bytes, 0);
        assert!(!budget.remove(&mut compiler, &id));
    }

    #[test]
    fn compiler_fingerprint_includes_order_alias_targets() {
        let mut utilities = windrust_utilities::UtilityRegistry::new();
        utilities.register_order_alias("p-4", "m-4");
        let first = CompilerConfig::new().with_utility_registry(utilities.clone()).fingerprint();
        utilities.register_order_alias("p-4", "m-5");
        let second = CompilerConfig::new().with_utility_registry(utilities).fingerprint();
        assert_ne!(first, second);
    }

    #[test]
    fn unchanged_text_updates_only_rescan_when_switching_from_explicit_candidates() {
        use windrust_scanner::ExtractionMode;

        let mut compiler = Compiler::new(CompilerConfig::new());
        let id = SourceId::new("fixture");
        let source = SourceInput::new(id.clone(), "p-4 flex");
        compiler.update_source(source.clone()).unwrap();
        let original = compiler.candidate_origins(&id).to_vec();
        assert_eq!(original.len(), 2);
        assert!(original.iter().all(|origin| origin.extraction_mode == ExtractionMode::Text));
        let _ = compiler.build();
        compiler.update_source(source.clone()).unwrap();
        assert_eq!(compiler.candidate_origins(&id), original);
        assert_eq!(compiler.build().stats().sources_scanned(), 0);
        compiler
            .update_source_with_candidates(
                source.clone(),
                [CandidateInput::new("p-4", Span::new(0, 3).unwrap())
                    .with_extraction_mode(ExtractionMode::Ast)],
            )
            .unwrap();
        assert_eq!(compiler.candidate_origins(&id)[0].extraction_mode, ExtractionMode::Ast);
        assert!(!compiler.build().css().contains(".flex{"));
        compiler.update_source(source).unwrap();
        assert_eq!(compiler.candidate_origins(&id), original);
        assert!(compiler.build().css().contains(".flex{"));
    }

    #[test]
    fn adapter_budget_automatic_update_replaces_explicit_selection_for_same_content() {
        let mut budget = super::AdapterSourceBudget::default();
        let mut compiler = Compiler::default();
        let id = SourceId::new("source");
        let source = SourceInput::new(id.clone(), "p-4 flex");
        budget
            .update(
                &mut compiler,
                source.clone(),
                Some(vec![CandidateInput::new("p-4", Span::new(0, 3).unwrap())
                    .with_extraction_mode(windrust_scanner::ExtractionMode::Ast)]),
            )
            .unwrap();
        let explicit_bytes = budget.bytes;
        let css = compiler.build().css().to_owned();
        assert!(css.contains(".p-4{"));
        assert!(!css.contains(".flex{"));

        assert_eq!(
            compiler.candidate_origins(&id)[0].extraction_mode,
            windrust_scanner::ExtractionMode::Ast
        );
        budget.update(&mut compiler, source.clone(), None).unwrap();
        let origins = compiler.candidate_origins(&id).to_vec();
        assert_eq!(origins.len(), 2);
        assert!(origins
            .iter()
            .all(|origin| origin.extraction_mode == windrust_scanner::ExtractionMode::Text));
        let _ = compiler.build();
        budget.update(&mut compiler, source, None).unwrap();
        assert_eq!(compiler.candidate_origins(&id), origins);
        assert_eq!(compiler.build().stats().sources_scanned(), 0);
        assert!(budget.bytes < explicit_bytes);
        assert_eq!(budget.bytes, id.as_str().len() + "p-4 flex".len());
        let css = compiler.build().css().to_owned();
        assert!(css.contains(".p-4{"));
        assert!(css.contains(".flex{"));
    }

    #[test]
    fn adapter_budget_enforces_source_count_and_reclaims_slots() {
        use super::{AdapterSourceBudget, AdapterUpdateError, MAX_ADAPTER_SOURCES};
        let mut budget = AdapterSourceBudget::default();
        let mut compiler = Compiler::default();
        for index in 0..MAX_ADAPTER_SOURCES {
            budget
                .update(
                    &mut compiler,
                    SourceInput::new(SourceId::new(format!("s-{index}")), ""),
                    Some(vec![]),
                )
                .unwrap();
        }
        let extra = SourceId::new("extra");
        assert!(matches!(
            budget.update(&mut compiler, SourceInput::new(extra.clone(), ""), Some(vec![])),
            Err(AdapterUpdateError::TooManySources)
        ));
        let existing = SourceId::new("s-0");
        budget.update(&mut compiler, SourceInput::new(existing.clone(), "p-4"), None).unwrap();
        assert!(budget.remove(&mut compiler, &existing));
        budget.update(&mut compiler, SourceInput::new(extra, ""), Some(vec![])).unwrap();
        assert_eq!(budget.lengths.len(), MAX_ADAPTER_SOURCES);
    }

    #[test]
    fn compatibility_profiles_are_parsed_explicitly_and_follow_preset_defaults() {
        use super::CompatibilityProfile;

        assert_eq!(
            CompatibilityProfile::parse("tailwind-v4-subset").expect("known alias"),
            CompatibilityProfile::TailwindV4Like
        );
        assert_eq!(
            CompatibilityProfile::parse("custom:project.v2").expect("explicit custom label").name(),
            "project.v2"
        );
        for invalid in ["tailwind-v4", "", "custom:", "custom: two", "custom:bad:name"] {
            assert!(CompatibilityProfile::parse(invalid).is_err(), "{invalid}");
        }

        let compiler = Compiler::new(CompilerConfig::new().with_preset_name("tailwind-v3-subset"));
        assert_eq!(compiler.explain_candidate("p-4").compatibility, "tailwind-v3-like");
    }

    #[test]
    fn explanation_labels_preserve_the_selected_configuration_and_css() {
        use super::CompatibilityProfile;

        let config = CompilerConfig::new()
            .with_preset_name("project")
            .with_theme(windrust_theme::ThemeBuilder::default().spacing("4", "2rem").build());
        let compiler = Compiler::default();
        let native = compiler.explain(ExplainRequest::new("p-4").with_config(&config));
        let labeled = compiler.explain(
            ExplainRequest::new("p-4")
                .with_config(&config)
                .with_compatibility(CompatibilityProfile::TailwindV4Like),
        );

        assert_eq!(native.compatibility, "native");
        assert_eq!(labeled.compatibility, "tailwind-v4-like");
        assert_eq!(native.grammar_version, labeled.grammar_version);
        assert_eq!(native.status, labeled.status);
        assert_eq!(native.diagnostics, labeled.diagnostics);
        assert_eq!(native.provenance, labeled.provenance);
        assert_eq!(native.css, labeled.css);
        assert_eq!(labeled.css.as_deref(), Some(".p-4{padding:2rem;}"));
    }

    #[test]
    fn source_updates_are_replacements() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let id = SourceId::new("src/app.html");

        compiler
            .update_source(SourceInput::new(id.clone(), "<div />"))
            .expect("source ID is valid");
        compiler.update_source(SourceInput::new(id, "<main />")).expect("source ID is valid");

        assert_eq!(compiler.source_count(), 1);
        assert_eq!(compiler.build().css(), "");
        assert!(compiler.build().diagnostics().is_empty());
    }

    #[test]
    fn empty_source_ids_are_typed_errors() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let result = compiler.update_source(SourceInput::new(SourceId::new(""), "content"));

        assert_eq!(result, Err(CompilerError::EmptySourceId));
    }

    #[test]
    fn text_scanning_does_not_lower_unknown_star_variants_as_plain_utilities() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(SourceId::new("classes.txt"), "*:p-4 flex"))
            .expect("source ID is valid");
        let output = compiler.build();
        assert!(output.css().contains(".flex{display:flex;}"));
        assert!(!output.css().contains(".p-4{"));
    }

    #[test]
    fn compiles_deduplicated_candidates_through_the_initial_pipeline() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="flex p-4 p-4 hover:bg-red-500/50 md:grid"></div>"#,
            ))
            .expect("source ID is valid");

        let output = compiler.build();

        assert!(output.css().contains(".flex{display:flex;}"));
        assert!(output.css().contains(".p-4{padding:1rem;}"));
        assert!(output.css().contains("@media (min-width: 768px){"));
        assert_eq!(output.css().matches(".p-4{").count(), 1);
        assert!(output.diagnostics().is_empty());
    }

    #[test]
    fn relational_utilities_keep_variants_on_the_class_subject() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="hover:divide-red-500"></div>"#,
            ))
            .expect("source ID is valid");

        assert!(compiler.build().css().contains(
            ".hover\\:divide-red-500:hover > :not(:last-child) ~ *{border-color:#ef4444;}"
        ));

        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/arbitrary.html"),
                r#"<div class="hover:bg-[rgb(0,0,0)]"></div>"#,
            ))
            .expect("source ID is valid");
        assert!(compiler.build().css().contains(":hover{background-color:rgb(0,0,0);}"));
    }

    #[test]
    fn compiled_pseudo_elements_remain_terminal_in_state_chains() {
        for candidate in ["checked:before:bg-red-500", "before:checked:bg-red-500"] {
            let mut compiler = Compiler::new(
                CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
            );
            compiler
                .update_source(SourceInput::new(
                    SourceId::new("src/app.html"),
                    format!(r#"<div class="{candidate}"></div>"#),
                ))
                .expect("source ID is valid");
            let output = compiler.build();
            let css = output.css();

            assert!(css.contains(":checked::before"), "pseudo-element is terminal: {css}");
            assert!(!css.contains("::before:checked"), "invalid pseudo order: {css}");
        }
    }

    #[test]
    fn composition_preserves_relational_utility_targets() {
        let source = SourceId::new("styles.css");
        let candidates = [ApplyCandidate::new("divide-red-500", Span::new(0, 13).expect("span"))];
        let mut compiler = Compiler::new(CompilerConfig::new());

        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".button",
            candidates: &candidates,
        });

        assert!(output.diagnostics.is_empty());
        assert_eq!(output.rules[0].selector(), Some(".button > :not(:last-child) ~ *"));

        let stateful = [ApplyCandidate::new(
            "data-[state=open]:divide-red-500",
            Span::new(14, 45).expect("span"),
        )];
        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".button",
            candidates: &stateful,
        });
        assert_eq!(
            output.rules[0].selector(),
            Some(".button[data-state=open] > :not(:last-child) ~ *")
        );

        let nested = [ApplyCandidate::new("data-active:block", Span::new(46, 62).expect("span"))];
        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".panel .item",
            candidates: &nested,
        });
        assert_eq!(output.rules[0].selector(), Some(".panel .item[data-active]"));

        let grouped = compiler.compose(CompositionInput {
            source: &source,
            selector: ".list, #featured",
            candidates: &candidates,
        });
        assert_eq!(
            grouped.rules[0].selector(),
            Some(".list > :not(:last-child) ~ *,#featured > :not(:last-child) ~ *")
        );

        let grouped_hover = compiler.compose(CompositionInput {
            source: &source,
            selector: ".list, .grid",
            candidates: &stateful,
        });
        assert_eq!(
            grouped_hover.rules[0].selector(),
            Some(
                ".list[data-state=open] > :not(:last-child) ~ *,.grid[data-state=open] > :not(:last-child) ~ *"
            )
        );

        let quoted = compiler.compose(CompositionInput {
            source: &source,
            selector: r#".list[data-value="["], .grid"#,
            candidates: &stateful,
        });
        assert_eq!(
            quoted.rules[0].selector(),
            Some(
                r#".list[data-value="["][data-state=open] > :not(:last-child) ~ *,.grid[data-state=open] > :not(:last-child) ~ *"#
            )
        );
    }

    #[test]
    fn stacked_variant_ranks_break_ties_before_utility_and_candidate_order() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        // All rules have the same highest rank and viewport width. Order
        // secondary ranks from highest to lowest for stacks of the same depth.
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="md:active:focus:p-4 md:hover:active:p-4 md:focus:p-4 md:hover:p-2 md:p-4"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        let rules = [
            r".md\:p-4",
            r".md\:focus\:p-4",
            r".md\:hover\:p-2",
            r".md\:active\:focus\:p-4",
            r".md\:hover\:active\:p-4",
        ];
        for pair in rules.windows(2) {
            assert!(
                css.find(pair[0]).expect("first rule present")
                    < css.find(pair[1]).expect("second rule present"),
                "{} should sort before {}",
                pair[0],
                pair[1],
            );
        }
    }

    #[test]
    fn unlabelled_container_shorthands_order_by_width_in_both_directions() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="@lg:p-6 @md:p-2 @max-lg:m-2 @max-md:m-6"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains(r"@container (min-width: 768px){.\@md\:p-2"));
        assert!(css.contains(r"@container (width < 768px){.\@max-md\:m-6"));
        let first_min = css.find(r".\@md\:p-2").expect("medium minimum emitted");
        let last_min = css.find(r".\@lg\:p-6").expect("large minimum emitted");
        let first_max = css.find(r".\@max-lg\:m-2").expect("large maximum emitted");
        let last_max = css.find(r".\@max-md\:m-6").expect("medium maximum emitted");
        assert!(first_min < last_min);
        assert!(first_max < last_max);
    }

    #[test]
    fn container_variants_emit_container_queries_in_width_order() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="container-type-inline-size cq-lg:p-6 cq-md:p-2 cq-max-lg:m-2 cq-max-md:m-6"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(css.contains("container-type:inline-size"));
        assert!(css.contains("@container (min-width: 768px)"));
        assert!(css.find(r".cq-md\:p-2").unwrap() < css.find(r".cq-lg\:p-6").unwrap());
        assert!(css.find(r".cq-max-lg\:m-2").unwrap() < css.find(r".cq-max-md\:m-6").unwrap());
    }

    #[test]
    fn width_variants_cascade_from_outer_to_inner_widths() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="min-lg:p-6 min-md:p-2 max-lg:m-2 max-md:m-6 min-[45.1rem]:w-2 min-[45rem]:w-1 max-[45rem]:h-2 max-[45.1rem]:h-1 motion-reduce:transition-all motion-reduce:min-md:transition-none"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.find(".min-md\\:p-2").unwrap() < css.find(".min-lg\\:p-6").unwrap());
        assert!(css.find(".max-lg\\:m-2").unwrap() < css.find(".max-md\\:m-6").unwrap());
        assert!(
            css.find(".min-\\[45rem\\]\\:w-1").unwrap()
                < css.find(".min-\\[45\\.1rem\\]\\:w-2").unwrap()
        );
        assert!(
            css.find(".max-\\[45\\.1rem\\]\\:h-1").unwrap()
                < css.find(".max-\\[45rem\\]\\:h-2").unwrap()
        );
        assert!(
            css.find(".motion-reduce\\:transition-all").unwrap()
                < css.find(".motion-reduce\\:min-md\\:transition-none").unwrap()
        );
    }

    #[test]
    fn container_constraints_are_ordered_independently_from_viewport_widths() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="md:p-6 cq-sm:md:p-2 p-6 cq-[40vw]:m-2 cq-[500px]:p-2 cq-[600px]:p-6 cq-lg:cq-[500px]:m-4"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(css.find(r".md\:p-6").unwrap() < css.find(r".cq-sm\:md\:p-2").unwrap());
        assert!(css.find(r".p-6").unwrap() < css.find(r".cq-\[40vw\]\:m-2").unwrap());
        assert!(
            css.find(r".cq-\[500px\]\:p-2").unwrap() < css.find(r".cq-\[600px\]\:p-6").unwrap()
        );
        assert!(
            css.find(r".cq-\[600px\]\:p-6").unwrap()
                < css.find(r".cq-lg\:cq-\[500px\]\:m-4").unwrap()
        );
    }

    #[test]
    fn arbitrary_container_lengths_are_not_theme_keys() {
        let theme = windrust_theme::Theme::builder()
            .breakpoint("wide", "40rem")
            .breakpoint("480px", "800px")
            .build();
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_theme(theme)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="cq-wide:cq-[500px]:p-2 cq-wide:cq-[600px]:p-6 cq-[480px]:m-2 cq-[600px]:m-6"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(
            css.find(r".cq-wide\:cq-\[500px\]\:p-2").unwrap()
                < css.find(r".cq-wide\:cq-\[600px\]\:p-6").unwrap()
        );
        assert!(
            css.find(r".cq-\[480px\]\:m-2").unwrap() < css.find(r".cq-\[600px\]\:m-6").unwrap()
        );
    }

    #[test]
    fn exact_theme_breakpoints_take_precedence_over_relational_prefixes() {
        let theme = windrust_theme::Theme::builder().breakpoint("in-tablet", "700px").build();
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_theme(theme)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="in-tablet:p-2"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(css.contains("@media (min-width: 700px)"));
    }

    #[test]
    fn compact_container_variants_take_precedence_over_theme_names() {
        let theme = windrust_theme::Theme::builder().breakpoint("cq-sm", "100px").build();
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_theme(theme)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="cq-sm:w-2"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(css.contains("@container (min-width: 640px)"));
        assert!(!css.contains("@media (min-width: 100px)"));
    }

    #[test]
    fn order_aliases_share_the_canonical_cascade_position() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="wrap-normal overflow-wrap-anywhere wrap-anywhere hover:wrap-normal hover:overflow-wrap-anywhere hover:wrap-anywhere !hover:wrap-normal !hover:overflow-wrap-anywhere !hover:wrap-anywhere"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        let canonical = css.find(".wrap-anywhere{").expect("canonical utility is emitted");
        let alias = css.find(".overflow-wrap-anywhere{").expect("alias utility is emitted");
        let normal = css.find(".wrap-normal{").expect("conflicting normal utility is emitted");
        assert!(canonical < normal, "canonical anywhere precedes normal: {css}");
        assert!(alias < normal, "alias keeps canonical anywhere position: {css}");
        let hover_canonical =
            css.find(r".hover\:wrap-anywhere").expect("canonical variant utility is emitted");
        let hover_alias =
            css.find(r".hover\:overflow-wrap-anywhere").expect("alias variant utility is emitted");
        let hover_normal = css
            .find(r".hover\:wrap-normal")
            .expect("conflicting normal variant utility is emitted");
        assert_eq!(
            hover_canonical < hover_normal,
            hover_alias < hover_normal,
            "variant alias keeps the canonical side of the conflicting utility: {css}"
        );
        let important_canonical = css
            .find(r".\!hover\:wrap-anywhere")
            .expect("canonical leading-important utility is emitted");
        let important_alias = css
            .find(r".\!hover\:overflow-wrap-anywhere")
            .expect("alias leading-important utility is emitted");
        let important_normal = css
            .find(r".\!hover\:wrap-normal")
            .expect("conflicting leading-important utility is emitted");
        assert_eq!(
            important_canonical < important_normal,
            important_alias < important_normal,
            "leading-important alias keeps the canonical side of the conflict: {css}"
        );
    }

    #[test]
    fn contain_custom_properties_are_reset_before_containment_rules() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="contain-size contain-layout"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        let reset = css.find("@layer utilitycss-reset{").expect("reset is emitted");
        let utility = css.find(".contain-size").expect("contain utility is emitted");
        assert!(reset < utility);
        assert!(css[reset..utility].contains("--tw-contain-size: "));
        assert!(css[reset..utility].contains("--tw-contain-layout: "));
    }

    #[test]
    fn filter_custom_properties_are_reset_before_filter_rules() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="blur-md brightness-50"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains("*, ::before, ::after{--tw-blur: ;"));
        assert_eq!(css.matches("--tw-brightness: ;").count(), 1);
        assert!(
            css.find("@layer utilitycss-reset{").expect("reset is emitted")
                < css.find(".blur-md{").expect("filter rule is emitted")
        );
    }

    #[test]
    fn transform_custom_properties_reset_to_neutral_values() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="translate-x-4 rotate-45 scale-105"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains("--tw-translate-x:0;"));
        assert!(css.contains("--tw-rotate-z:0deg;"));
        assert!(css.contains("--tw-scale-z:1;"));
        assert!(
            css.find("@layer utilitycss-reset{").expect("reset is emitted")
                < css.find(".translate-x-4{").expect("transform rule is emitted")
        );
    }

    #[test]
    fn scoped_configuration_scopes_every_utility_rule() {
        let config = CompilerConfig::new().with_scope("[data-plugin-scope=\"widget-a\"]");
        let mut compiler = Compiler::new(config);
        compiler
            .update_source(SourceInput::new(
                SourceId::new("fixture"),
                "<div class=\"flex animate-spin\"></div>",
            ))
            .expect("source ID is valid");
        let output = compiler.build();
        assert!(
            output.css().contains("[data-plugin-scope=\"widget-a\"] .flex"),
            "{}",
            output.css()
        );
        assert!(output.css().contains("@keyframes spin"), "{}", output.css());
        assert!(!output.css().contains("[data-plugin-scope=\"widget-a\"] to"), "{}", output.css());
    }

    #[test]
    fn scoped_utility_resets_do_not_register_a_global_layer() {
        let config = CompilerConfig::new().with_layerless_scope(".host");
        assert_ne!(config.fingerprint(), CompilerConfig::new().with_scope(".host").fingerprint());
        let compiler = Compiler::new(config);
        let output = compiler.preview_class_list("space-x-4 divide-y-2").unwrap();
        let css = output.css();
        assert!(css.contains(".host *"), "{css}");
        assert!(css.contains(".host ::before"), "{css}");
        assert!(css.contains(".host ::after"), "{css}");
        assert!(!css.contains("@layer"), "{css}");
        assert!(css.find(".host *").unwrap() < css.find(".host .space-x-4").unwrap());
    }

    #[test]
    fn scope_participates_in_the_configuration_fingerprint() {
        let unscoped = CompilerConfig::new().fingerprint();
        let scoped =
            CompilerConfig::new().with_scope("[data-plugin-scope=\"widget-a\"]").fingerprint();
        assert_ne!(unscoped, scoped);
    }

    #[test]
    fn emits_keyframes_for_builtin_animation_utilities() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="animate-spin md:animate-pulse"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains(".animate-spin{animation:spin 1s linear infinite;}"));
        assert!(css.contains("@keyframes spin{to{transform:rotate(360deg);}}"));
        assert!(css.contains("@keyframes pulse{50%{opacity:.5;}}"));

        compiler.reset();
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="animate-[wiggle_1s_ease-in-out_infinite]"></div>"#,
            ))
            .expect("source ID is valid");
        assert!(compiler.build().css().contains("animation:wiggle 1s ease-in-out infinite;"));

        compiler.reset();
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="[animation:spin_1s_linear]"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        assert!(css.contains("animation:spin 1s linear;"));
        assert!(
            css.contains("@keyframes spin"),
            "custom timing still references built-in spin frames: {css}"
        );
    }

    #[test]
    fn arbitrary_animations_emit_keyframes_only_for_top_level_builtin_names() {
        let compiler = Compiler::new(CompilerConfig::new());
        let preview = compiler
            .preview_class_list("animate-[2s_linear_spin,3s_pulse] [animation-name:bounce] animate-[var(--anim,_ping)]")
            .expect("animation class list is valid input");
        for name in ["spin", "pulse", "bounce"] {
            assert_eq!(preview.css().matches(&format!("@keyframes {name}")).count(), 1);
        }
        assert!(!preview.css().contains("@keyframes ping"));
    }

    #[test]
    fn diagnostics_without_css_match_full_build_and_preserve_output() {
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        compiler
            .update_source(SourceInput::new(SourceId::new("index"), "blur-sm animate-spin p-[]"))
            .expect("source is valid");
        let diagnostics = compiler.build_diagnostics();
        let full = compiler.build();
        assert_eq!(&diagnostics, full.diagnostics());
        assert!(!diagnostics.is_empty());
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.source().is_none()));
        assert!(full.css().contains("@keyframes spin"));
        assert!(full.css().contains(".blur-sm"));
        assert_eq!(full.stats().cache_hits(), 3);
    }

    #[test]
    fn build_stats_include_reset_and_keyframes_rules() {
        let compiler = Compiler::new(CompilerConfig::new());
        let output =
            compiler.preview_class_list("blur-sm animate-spin").expect("class list is valid");
        assert!(output.css().contains("@layer utilitycss-reset"));
        assert!(output.css().contains("@keyframes spin"));
        assert_eq!(output.stats().rules_generated(), 4);
    }

    #[test]
    fn browser_diagnostics_keep_the_first_occurrence_when_features_repeat() {
        use super::{extend_browser_diagnostics, BrowserSupportReport, CssFeature};

        let mut diagnostics = Vec::new();
        for unsupported in [
            vec![CssFeature::ColorMix, CssFeature::Oklch],
            vec![CssFeature::ColorMix, CssFeature::LightDark],
        ] {
            extend_browser_diagnostics(
                &mut diagnostics,
                &BrowserSupportReport {
                    target: BrowserTarget::Safari15,
                    required: unsupported.clone(),
                    unsupported,
                },
            );
        }
        assert_eq!(diagnostics.len(), 3);
        for (diagnostic, feature) in diagnostics.iter().zip(["color-mix", "oklch", "light-dark"]) {
            assert!(diagnostic.message().contains(feature));
        }
    }

    #[test]
    fn ring_custom_properties_are_reset_before_ring_rules() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="shadow-md ring ring-offset-2 ring-inset"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains("--tw-ring-inset: ;"));
        assert!(css.contains("--tw-ring-width:0px;"));
        assert!(css.contains("--tw-ring-offset-width:0px;"));
        assert!(css.contains("--tw-shadow:0 0 #0000;"));
        assert!(css.contains("--tw-inset-shadow-color: ;"));
        assert!(
            css.find("@layer utilitycss-reset{").expect("reset is emitted")
                < css.find(".ring{").expect("ring rule is emitted")
        );
    }

    #[test]
    fn shadow_colors_survive_variant_shadow_sizes() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="shadow-red-500 hover:shadow-lg"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        let hover_rule = css
            .find(".hover\\:shadow-lg:hover{")
            .and_then(|start| css[start..].find('}').map(|end| &css[start..start + end + 1]))
            .expect("hover shadow rule is emitted");
        assert!(
            hover_rule
                .contains("--tw-shadow:0 10px 15px -3px var(--tw-shadow-color, rgb(0 0 0 / 0.1));"),
            "variant shadow size must retain the base shadow color: {hover_rule}"
        );
    }

    #[test]
    fn mask_custom_properties_are_reset_before_mask_rules() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="mask-linear-45 mask-radial-from-50%"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains("--tw-mask-linear:linear-gradient(transparent,transparent);"));
        assert!(css.contains("--tw-mask-linear-composite:initial;"));
        assert!(css.contains("--tw-mask-top:linear-gradient(transparent,transparent);"));
        assert!(css.contains("--tw-mask-radial-shape: ;"));
        assert!(css.contains(
            "--tw-mask-linear-stops:var(--tw-mask-linear-position), black 0%, transparent 100%;"
        ));
        assert!(
            css.find("@layer utilitycss-reset{").expect("reset is emitted")
                < css.find(".mask-linear-45{").expect("mask rule is emitted")
        );
    }

    #[test]
    fn custom_mask_images_use_the_selected_composite_variable() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="mask-[url(a.png),url(b.png)] mask-intersect"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains("mask-composite:var(--tw-mask-composite-layers,intersect);"));
        assert!(css.contains("--tw-mask-composite:intersect;"));
        assert!(css.contains("--tw-mask-composite-layers:var(--tw-mask-composite,add);"));
        assert!(css.contains("--tw-mask-linear-composite:initial;"));
    }

    #[test]
    fn mask_none_overrides_composable_edge_masks() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="mask-t-from-25% mask-none"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find(r".mask-t-from-25\%{").expect("edge mask rule is emitted")
                < css.find(".mask-none{").expect("mask-none rule is emitted")
        );
    }

    #[test]
    fn container_important_applies_to_responsive_max_widths() {
        let compiler = Compiler::new(CompilerConfig::new());
        let explanation = compiler.explain(ExplainRequest::new("container!"));

        assert!(explanation
            .css
            .as_deref()
            .is_some_and(|css| css.contains("max-width:640px!important")));
    }

    #[test]
    fn container_type_utilities_do_not_emit_container_media_rules() {
        let compiler = Compiler::new(CompilerConfig::new());
        let explanation = compiler.explain(ExplainRequest::new("container-type-inline-size"));

        assert_eq!(
            explanation.css.as_deref(),
            Some(".container-type-inline-size{container-type:inline-size;}")
        );
    }

    #[test]
    fn container_emits_ordered_responsive_max_widths() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="container"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.contains(".container{width:100%;}"));
        for breakpoint in ["640px", "768px", "1024px", "1280px"] {
            assert!(css.contains(&format!(
                "@media (min-width: {breakpoint}){{.container{{max-width:{breakpoint};}}}}"
            )));
        }
        assert!(
            css.find("(min-width: 640px)").expect("sm emitted")
                < css.find("(min-width: 768px)").expect("md emitted")
        );
        assert!(
            css.find("(min-width: 768px)").expect("md emitted")
                < css.find("(min-width: 1024px)").expect("lg emitted")
        );
    }

    #[test]
    fn container_uses_custom_breakpoints_in_width_order() {
        let theme = windrust_theme::Theme::builder()
            .breakpoint("wide", "90rem")
            .breakpoint("compact", "20rem")
            .build();
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_theme(theme)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="container"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find("(min-width: 20rem)").expect("compact emitted")
                < css.find("(min-width: 90rem)").expect("wide emitted")
        );
    }

    #[test]
    fn css_wide_shadows_reset_the_composable_shadow_variable() {
        let theme = windrust_theme::Theme::builder().shadow("md", "initial").build();
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_theme(theme)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="shadow-sm hover:shadow-md hover:ring-2"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        let hover_shadow = css
            .find(".hover\\:shadow-md:hover{--tw-shadow:0 0 #0000;box-shadow:initial;}")
            .expect("hover shadow resets the composable shadow variable");
        let hover_ring = css.find(".hover\\:ring-2:hover{").expect("hover ring is emitted");
        assert!(hover_shadow < hover_ring);
        assert!(css.contains("--tw-shadow:0 0 #0000;"));
    }

    #[test]
    fn transform_none_is_ordered_after_composable_transforms() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="transform-none translate-x-4"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find(".translate-x-4{").expect("translate is emitted")
                < css.find(".transform-none{").expect("transform-none is emitted")
        );
    }

    #[test]
    fn safari_target_warns_for_layered_filter_resets() {
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_browser_target(BrowserTarget::Safari15)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="blur-md"></div>"#,
            ))
            .expect("source ID is valid");

        assert!(compiler
            .build()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "browser.unsupported-feature"
                && diagnostic.message().contains("cascade-layers")));
    }

    #[test]
    fn safari_target_warns_for_container_units_in_filters() {
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_browser_target(BrowserTarget::Safari15)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="blur-[2cqw]"></div>"#,
            ))
            .expect("source ID is valid");

        assert!(compiler
            .build()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "browser.unsupported-feature"
                && diagnostic.message().contains("container-units")));
    }

    #[test]
    fn emits_spacing_base_when_numeric_spacing_fallback_is_used() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="p-5 leading-5 gap-x-5"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(!css.contains(":root{--spacing"));
        assert!(css.contains("calc(var(--spacing, 0.25rem) * 5)"));

        let mut custom = Compiler::new(
            CompilerConfig::new()
                .with_theme(windrust_theme::Theme::builder().spacing("DEFAULT", "0.5rem").build())
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        custom
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="p-5"></div>"#,
            ))
            .expect("source ID is valid");
        assert!(custom.build().css().contains("calc(var(--spacing, 0.5rem) * 5)"));
    }

    #[test]
    fn directional_radii_cascade_after_general_radii() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="rounded-e-sm rounded-lg"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find(".rounded-lg{").expect("general radius is emitted")
                < css.find(".rounded-e-sm{").expect("directional radius is emitted"),
            "directional radius must cascade after the general radius: {css}"
        );
    }

    #[test]
    fn directional_border_widths_do_not_jump_after_custom_utilities() {
        let mut utilities = UtilityRegistry::default();
        utilities.register(
            "override-border-t",
            UtilityDefinition::static_declaration("border-top-width", "0", 100),
        );
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_utility_registry(utilities)
                .with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="override-border-t border-t-4"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find(".border-t-4{").expect("directional width is emitted")
                < css.find(".override-border-t{").expect("custom override is emitted"),
            "the order-100 custom utility must remain after the directional width: {css}"
        );
    }

    #[test]
    fn directional_border_styles_override_general_border_styles() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="border-solid border-y-dashed"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(
            css.find(".border-solid{").expect("general style is emitted")
                < css.find(".border-y-dashed{").expect("directional style is emitted"),
            "directional border style must cascade after the general style: {css}"
        );
    }

    #[test]
    fn not_sr_only_overrides_sr_only_when_both_are_present() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<span class="sr-only not-sr-only absolute">Help</span>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        let sr_only = css.find(".sr-only{").expect("sr-only is emitted");
        let not_sr_only = css.find(".not-sr-only{").expect("not-sr-only is emitted");
        let absolute = css.find(".absolute{").expect("absolute is emitted");
        assert!(
            sr_only < not_sr_only && not_sr_only < absolute,
            "restoration must override sr-only but not an explicit position: {css}"
        );
    }

    #[test]
    fn compound_and_calc_widths_cascade_by_effective_interval() {
        let mut compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="md:max-lg:grid md:flex min-[calc(49rem)]:p-6 min-md:p-2 min-[769px]:size-4 min-[calc(770px)]:w-8"></div>"#,
            ))
            .expect("source ID is valid");

        let css = compiler.build().css().to_owned();
        assert!(css.find(".md\\:flex").unwrap() < css.find(".md\\:max-lg\\:grid").unwrap());
        assert!(
            css.find(".min-md\\:p-2").unwrap()
                < css.find(".min-\\[calc\\(49rem\\)\\]\\:p-6").unwrap()
        );
        assert!(
            css.find(".min-\\[769px\\]\\:size-4").unwrap()
                < css.find(".min-\\[calc\\(770px\\)\\]\\:w-8").unwrap()
        );
    }

    #[test]
    fn incremental_build_matches_a_clean_rebuild() {
        let first_id = SourceId::new("src/first.html");
        let second_id = SourceId::new("src/second.html");
        let first_source = SourceInput::new(first_id.clone(), r#"<div class="p-4"></div>"#);
        let second_source = SourceInput::new(second_id.clone(), r#"<div class="flex"></div>"#);
        let changed_source =
            SourceInput::new(first_id.clone(), r#"<div class="p-8 hover:bg-red-500"></div>"#);

        let mut incremental = Compiler::new(CompilerConfig::new());
        incremental.update_source(first_source).expect("source ID is valid");
        incremental.update_source(second_source.clone()).expect("source ID is valid");
        let initial = incremental.build();
        assert!(initial.stats().candidates_parsed() > 0);

        incremental.update_source(changed_source.clone()).expect("source ID is valid");
        let incremental_output = incremental.build();

        let mut clean = Compiler::new(CompilerConfig::new());
        clean.update_source(changed_source).expect("source ID is valid");
        clean.update_source(second_source).expect("source ID is valid");
        let clean_output = clean.build();

        assert_eq!(incremental_output.css(), clean_output.css());
        assert_eq!(incremental_output.diagnostics(), clean_output.diagnostics());
        assert!(incremental_output.stats().cache_hits() > 0);
        assert!(incremental_output.stats().candidates_parsed() > 0);
    }

    #[test]
    fn no_op_updates_use_cached_candidates_and_removals_drop_rules() {
        let id = SourceId::new("src/app.html");
        let source = SourceInput::new(id.clone(), r#"<div class="p-4"></div>"#);
        let mut compiler = Compiler::new(CompilerConfig::new());

        compiler.update_source(source.clone()).expect("source ID is valid");
        let first = compiler.build();
        compiler.update_source(source).expect("same source ID is valid");
        let no_op = compiler.build();

        assert_eq!(no_op.stats().sources_scanned(), 0);
        assert_eq!(no_op.stats().candidates_parsed(), 0);
        assert!(no_op.stats().cache_hits() > 0);
        assert_eq!(no_op.css(), first.css());

        assert!(compiler.remove_source(&id));
        let removed = compiler.build();
        assert_eq!(removed.css(), "");
        assert!(removed.stats().rules_removed() > 0);
    }

    #[test]
    fn warm_build_preserves_scoped_rules_and_source_diagnostics() {
        let mut compiler = Compiler::new(
            CompilerConfig::new()
                .with_scope("[data-widget]")
                .with_browser_target(BrowserTarget::Safari15),
        );
        let first_source = SourceId::new("first");
        let second_source = SourceId::new("second");
        compiler
            .update_source(SourceInput::new(first_source.clone(), "animate-spin blur p-[]"))
            .expect("source fits");
        compiler
            .update_source(SourceInput::new(second_source.clone(), "p-[]"))
            .expect("source fits");

        let cold = compiler.build();
        let warm = compiler.build();

        assert!(cold.css().contains("[data-widget] .animate-spin"));
        assert!(cold.css().contains("@keyframes spin"));
        for id in [&first_source, &second_source] {
            assert!(
                cold.diagnostics().iter().any(|diagnostic| diagnostic.source() == Some(id)),
                "expected a diagnostic for {id}"
            );
        }
        assert_eq!(warm.css(), cold.css());
        assert_eq!(warm.diagnostics(), cold.diagnostics());
        assert_eq!(warm.stats().rules_generated(), cold.stats().rules_generated());
        assert_eq!(warm.stats().cache_hits(), cold.stats().candidates_parsed());
        assert_eq!(warm.stats().candidates_parsed(), 0);
    }

    #[test]
    fn cloned_configs_reuse_registries_and_isolate_replacements() {
        let original = CompilerConfig::new();
        let cloned = original.clone();

        assert!(std::ptr::eq(original.theme(), cloned.theme()));
        assert!(std::ptr::eq(original.utilities(), cloned.utilities()));
        assert!(std::ptr::eq(original.variants(), cloned.variants()));

        let customized = cloned.with_theme(windrust_theme::Theme::default());
        assert!(!std::ptr::eq(original.theme(), customized.theme()));
        assert!(std::ptr::eq(original.utilities(), customized.utilities()));
        assert!(std::ptr::eq(original.variants(), customized.variants()));
    }

    #[test]
    fn inactive_candidate_cache_entries_are_evicted() {
        let id = SourceId::new("src/generated.html");
        let mut compiler = Compiler::new(CompilerConfig::new());

        for cycle in 0..3 {
            let content = (0..1_000)
                .map(|index| format!("p-[{}px]", cycle * 1_000 + index))
                .collect::<Vec<_>>()
                .join(" ");
            let source = SourceInput::new(id.clone(), content);
            compiler.update_source(source).expect("generated source is valid");
            let populated = compiler.build();
            assert_eq!(populated.stats().unique_candidates(), 1_000);
            assert_eq!(compiler.candidate_cache.len(), 1_000);

            compiler
                .update_source(SourceInput::new(id.clone(), ""))
                .expect("replacement source is valid");
            let empty = compiler.build();
            assert_eq!(empty.css(), "");
            assert_eq!(empty.stats().unique_candidates(), 0);
            assert!(compiler.candidate_cache.is_empty());
        }
    }

    #[test]
    fn configuration_replacement_invalidates_semantic_cache() {
        let id = SourceId::new("src/app.html");
        let source = SourceInput::new(id, r#"<div class="bg-red-500"></div>"#);
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler.update_source(source).expect("source ID is valid");
        let first = compiler.build();

        let theme = windrust_theme::Theme::builder().color("red-500", "#123456").build();
        compiler.replace_config(CompilerConfig::new().with_theme(theme));
        let second = compiler.build();

        assert_ne!(first.css(), second.css());
        assert!(second.stats().candidates_parsed() > 0);
    }

    #[test]
    fn overlapping_custom_breakpoints_emit_in_min_width_order() {
        let theme = windrust_theme::Theme::builder()
            .breakpoint("xs", "320px")
            .breakpoint("2xl", "1536px")
            .build();
        let mut compiler = Compiler::new(CompilerConfig::new().with_theme(theme));
        let source = SourceInput::new(
            SourceId::new("src/app.html"),
            r#"<div class="2xl:p-4 md:p-4 xs:p-4"></div>"#,
        );
        compiler.update_source(source).expect("source is valid");

        let css = compiler.build().css().to_owned();
        let xs = css.find("(min-width: 320px)").expect("xs rule is emitted");
        let md = css.find("(min-width: 768px)").expect("md rule is emitted");
        let xxl = css.find("(min-width: 1536px)").expect("2xl rule is emitted");

        assert!(xs < md && md < xxl, "breakpoints must cascade by width: {css}");
        assert!(css.contains(r".\32 xl\:p-4"), "leading-digit selector escapes: {css}");
    }

    #[test]
    fn host_extractors_can_supply_validated_candidates() {
        let source = r#"const classes = clsx("p-4");"#;
        let start = source.find("p-4").expect("candidate is present");
        let end = start + "p-4".len();
        let mut compiler = Compiler::new(CompilerConfig::new());

        compiler
            .update_source_with_candidates(
                SourceInput::new(SourceId::new("src/app.tsx"), source),
                [CandidateInput::new(
                    "p-4",
                    Span::new(start as u32, end as u32).expect("span is ordered"),
                )],
            )
            .expect("candidate span matches source");

        assert!(compiler.build().css().contains(".p-4{"));
    }

    #[test]
    fn compact_boolean_properties_do_not_hide_explicit_invalid_candidates() {
        let source = "{loaded:!0,ok:!1} flex";
        let id = SourceId::new("src/app.js");
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler.update_source(SourceInput::new(id.clone(), source)).unwrap();
        let output = compiler.build();
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert!(output.css().contains(".flex{"));

        compiler
            .update_source_with_candidates(
                SourceInput::new(id, source),
                [CandidateInput::new("loaded:!0", Span::new(1, 10).unwrap())],
            )
            .unwrap();
        let output = compiler.build();
        assert!(output.diagnostics().iter().any(|diagnostic| {
            diagnostic.code().as_str() == "syntax.unexpected-trailing-characters"
        }));
    }

    #[test]
    fn html_attribute_candidates_resolve_from_verified_original_source_bytes() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let source_id = SourceId::new("template.html");
        let source = "<div class='p&#45;4'>";
        let start = source.find("p&#45;4").unwrap() as u32;
        let span = Span::new(start, start + 7).unwrap();
        compiler
            .update_source_with_candidates(
                SourceInput::new(source_id.clone(), source),
                [CandidateInput::new("p&#45;4", span)
                    .with_html_attribute(true)
                    .with_extraction_mode(windrust_scanner::ExtractionMode::Static)],
            )
            .unwrap();
        assert!(compiler.build().css().contains(".p-4"));
        assert_eq!(compiler.candidate_origins(&source_id)[0].span, span);
        assert!(matches!(
            compiler.update_source_with_candidates(
                SourceInput::new(source_id, source),
                [CandidateInput::new("p-4", span).with_html_attribute(true)],
            ),
            Err(CompilerError::InvalidCandidateSpan { .. }),
        ));
    }

    #[test]
    fn html_attribute_syntax_errors_use_original_offsets_in_the_span_and_message() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let source = "<div title='é' class='hover&colon;p-[]'>";
        let original = "hover&colon;p-[]";
        let decoded = "hover:p-[]";
        let offset = windrust_syntax::parse(decoded).unwrap_err().offset();
        let start = source.find(original).unwrap() as u32;
        let expected = start + (offset + original.len() - decoded.len()) as u32;
        compiler
            .update_source_with_candidates(
                SourceInput::new(SourceId::new("template.html"), source),
                [CandidateInput::new(
                    original,
                    Span::new(start, start + original.len() as u32).unwrap(),
                )
                .with_html_attribute(true)],
            )
            .unwrap();
        let output = compiler.build();
        let diagnostic = output.diagnostics().iter().next().expect("syntax diagnostic");
        assert_eq!(diagnostic.span(), Some(Span::empty(expected)));
        assert!(diagnostic.message().ends_with(&format!("at byte {expected}")));
    }

    #[test]
    fn host_extractors_cannot_invent_candidate_spans() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let result = compiler.update_source_with_candidates(
            SourceInput::new(SourceId::new("src/app.tsx"), "const classes = \"p-4\";"),
            [CandidateInput::new("p-8", Span::new(17, 20).expect("span is ordered"))],
        );

        assert!(matches!(result, Err(CompilerError::InvalidCandidateSpan { .. })));
    }

    #[test]
    fn diagnostics_preserve_every_duplicate_candidate_occurrence() {
        let source =
            SourceInput::new(SourceId::new("src/app.html"), r#"<div class="p-[] p-[]"></div>"#);
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler.update_source(source).expect("source is valid");

        let output = compiler.build();
        let diagnostics = output.diagnostics().iter().collect::<Vec<_>>();

        assert_eq!(diagnostics.len(), 2);
        assert_ne!(diagnostics[0].span(), diagnostics[1].span());
    }

    #[test]
    fn repeated_semantic_diagnostics_share_text_but_keep_every_source_and_span() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let candidate = "unknown-variant:p-4 ";
        let text = candidate.repeat(1_024);
        for name in ["a.html", "b.html"] {
            compiler.update_source(SourceInput::new(SourceId::new(name), text.clone())).unwrap();
        }
        let output = compiler.build();
        let diagnostics: Vec<_> = output.diagnostics().iter().collect();
        assert_eq!(diagnostics.len(), 2_048);
        let message = diagnostics[0].message();
        for (index, diagnostic) in diagnostics.iter().enumerate() {
            let name = if index < 1_024 { "a.html" } else { "b.html" };
            assert_eq!(diagnostic.source().map(SourceId::as_str), Some(name));
            assert_eq!(diagnostic.code().as_str(), "variant.unknown");
            assert_eq!(
                diagnostic.span().unwrap().start() as usize,
                (index % 1_024) * candidate.len()
            );
            assert!(std::ptr::eq(message, diagnostic.message()));
        }
        assert!(std::ptr::eq(
            diagnostics[0].source().unwrap(),
            diagnostics[1_023].source().unwrap()
        ));
        assert_eq!(output.diagnostics(), &compiler.build_diagnostics());
    }

    #[test]
    fn semantic_diagnostic_serialization_retains_the_original_struct_layout() {
        use windrust_diagnostics::{
            Diagnostic, DiagnosticCode, DiagnosticProvenance, DiagnosticSuggestion, Severity,
        };

        #[derive(serde::Serialize)]
        struct PreviousDiagnostic<'a> {
            severity: Severity,
            code: DiagnosticCode,
            message: &'a str,
            source: Option<&'a SourceId>,
            span: Option<Span>,
            help: Option<&'a str>,
            explanation: Option<&'a str>,
            suggestions: &'a [DiagnosticSuggestion],
            provenance: Option<&'a DiagnosticProvenance>,
        }

        let diagnostic = Diagnostic::error(DiagnosticCode::new("test"), "bad candidate")
            .with_source(SourceId::new("src/app.html"))
            .with_span(Span::new(3, 8).unwrap())
            .with_help("use another utility")
            .with_explanation("why this failed")
            .with_suggestion(DiagnosticSuggestion::new("p-4", "use a known value"))
            .with_provenance(
                DiagnosticProvenance::new("utility", "padding").with_detail("builtin"),
            );
        for current in
            [diagnostic, Diagnostic::new(Severity::Note, DiagnosticCode::new("note"), "note")]
        {
            let previous = PreviousDiagnostic {
                severity: current.severity(),
                code: current.code(),
                message: current.message(),
                source: current.source(),
                span: current.span(),
                help: current.help(),
                explanation: current.explanation(),
                suggestions: current.suggestions(),
                provenance: current.provenance(),
            };
            assert_eq!(
                serde_json::to_vec(&current).unwrap(),
                serde_json::to_vec(&previous).unwrap()
            );
        }
    }

    #[test]
    fn composition_uses_the_callers_selector_and_existing_variants() {
        let source = SourceId::new("styles.css");
        let candidates = [
            ApplyCandidate::new("p-4", Span::new(0, 3).expect("span is ordered")),
            ApplyCandidate::new("hover:bg-red-500", Span::new(4, 21).expect("span is ordered")),
            ApplyCandidate::new("md:p-8", Span::new(22, 28).expect("span is ordered")),
        ];
        let mut compiler = Compiler::new(CompilerConfig::new());

        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".button",
            candidates: &candidates,
        });

        assert!(output.diagnostics.is_empty());
        assert_eq!(output.rules[0].selector(), Some(".button"));
        assert_eq!(output.rules[0].declarations().expect("style rule")[0].property(), "padding");
        assert!(output.rules.iter().any(|rule| rule.selector() == Some(".button:hover")));
        assert!(output.rules.iter().any(|rule| rule.selector().is_none()));
    }

    #[test]
    fn composition_supports_border_margin_and_flex_defaults() {
        let source = SourceId::new("styles.css");
        let candidates = [
            ApplyCandidate::new("border-t", Span::new(0, 8).expect("span is ordered")),
            ApplyCandidate::new("mx-auto", Span::new(9, 16).expect("span is ordered")),
            ApplyCandidate::new("flex-[1_1_0%]", Span::new(17, 31).expect("span is ordered")),
        ];
        let mut compiler = Compiler::new(CompilerConfig::new());

        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".recipe",
            candidates: &candidates,
        });

        assert!(output.diagnostics.is_empty());
        let declarations = output
            .rules
            .iter()
            .filter_map(|rule| rule.declarations())
            .flatten()
            .collect::<Vec<_>>();
        assert!(declarations
            .iter()
            .any(|declaration| declaration.property() == "border-top-width"
                && declaration.value() == "1px"));
        assert!(declarations
            .iter()
            .any(|declaration| declaration.property() == "margin-left"
                && declaration.value() == "auto"));
        assert!(
            declarations
                .iter()
                .any(|declaration| declaration.property() == "flex"
                    && declaration.value() == "1 1 0%")
        );
    }

    #[test]
    fn explicit_unknown_composition_candidates_are_errors_with_their_span() {
        let source = SourceId::new("styles.css");
        let span = Span::new(10, 27).expect("span is ordered");
        let mut compiler = Compiler::new(CompilerConfig::new());

        let error = compiler
            .compose_candidate("definitely-not-a-utility", ".button", source.clone(), span)
            .expect_err("explicit unknown utilities must fail");

        assert_eq!(error.code().as_str(), "apply.unknown-utility");
        assert_eq!(error.source(), Some(&source));
        assert_eq!(error.span(), Some(span));
        assert!(error.help().is_some());
    }

    #[test]
    fn composition_rejects_unsafe_selectors_without_building_css() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let error = compiler
            .compose_candidate(
                "p-4",
                ".button{body{color:red}}",
                SourceId::new("styles.css"),
                Span::empty(0),
            )
            .expect_err("unsafe selector must be rejected");

        assert_eq!(error.code().as_str(), "apply.invalid-selector");
    }

    #[test]
    fn batched_selector_errors_keep_each_candidate_span_and_message() {
        let source = SourceId::new("styles.css");
        let candidates = [
            ApplyCandidate::new("p-4", Span::new(5, 8).expect("span is ordered")),
            ApplyCandidate::new("flex", Span::new(9, 13).expect("span is ordered")),
        ];
        let mut compiler = Compiler::new(CompilerConfig::new());
        for selector in ["", ".a;"] {
            let output = compiler.compose(CompositionInput {
                source: &source,
                selector,
                candidates: &candidates,
            });
            assert!(output.rules.is_empty());
            assert_eq!(output.diagnostics.len(), candidates.len());
            for (diagnostic, candidate) in output.diagnostics.iter().zip(&candidates) {
                let single = compiler
                    .compose_candidate(candidate.raw(), selector, source.clone(), candidate.span())
                    .expect_err("the same selector fails individual validation");
                assert_eq!(diagnostic, &single);
            }
        }
    }

    #[test]
    fn authored_composition_uses_the_same_selector_validation_as_candidates() {
        let source = SourceId::new("styles.css");
        let span = Span::empty(0);
        let compiler = Compiler::new(CompilerConfig::new());
        let candidate = windrust_syntax::parse("p-4").expect("candidate is valid");

        for selector in ["", ".button{body{color:red}}"] {
            let mut compiler = Compiler::new(CompilerConfig::new());
            let candidate_error = compiler
                .compose_candidate("p-4", selector, source.clone(), span)
                .expect_err("candidate composition rejects the selector");
            let authored_error = compiler
                .compose_authored_declarations(
                    &candidate,
                    selector,
                    Vec::new(),
                    source.clone(),
                    span,
                )
                .expect_err("authored composition rejects the selector");
            assert_eq!(candidate_error.code().as_str(), "apply.invalid-selector");
            assert_eq!(authored_error.code().as_str(), candidate_error.code().as_str());
        }

        let valid = compiler
            .compose_authored_declarations(&candidate, ".button", Vec::new(), source, span)
            .expect("valid authored selector composes");
        assert_eq!(valid.selector(), Some(".button"));
    }

    #[test]
    fn composition_order_is_authored_without_changing_normal_rule_sorting() {
        let source = SourceId::new("styles.css");
        let candidates = [
            ApplyCandidate::new("p-8", Span::new(0, 3).expect("span is ordered")),
            ApplyCandidate::new("p-4", Span::new(4, 7).expect("span is ordered")),
        ];
        let mut compiler = Compiler::new(CompilerConfig::new());
        let output = compiler.compose(CompositionInput {
            source: &source,
            selector: ".button",
            candidates: &candidates,
        });
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

        let mut document = windrust_css_ir::CssDocument::new();
        for rule in &output.rules {
            document.push(rule.clone());
        }
        let minified = document.to_css(CssSerializationMode::Minified);
        assert_eq!(minified, ".button{padding:2rem;}.button{padding:1rem;}");
        let pretty = document.to_css(CssSerializationMode::Pretty);
        assert!(
            pretty.find("padding: 2rem").expect(&pretty)
                < pretty.find("padding: 1rem").expect(&pretty)
        );

        let mut normal = windrust_css_ir::CssDocument::new();
        normal.push(windrust_css_ir::CssRule::style(
            windrust_css_ir::OrderKey::new(0, 0, 20, 1),
            ".late-order",
            vec![windrust_css_ir::CssDeclaration::new("padding", "2rem")],
        ));
        normal.push(windrust_css_ir::CssRule::style(
            windrust_css_ir::OrderKey::new(0, 0, 10, 0),
            ".early-order",
            vec![windrust_css_ir::CssDeclaration::new("padding", "1rem")],
        ));
        let normal_css = normal.to_css(CssSerializationMode::Minified);
        assert!(
            normal_css.find(".early-order").expect(&normal_css)
                < normal_css.find(".late-order").expect(&normal_css)
        );
    }

    #[test]
    fn explain_validate_and_capabilities_are_registry_backed() {
        let compiler = Compiler::new(CompilerConfig::new());
        let explained = compiler.explain_candidate("md:hover:bg-red-500/50!");

        assert_eq!(explained.status, super::ResolutionStatus::Valid);
        assert!(explained.css.as_deref().is_some_and(|css| css.contains("50%")));
        assert_eq!(explained.grammar_version, windrust_syntax::GRAMMAR_VERSION);
        assert_eq!(explained.normalized, "md:hover:bg-red-500/50!");
        assert!(explained.provenance.iter().any(|entry| entry.kind == "utility"));
        assert!(explained.provenance.iter().any(|entry| entry.key == "color:red-500"
            && entry.detail.as_deref() == Some("resolved to #ef4444")));

        let invalid = compiler.validate(super::ExplainRequest::new("unknown-utility"));
        assert!(!invalid.valid);
        assert_eq!(invalid.status, super::ResolutionStatus::Unresolved);
        assert!(!invalid.alternatives.is_empty());

        let typo = compiler.validate(super::ExplainRequest::new("bg-reed-500"));
        assert!(typo.alternatives.iter().any(|alternative| {
            alternative.candidate == "bg-red-500"
                && alternative.reason.contains("color theme value")
        }));

        let manifest = compiler.capability_manifest();
        assert!(manifest
            .utilities
            .iter()
            .any(|utility| utility.names.iter().any(|name| name == "p")));
        assert!(manifest
            .variants
            .iter()
            .any(|variant| variant.names.iter().any(|name| name == "hover")));
        assert!(compiler.capability_manifest_json().contains("grammar_version"));
    }

    #[test]
    fn generated_capability_schema_describes_manifest_items() {
        let compiler = Compiler::new(CompilerConfig::new());
        let artifacts = compiler.generated_artifacts();
        let schema: serde_json::Value =
            serde_json::from_str(&artifacts.schema_json).expect("generated schema is valid JSON");

        assert_eq!(schema["$schema"], "https://json-schema.org/draft/2020-12/schema");
        assert_eq!(schema["$id"], "https://utilitycss.dev/schema/capabilities-v1.json");
        assert_eq!(schema["properties"]["utilities"]["items"]["$ref"], "#/$defs/utilityDescriptor");
        assert_eq!(schema["properties"]["variants"]["items"]["$ref"], "#/$defs/variantDescriptor");
        assert_eq!(
            schema["$defs"]["modifierSchema"]["properties"]["kind"]["$ref"],
            "#/$defs/modifierKind"
        );
        assert_eq!(schema["$defs"]["valueSchema"]["properties"]["allowed_values"]["type"], "array");
        assert!(schema["required"]
            .as_array()
            .is_some_and(|fields| { fields.iter().any(|field| field == "browser_target") }));
    }

    #[test]
    fn previews_class_lists_without_mutating_compiler_sources() {
        let compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        let output = compiler
            .preview_class_list(
                "flex  p-4\np-4 p-[] bg-[url('/image with space.png')] hover:bg-red-500",
            )
            .expect("class list fits the source model");

        assert!(output.css().contains(".flex{display:flex;}"));
        assert_eq!(output.css().matches(".p-4{").count(), 1);
        assert!(output.css().contains("url('/image with space.png')"));
        assert!(output.css().contains(".hover\\:bg-red-500:hover{"));
        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "syntax.empty-arbitrary-value"));
        assert_eq!(compiler.source_count(), 0);
    }

    #[test]
    fn preview_class_list_preserves_literal_token_boundaries() {
        let compiler = Compiler::new(
            CompilerConfig::new().with_serialization_mode(CssSerializationMode::Minified),
        );
        let output = compiler.preview_class_list("flex,p-4 []").expect("class list is valid input");

        assert!(!output.css().contains(".flex{"));
        assert!(!output.css().contains(".p-4{"));
        assert!(!output.diagnostics().is_empty());
    }

    #[test]
    fn completion_and_hover_are_not_hand_maintained_lists() {
        let compiler = Compiler::new(CompilerConfig::new());
        assert!(compiler.completions("grid").iter().any(|item| item.label == "grid"));
        assert!(compiler.completions("flex").iter().any(|item| item.label == "flex"));
        assert!(compiler.completions("border-t").iter().any(|item| item.label == "border-t"));
        assert!(compiler.completions("hover").iter().any(|item| item.label == "hover:"));
        let hover = compiler.hover("p-4").expect("valid candidates have hover data");
        assert!(hover.css.as_deref().is_some_and(|css| css.contains("padding")));
    }

    #[test]
    fn safari_target_reports_viewport_units_in_media_preconditions() {
        let compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        let explanation = compiler.explain_candidate("min-[100dvh]:p-4");

        assert!(explanation
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "browser.unsupported-feature"
                && diagnostic.message.contains("viewport-unit-variants")));
    }

    #[test]
    fn safari_target_does_not_require_features_in_negated_supports_fallbacks() {
        let compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        let explanation = compiler.explain_candidate("[@supports(not(height:100dvh))]:p-4");

        assert!(!explanation
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "browser.unsupported-feature"
                && diagnostic.message.contains("viewport-unit-variants")));
    }

    #[test]
    fn browser_target_reports_unsupported_features_without_dropping_css() {
        let compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        let explanation = compiler.explain_candidate("bg-red-500/50");

        assert_eq!(explanation.status, super::ResolutionStatus::UnsupportedBrowser);
        assert!(explanation.css.as_deref().is_some_and(|css| css.contains("color-mix")));
        assert_eq!(explanation.diagnostics[0].code, "browser.unsupported-feature");
        assert_eq!(explanation.browser_target, "safari-15");
    }
    #[test]
    fn custom_container_definitions_do_not_emit_builtin_media_rules() {
        let mut utilities = UtilityRegistry::new();
        utilities
            .register("container", UtilityDefinition::static_declaration("display", "grid", 9));
        let compiler = Compiler::new(CompilerConfig::new().with_utility_registry(utilities));
        let explanation = compiler.explain(ExplainRequest::new("container"));

        assert_eq!(explanation.css.as_deref(), Some(".container{display:grid;}"));
    }

    #[test]
    fn reverse_layout_variables_use_the_low_precedence_reset() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="space-x-reverse md:space-x-8"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();

        assert!(css.contains("--tw-space-x-reverse:0;"));
        assert_eq!(css.matches("--tw-space-x-reverse:0").count(), 1);
    }

    #[test]
    fn numeric_font_reset_orders_before_composed_options() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="sm:normal-nums sm:lining-nums sm:tabular-nums"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        let reset = css.find("font-variant-numeric:normal").expect("reset is emitted");
        let lining = css.find("--tw-numeric-figure:lining-nums").expect("lining is emitted");
        let tabular = css.find("--tw-numeric-spacing:tabular-nums").expect("tabular is emitted");

        assert!(reset < lining, "reset must precede lining numerals: {css}");
        assert!(reset < tabular, "reset must precede tabular numerals: {css}");
    }

    #[test]
    fn font_variant_shorthand_orders_before_numeric_reset() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="font-variant-[small-caps_tabular-nums] normal-nums"></div>"#,
            ))
            .expect("source ID is valid");
        let css = compiler.build().css().to_owned();
        let shorthand =
            css.find("font-variant:small-caps tabular-nums").expect("shorthand is emitted");
        let reset = css.find("font-variant-numeric:normal").expect("reset is emitted");

        assert!(shorthand < reset, "shorthand must precede the numeric reset: {css}");
    }

    #[test]
    fn custom_object_classes_do_not_fail_builds() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="object object-thumbnail object-left"></div>"#,
            ))
            .expect("source ID is valid");
        let output = compiler.build();

        assert_eq!(output.diagnostics().len(), 0);
        assert!(output.css().contains(".object-left{object-position:left;}"));
        assert!(!output.css().contains("object-position:thumbnail"));
    }

    #[test]
    fn custom_classes_matching_bare_dynamic_families_do_not_fail_builds() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="tab object content"></div>"#,
            ))
            .expect("source ID is valid");
        let output = compiler.build();

        assert_eq!(output.diagnostics().len(), 0);
        assert!(!output.css().contains("tab-size"));
    }

    #[test]
    fn incomplete_dynamic_families_with_variants_or_importance_still_fail_builds() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="hover:tab tab!"></div>"#,
            ))
            .expect("source ID is valid");
        let output = compiler.build();

        assert_eq!(output.diagnostics().len(), 2);
        assert!(output
            .diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.code().as_str() == "utility.missing-value"));
    }

    #[test]
    fn bare_flex_defaults_and_custom_content_classes_do_not_fail_builds() {
        let mut compiler = Compiler::new(CompilerConfig::new());
        compiler
            .update_source(SourceInput::new(
                SourceId::new("src/app.html"),
                r#"<div class="content grow shrink"></div>"#,
            ))
            .expect("source ID is valid");
        let output = compiler.build();

        assert_eq!(output.diagnostics().len(), 0);
        assert!(output.css().contains(".grow{flex-grow:1;}"));
        assert!(output.css().contains(".shrink{flex-shrink:1;}"));
        assert!(!output.css().contains("content:"));
    }
}
