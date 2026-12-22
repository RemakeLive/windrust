//! Versioned, runtime-independent transport types for compiler hosts.
//!
//! The protocol keeps bindings and external processes on a compact plain-data surface. It does
//! not expose the compiler's internal AST or CSS IR types.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{collections::BTreeMap, error::Error, fmt};

use serde::{Deserialize, Deserializer, Serialize};
use windrust_compiler::{
    CandidateInput, CapabilityManifest, CompatibilityProfile, CompileOutput, Compiler,
    CompilerConfig, CompilerError, ExplainRequest, ExplainResult, SourceInput, ValidationResult,
    MAX_ADAPTER_CANDIDATES,
};
use windrust_config::{parse_css, parse_json, ConfigError};
use windrust_css_ir::CssSerializationMode;
use windrust_diagnostics::{Diagnostic, Severity};
use windrust_scanner::ExtractionMode;
use windrust_span::{SourceId, Span};

/// Legacy request/response schema version used by [`ProtocolSession::handle`].
pub const PROTOCOL_VERSION: u16 = 2;

/// Request the camelCase, typed response schema at initialization.
pub const PROTOCOL_VERSION_V3: u16 = 3;

/// Maximum raw JSON request length or combined string payload of a typed request, in bytes.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// Maximum explicitly supplied candidates in one source update.
pub const MAX_REQUEST_CANDIDATES: usize = MAX_ADAPTER_CANDIDATES;

/// Maximum distinct sources retained by a protocol session.
pub const MAX_SESSION_SOURCES: usize = 4_096;

/// Maximum combined retained source update payload in bytes.
pub const MAX_SESSION_BYTES: usize = 128 * 1024 * 1024;

/// A candidate supplied by an AST-assisted host extractor.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolCandidate {
    /// Candidate text, which MUST match the source span exactly.
    pub raw: String,
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
    /// Optional extraction mode supplied by an AST/static host.
    #[serde(rename = "extractionMode", default, skip_serializing_if = "Option::is_none")]
    pub extraction_mode: Option<String>,
    /// Whether the exact source slice contains HTML attribute character references.
    #[serde(rename = "htmlAttribute", default, skip_serializing_if = "Option::is_none")]
    pub html_attribute: Option<bool>,
}

/// A versioned compiler request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProtocolRequest {
    /// Starts or resets a compiler session.
    Initialize {
        /// Request schema version.
        #[serde(rename = "protocolVersion")]
        protocol_version: u16,
        /// Optional override of CSS formatting from the supplied configuration.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pretty: Option<bool>,
        /// Optional declarative JSON or CSS configuration text.
        #[serde(rename = "configSource", default, skip_serializing_if = "Option::is_none")]
        config_source: Option<String>,
    },
    /// Inserts or replaces one source unit.
    UpdateSource {
        /// Stable source identity.
        id: String,
        /// Optional path metadata.
        path: Option<String>,
        /// Source content.
        content: String,
        /// Optional statically extracted candidates.
        #[serde(default)]
        candidates: Option<Vec<ProtocolCandidate>>,
    },
    /// Removes one source unit.
    RemoveSource {
        /// Stable source identity.
        id: String,
    },
    /// Builds the current source set.
    #[serde(deserialize_with = "deserialize_empty_payload")]
    Build,
    /// Explains one candidate without mutating the compiler session.
    Explain {
        /// Candidate source text.
        candidate: String,
        /// Optional report label. Defaults to the active preset. Use `custom:<name>` for a custom label.
        #[serde(default)]
        compatibility: Option<String>,
    },
    /// Validates one candidate without emitting a stylesheet.
    Validate {
        /// Candidate source text.
        candidate: String,
        /// Optional report label. Defaults to the active preset. Use `custom:<name>` for a custom label.
        #[serde(default)]
        compatibility: Option<String>,
    },
    /// Returns the active registry, grammar, theme, and diagnostic manifest.
    #[serde(deserialize_with = "deserialize_empty_payload")]
    Capabilities,
    /// Removes all sources and cached semantic results.
    #[serde(deserialize_with = "deserialize_empty_payload")]
    Reset,
}

/// A structured diagnostic transported across process or runtime boundaries.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolDiagnostic {
    /// Stable severity name.
    pub severity: String,
    /// Stable diagnostic code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional source identity.
    pub source: Option<String>,
    /// Optional start byte offset.
    pub start: Option<u32>,
    /// Optional exclusive end byte offset.
    pub end: Option<u32>,
    /// Optional actionable help text.
    pub help: Option<String>,
    /// Optional longer explanation.
    #[serde(default)]
    pub explanation: Option<String>,
    /// Deterministic replacement suggestions.
    #[serde(default)]
    pub suggestions: Vec<String>,
}

/// Build counters transported across process or runtime boundaries.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolStats {
    /// Number of source units scanned on updates.
    pub sources_scanned: u64,
    /// Number of source bytes scanned on updates.
    pub bytes_scanned: u64,
    /// Number of candidate occurrences found on updates.
    pub candidates_found: u64,
    /// Number of unique active candidates.
    pub unique_candidates: u64,
    /// Number of candidates parsed on this build.
    pub candidates_parsed: u64,
    /// Number of active candidates served from cache.
    pub cache_hits: u64,
    /// Number of active rules emitted.
    pub rules_generated: u64,
    /// Number of cached candidate rules removed from active references.
    pub rules_removed: u64,
}

/// A compiler build result transported across process or runtime boundaries.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolBuildResult {
    /// Serialized CSS output.
    pub css: String,
    /// Structured diagnostics.
    pub diagnostics: Vec<ProtocolDiagnostic>,
    /// Build counters.
    pub stats: ProtocolStats,
}

/// A versioned compiler response.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProtocolResponse {
    /// Session initialization succeeded.
    Initialized {
        /// Active schema version.
        #[serde(rename = "protocolVersion")]
        protocol_version: u16,
    },
    /// Source update succeeded.
    #[serde(deserialize_with = "deserialize_empty_payload")]
    Updated,
    /// Source removal completed.
    Removed {
        /// Whether a source with that identity existed.
        existed: bool,
    },
    /// Build completed.
    Build {
        /// Build result.
        result: ProtocolBuildResult,
    },
    /// Candidate explanation completed.
    Explained {
        /// Serialized explanation payload.
        result: serde_json::Value,
    },
    /// Candidate validation completed.
    Validated {
        /// Serialized validation payload.
        result: serde_json::Value,
    },
    /// Capability manifest returned.
    Capabilities {
        /// Serialized capability payload.
        result: serde_json::Value,
    },
    /// All sources and caches were cleared.
    #[serde(deserialize_with = "deserialize_empty_payload")]
    Reset,
}

// Both wire versions consume these compiler values before projecting them at the boundary.
enum Response {
    Initialized(u16),
    Updated,
    Removed(bool),
    Build(CompileOutput),
    Explained(Box<ExplainResult>),
    Validated(ValidationResult),
    Capabilities(CapabilityManifest),
    Reset,
}

// Serde's internally tagged unit variants otherwise ignore extra fields even
// when the enum denies unknown fields.
fn deserialize_empty_payload<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    Empty::deserialize(deserializer).map(|_| ())
}

/// Errors raised while decoding or handling protocol messages.
#[derive(Debug)]
pub enum ProtocolError {
    /// The input JSON was invalid.
    InvalidJson(String),
    /// The requested schema version is unsupported.
    UnsupportedVersion(u16),
    /// A request requiring a compiler arrived before initialization.
    NotInitialized,
    /// The initialization configuration could not be parsed or validated.
    InvalidConfig(ConfigError),
    /// The JSON message or typed string payload exceeded the request byte limit.
    RequestTooLarge {
        /// Rejected request length in bytes.
        length: usize,
    },
    /// A source update supplied too many candidates.
    TooManyCandidates {
        /// Number of supplied candidates.
        count: usize,
    },
    /// The selected response schema differs from the initialized session.
    VersionMismatch {
        /// Negotiated protocol version.
        negotiated: u16,
        /// Schema requested by the entry point.
        requested: u16,
    },
    /// Adding a distinct source would exceed the session source limit.
    TooManySources,
    /// Retaining the update would exceed the session byte limit.
    SessionTooLarge {
        /// Combined retained bytes after the proposed update.
        length: usize,
    },
    /// The compiler rejected a request.
    Compiler(CompilerError),
    /// A candidate used an invalid half-open span.
    InvalidCandidateSpan {
        /// Inclusive start byte offset.
        start: u32,
        /// Exclusive end byte offset.
        end: u32,
    },
    /// A host supplied an unknown extraction mode.
    InvalidExtractionMode(String),
    /// A host supplied an unknown or malformed compatibility label.
    InvalidCompatibilityProfile(windrust_compiler::CompatibilityProfileError),
    /// A response could not be serialized.
    Serialization(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => write!(formatter, "invalid protocol JSON: {message}"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported protocol version {version}")
            }
            Self::NotInitialized => formatter.write_str("protocol session is not initialized"),
            Self::InvalidConfig(error) => write!(formatter, "invalid protocol configuration: {error}"),
            Self::RequestTooLarge { length } => {
                write!(formatter, "protocol request exceeds {MAX_REQUEST_BYTES} bytes ({length} bytes)")
            }
            Self::TooManyCandidates { count } => write!(
                formatter,
                "protocol source update exceeds {MAX_REQUEST_CANDIDATES} candidates ({count} supplied)"
            ),
            Self::VersionMismatch { negotiated, requested } => write!(
                formatter, "protocol session negotiated v{negotiated}, not v{requested}"
            ),
            Self::TooManySources => write!(formatter, "protocol session exceeds {MAX_SESSION_SOURCES} sources"),
            Self::SessionTooLarge { length } => write!(
                formatter, "protocol session exceeds {MAX_SESSION_BYTES} retained bytes ({length} bytes)"
            ),
            Self::Compiler(error) => error.fmt(formatter),
            Self::InvalidCandidateSpan { start, end } => {
                write!(formatter, "candidate span {start}..{end} does not identify the supplied text as a valid source byte range")
            }
            Self::InvalidExtractionMode(mode) => {
                write!(formatter, "unknown extraction mode `{mode}`")
            }
            Self::InvalidCompatibilityProfile(error) => error.fmt(formatter),
            Self::Serialization(message) => {
                write!(formatter, "protocol serialization failed: {message}")
            }
        }
    }
}

impl Error for ProtocolError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidConfig(error) => Some(error),
            Self::InvalidCompatibilityProfile(error) => Some(error),
            Self::Compiler(error) => Some(error),
            _ => None,
        }
    }
}

impl From<CompilerError> for ProtocolError {
    fn from(error: CompilerError) -> Self {
        match error {
            CompilerError::InvalidCandidateSpan { span, .. } => {
                Self::InvalidCandidateSpan { start: span.start(), end: span.end() }
            }
            error => Self::Compiler(error),
        }
    }
}

/// A stateful request handler for line-oriented or embedded protocol users.
#[derive(Debug, Default)]
pub struct ProtocolSession {
    compiler: Option<Compiler>,
    protocol_version: Option<u16>,
    source_lengths: BTreeMap<SourceId, usize>,
    source_bytes: usize,
}

impl ProtocolSession {
    /// Creates an uninitialized protocol session.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            compiler: None,
            protocol_version: None,
            source_lengths: BTreeMap::new(),
            source_bytes: 0,
        }
    }

    /// Handles one typed request using the legacy v2 response schema.
    pub fn handle(&mut self, request: ProtocolRequest) -> Result<ProtocolResponse, ProtocolError> {
        self.execute(request, PROTOCOL_VERSION)?.try_into()
    }

    /// Handles one typed request using the v3 response schema.
    pub fn handle_v3(&mut self, request: ProtocolRequest) -> Result<v3::Response, ProtocolError> {
        self.execute(request, PROTOCOL_VERSION_V3).map(v3::Response::from_compiler)
    }

    fn execute(
        &mut self,
        request: ProtocolRequest,
        schema_version: u16,
    ) -> Result<Response, ProtocolError> {
        let length = validate_request_size(&request)?;
        if !matches!(request, ProtocolRequest::Initialize { .. }) {
            if let Some(negotiated) =
                self.protocol_version.filter(|version| *version != schema_version)
            {
                return Err(ProtocolError::VersionMismatch {
                    negotiated,
                    requested: schema_version,
                });
            }
        }
        match request {
            ProtocolRequest::Initialize { protocol_version, pretty, config_source } => {
                if protocol_version != schema_version {
                    return Err(ProtocolError::UnsupportedVersion(protocol_version));
                }
                let mut config = CompilerConfig::new();
                if let Some(source) = config_source.as_deref() {
                    let parsed = if source.trim_start().starts_with('{') {
                        parse_json(source)
                    } else {
                        parse_css(source)
                    }
                    .map_err(ProtocolError::InvalidConfig)?;
                    config = config
                        .with_serialization_mode(parsed.serialization_mode())
                        .with_browser_target(parsed.browser_target())
                        .with_theme(parsed.theme().clone())
                        .with_utility_registry(parsed.utilities().clone())
                        .with_variant_registry(parsed.variants().clone())
                        .with_preset_name(parsed.preset().name());
                }
                if let Some(pretty) = pretty {
                    let mode = if pretty {
                        CssSerializationMode::Pretty
                    } else {
                        CssSerializationMode::Minified
                    };
                    config = config.with_serialization_mode(mode);
                }
                self.compiler = Some(Compiler::new(config));
                self.protocol_version = Some(protocol_version);
                self.source_lengths.clear();
                self.source_bytes = 0;
                Ok(Response::Initialized(protocol_version))
            }
            ProtocolRequest::UpdateSource { id, path, content, candidates } => {
                let compiler = self.compiler.as_mut().ok_or(ProtocolError::NotInitialized)?;
                let source_id = SourceId::new(id);
                let previous_length = self.source_lengths.get(&source_id);
                if previous_length.is_none() && self.source_lengths.len() >= MAX_SESSION_SOURCES {
                    return Err(ProtocolError::TooManySources);
                }
                let source_bytes =
                    self.source_bytes - previous_length.copied().unwrap_or(0) + length;
                if source_bytes > MAX_SESSION_BYTES {
                    return Err(ProtocolError::SessionTooLarge { length: source_bytes });
                }
                let mut source = SourceInput::new(source_id.clone(), content);
                if let Some(path) = path {
                    source = source.with_path(path);
                }
                if let Some(candidates) = candidates {
                    let candidates = candidates
                        .into_iter()
                        .map(|candidate| {
                            let span = Span::new(candidate.start, candidate.end).ok_or(
                                ProtocolError::InvalidCandidateSpan {
                                    start: candidate.start,
                                    end: candidate.end,
                                },
                            )?;
                            let mode = match candidate.extraction_mode.as_deref() {
                                None => None,
                                Some(name) => {
                                    Some(ExtractionMode::parse(name).ok_or_else(|| {
                                        ProtocolError::InvalidExtractionMode(name.to_owned())
                                    })?)
                                }
                            };
                            let input = CandidateInput::new(candidate.raw, span)
                                .with_html_attribute(candidate.html_attribute.unwrap_or(false));
                            Ok(match mode {
                                Some(mode) => input.with_extraction_mode(mode),
                                None => input,
                            })
                        })
                        .collect::<Result<Vec<_>, ProtocolError>>()?;
                    compiler.update_source_with_candidates(source, candidates)?;
                } else {
                    compiler.update_source(source)?;
                }
                self.source_lengths.insert(source_id, length);
                self.source_bytes = source_bytes;
                Ok(Response::Updated)
            }
            ProtocolRequest::RemoveSource { id } => {
                let compiler = self.compiler.as_mut().ok_or(ProtocolError::NotInitialized)?;
                let source = SourceId::new(id);
                let existed = compiler.remove_source(&source);
                if let Some(length) = self.source_lengths.remove(&source) {
                    self.source_bytes -= length;
                }
                Ok(Response::Removed(existed))
            }
            ProtocolRequest::Build => {
                let compiler = self.compiler.as_mut().ok_or(ProtocolError::NotInitialized)?;
                Ok(Response::Build(compiler.build()))
            }
            ProtocolRequest::Explain { candidate, compatibility } => {
                let compiler = self.compiler.as_ref().ok_or(ProtocolError::NotInitialized)?;
                let request = ExplainRequest::new(&candidate).with_compatibility(
                    parse_compatibility(compatibility.as_deref(), compiler.config())?,
                );
                Ok(Response::Explained(Box::new(compiler.explain(request))))
            }
            ProtocolRequest::Validate { candidate, compatibility } => {
                let compiler = self.compiler.as_ref().ok_or(ProtocolError::NotInitialized)?;
                let request = ExplainRequest::new(&candidate).with_compatibility(
                    parse_compatibility(compatibility.as_deref(), compiler.config())?,
                );
                Ok(Response::Validated(compiler.validate(request)))
            }
            ProtocolRequest::Capabilities => {
                let compiler = self.compiler.as_ref().ok_or(ProtocolError::NotInitialized)?;
                Ok(Response::Capabilities(compiler.capability_manifest()))
            }
            ProtocolRequest::Reset => {
                let compiler = self.compiler.as_mut().ok_or(ProtocolError::NotInitialized)?;
                compiler.reset();
                self.source_lengths.clear();
                self.source_bytes = 0;
                Ok(Response::Reset)
            }
        }
    }

    /// Decodes one JSON request and encodes its typed response.
    ///
    /// Hosts that read a transport stream SHOULD enforce [MAX_REQUEST_BYTES]
    /// while framing incoming messages to avoid buffering oversized requests.
    pub fn handle_json(&mut self, input: &str) -> Result<String, ProtocolError> {
        validate_request_bytes(input.len())?;
        let request = serde_json::from_str(input)
            .map_err(|error| ProtocolError::InvalidJson(error.to_string()))?;
        let version = match &request {
            ProtocolRequest::Initialize { protocol_version, .. } => Some(*protocol_version),
            _ => self.protocol_version,
        };
        let response = if version == Some(PROTOCOL_VERSION_V3) {
            serde_json::to_string(&self.handle_v3(request)?)
        } else {
            serde_json::to_string(&self.handle(request)?)
        };
        response.map_err(serialization_error)
    }
}

impl TryFrom<Response> for ProtocolResponse {
    type Error = ProtocolError;

    fn try_from(response: Response) -> Result<Self, Self::Error> {
        Ok(match response {
            Response::Initialized(protocol_version) => Self::Initialized { protocol_version },
            Response::Updated => Self::Updated,
            Response::Removed(existed) => Self::Removed { existed },
            Response::Build(output) => Self::Build { result: build_result(&output) },
            Response::Explained(result) => Self::Explained {
                result: serde_json::to_value(result).map_err(serialization_error)?,
            },
            Response::Validated(result) => Self::Validated {
                result: serde_json::to_value(result).map_err(serialization_error)?,
            },
            Response::Capabilities(result) => Self::Capabilities {
                result: serde_json::to_value(result).map_err(serialization_error)?,
            },
            Response::Reset => Self::Reset,
        })
    }
}

fn serialization_error(error: serde_json::Error) -> ProtocolError {
    ProtocolError::Serialization(error.to_string())
}

fn validate_request_bytes(length: usize) -> Result<(), ProtocolError> {
    if length > MAX_REQUEST_BYTES {
        return Err(ProtocolError::RequestTooLarge { length });
    }
    Ok(())
}

fn validate_request_size(request: &ProtocolRequest) -> Result<usize, ProtocolError> {
    let optional_len = |text: &Option<String>| text.as_deref().map_or(0, str::len);
    let length = match request {
        ProtocolRequest::Initialize { config_source, .. } => optional_len(config_source),
        ProtocolRequest::UpdateSource { id, path, content, candidates } => {
            let candidates = candidates.as_deref().unwrap_or_default();
            if candidates.len() > MAX_REQUEST_CANDIDATES {
                return Err(ProtocolError::TooManyCandidates { count: candidates.len() });
            }
            let length = id.len().saturating_add(optional_len(path)).saturating_add(content.len());
            candidates.iter().fold(length, |length, candidate| {
                length
                    .saturating_add(candidate.raw.len())
                    .saturating_add(optional_len(&candidate.extraction_mode))
            })
        }
        ProtocolRequest::RemoveSource { id } => id.len(),
        ProtocolRequest::Explain { candidate, compatibility }
        | ProtocolRequest::Validate { candidate, compatibility } => {
            candidate.len().saturating_add(optional_len(compatibility))
        }
        _ => 0,
    };
    validate_request_bytes(length)?;
    Ok(length)
}

fn parse_compatibility(
    name: Option<&str>,
    config: &CompilerConfig,
) -> Result<CompatibilityProfile, ProtocolError> {
    name.map(CompatibilityProfile::parse)
        .transpose()
        .map_err(ProtocolError::InvalidCompatibilityProfile)
        .map(|profile| profile.unwrap_or_else(|| config.compatibility_profile()))
}

fn build_result(output: &CompileOutput) -> ProtocolBuildResult {
    ProtocolBuildResult {
        css: output.css().to_owned(),
        diagnostics: output.diagnostics().iter().map(protocol_diagnostic).collect(),
        stats: protocol_stats(output),
    }
}

fn protocol_stats(output: &CompileOutput) -> ProtocolStats {
    let stats = output.stats();
    ProtocolStats {
        sources_scanned: saturating_u64(stats.sources_scanned()),
        bytes_scanned: saturating_u64(stats.bytes_scanned()),
        candidates_found: saturating_u64(stats.candidates_found()),
        unique_candidates: saturating_u64(stats.unique_candidates()),
        candidates_parsed: saturating_u64(stats.candidates_parsed()),
        cache_hits: saturating_u64(stats.cache_hits()),
        rules_generated: saturating_u64(stats.rules_generated()),
        rules_removed: saturating_u64(stats.rules_removed()),
    }
}

fn protocol_diagnostic(diagnostic: &Diagnostic) -> ProtocolDiagnostic {
    ProtocolDiagnostic {
        severity: severity_name(diagnostic.severity()).to_owned(),
        code: diagnostic.code().to_string(),
        message: diagnostic.message().to_owned(),
        source: diagnostic.source().map(ToString::to_string),
        start: diagnostic.span().map(Span::start),
        end: diagnostic.span().map(Span::end),
        help: diagnostic.help().map(str::to_owned),
        explanation: diagnostic.explanation().map(str::to_owned),
        suggestions: diagnostic
            .suggestions()
            .iter()
            .map(|suggestion| suggestion.replacement.clone())
            .collect(),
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

fn saturating_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

pub mod v3 {
    //! Protocol v3 response models. Their field names are independent of compiler serialization.

    use serde::{Deserialize, Serialize};
    use windrust_diagnostics::Diagnostic as CompilerDiagnostic;
    use windrust_span::Span;

    use super::{
        deserialize_empty_payload, protocol_stats, severity_name, Response as CompilerResponse,
    };

    /// Response for a session initialized with `protocolVersion: 3`.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
    pub enum Response {
        /// Session initialization succeeded.
        Initialized {
            /// Active schema version.
            #[serde(rename = "protocolVersion")]
            protocol_version: u16,
        },
        /// Source update succeeded.
        #[serde(deserialize_with = "deserialize_empty_payload")]
        Updated,
        /// Source removal completed.
        Removed {
            /// Whether a source with that identity existed.
            existed: bool,
        },
        /// Build completed.
        Build {
            /// Stylesheet, diagnostics and counters.
            result: BuildResult,
        },
        /// Candidate explanation completed.
        Explained {
            /// Candidate resolution and its provenance.
            result: Box<Explanation>,
        },
        /// Candidate validation completed.
        Validated {
            /// Candidate validity and corrections.
            result: Validation,
        },
        /// Capability manifest returned.
        Capabilities {
            /// Registered utility, variant and theme metadata.
            result: Capabilities,
        },
        /// All sources and caches were cleared.
        #[serde(deserialize_with = "deserialize_empty_payload")]
        Reset,
    }

    impl Response {
        pub(super) fn from_compiler(response: CompilerResponse) -> Self {
            match response {
                CompilerResponse::Initialized(protocol_version) => {
                    Self::Initialized { protocol_version }
                }
                CompilerResponse::Updated => Self::Updated,
                CompilerResponse::Removed(existed) => Self::Removed { existed },
                CompilerResponse::Build(output) => Self::Build {
                    result: BuildResult {
                        css: output.css().to_owned(),
                        diagnostics: output
                            .diagnostics()
                            .iter()
                            .map(BuildDiagnostic::from)
                            .collect(),
                        stats: protocol_stats(&output).into(),
                    },
                },
                CompilerResponse::Explained(result) => {
                    Self::Explained { result: Box::new((*result).into()) }
                }
                CompilerResponse::Validated(result) => Self::Validated { result: result.into() },
                CompilerResponse::Capabilities(result) => {
                    Self::Capabilities { result: result.into() }
                }
                CompilerResponse::Reset => Self::Reset,
            }
        }
    }

    /// Compiled CSS and information about the build.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct BuildResult {
        /// Serialized stylesheet.
        pub css: String,
        /// Structured compiler diagnostics.
        pub diagnostics: Vec<BuildDiagnostic>,
        /// Work performed during the build.
        pub stats: Stats,
    }

    /// A build diagnostic with source location and contextual fixes.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct BuildDiagnostic {
        /// Severity name.
        pub severity: String,
        /// Stable diagnostic code.
        pub code: String,
        /// Human-readable message.
        pub message: String,
        /// Optional source identity.
        pub source: Option<String>,
        /// Inclusive start byte offset.
        pub start: Option<u32>,
        /// Exclusive end byte offset.
        pub end: Option<u32>,
        /// Optional corrective help.
        pub help: Option<String>,
        /// Optional longer explanation.
        pub explanation: Option<String>,
        /// Deterministic replacement suggestions with reasons.
        pub suggestions: Vec<Replacement>,
    }

    impl From<&CompilerDiagnostic> for BuildDiagnostic {
        fn from(diagnostic: &CompilerDiagnostic) -> Self {
            Self {
                severity: severity_name(diagnostic.severity()).to_owned(),
                code: diagnostic.code().to_string(),
                message: diagnostic.message().to_owned(),
                source: diagnostic.source().map(ToString::to_string),
                start: diagnostic.span().map(Span::start),
                end: diagnostic.span().map(Span::end),
                help: diagnostic.help().map(str::to_owned),
                explanation: diagnostic.explanation().map(str::to_owned),
                suggestions: diagnostic
                    .suggestions()
                    .iter()
                    .map(|suggestion| Replacement {
                        replacement: suggestion.replacement.clone(),
                        reason: suggestion.description.clone(),
                    })
                    .collect(),
            }
        }
    }

    /// Suggested replacement with an explanation.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Replacement {
        /// Suggested replacement text.
        pub replacement: String,
        /// Why the replacement was suggested.
        pub reason: String,
    }

    /// A half-open range of UTF-8 byte offsets.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ByteSpan {
        /// Inclusive start byte offset.
        pub start: u32,
        /// Exclusive end byte offset.
        pub end: u32,
    }

    impl From<Span> for ByteSpan {
        fn from(span: Span) -> Self {
            Self { start: span.start(), end: span.end() }
        }
    }

    /// Build counters transported across process or runtime boundaries.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Stats {
        /// Number of source units scanned on updates.
        pub sources_scanned: u64,
        /// Number of source bytes scanned on updates.
        pub bytes_scanned: u64,
        /// Number of candidate occurrences found on updates.
        pub candidates_found: u64,
        /// Number of unique active candidates.
        pub unique_candidates: u64,
        /// Number of candidates parsed on this build.
        pub candidates_parsed: u64,
        /// Number of active candidates served from cache.
        pub cache_hits: u64,
        /// Number of active rules emitted.
        pub rules_generated: u64,
        /// Number of cached candidate rules removed from active references.
        pub rules_removed: u64,
    }

    impl From<super::ProtocolStats> for Stats {
        fn from(value: super::ProtocolStats) -> Self {
            let super::ProtocolStats {
                sources_scanned,
                bytes_scanned,
                candidates_found,
                unique_candidates,
                candidates_parsed,
                cache_hits,
                rules_generated,
                rules_removed,
            } = value;
            Self {
                sources_scanned,
                bytes_scanned,
                candidates_found,
                unique_candidates,
                candidates_parsed,
                cache_hits,
                rules_generated,
                rules_removed,
            }
        }
    }

    /// Complete result of explaining one candidate.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Explanation {
        /// Original candidate text.
        pub candidate: String,
        /// Grammar version used to parse the candidate.
        pub grammar_version: u16,
        /// Owned parsed AST when syntax was valid.
        pub parsed: Option<ParsedCandidate>,
        /// Stable normalized candidate representation.
        pub normalized: String,
        /// Resolution classification.
        pub status: ResolutionStatus,
        /// CSS emitted for a valid candidate.
        pub css: Option<String>,
        /// Structured diagnostics.
        pub diagnostics: Vec<ExplainDiagnostic>,
        /// Ranked alternatives.
        pub alternatives: Vec<RankedSuggestion>,
        /// Semantic provenance entries.
        pub provenance: Vec<Provenance>,
        /// Compatibility profile used for this request.
        pub compatibility: String,
        /// Browser target used for compatibility analysis.
        pub browser_target: String,
    }

    impl From<windrust_compiler::ExplainResult> for Explanation {
        fn from(value: windrust_compiler::ExplainResult) -> Self {
            let windrust_compiler::ExplainResult {
                candidate,
                grammar_version,
                parsed,
                normalized,
                status,
                css,
                diagnostics,
                alternatives,
                provenance,
                compatibility,
                browser_target,
            } = value;
            Self {
                candidate,
                grammar_version,
                parsed: parsed.map(Into::into),
                normalized,
                status: status.into(),
                css,
                diagnostics: diagnostics.into_iter().map(Into::into).collect(),
                alternatives: alternatives.into_iter().map(Into::into).collect(),
                provenance: provenance.into_iter().map(Into::into).collect(),
                compatibility,
                browser_target,
            }
        }
    }

    /// Result of validating one candidate against a compiled configuration.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Validation {
        /// Candidate text.
        pub candidate: String,
        /// Whether the candidate is valid and emitted.
        pub valid: bool,
        /// Resolution classification.
        pub status: ResolutionStatus,
        /// Structured diagnostics.
        pub diagnostics: Vec<ExplainDiagnostic>,
        /// Ranked corrections.
        pub alternatives: Vec<RankedSuggestion>,
    }

    impl From<windrust_compiler::ValidationResult> for Validation {
        fn from(value: windrust_compiler::ValidationResult) -> Self {
            let windrust_compiler::ValidationResult {
                candidate,
                valid,
                status,
                diagnostics,
                alternatives,
            } = value;
            Self {
                candidate,
                valid,
                status: status.into(),
                diagnostics: diagnostics.into_iter().map(Into::into).collect(),
                alternatives: alternatives.into_iter().map(Into::into).collect(),
            }
        }
    }

    /// A serializable diagnostic view used by explain/validate and adapters.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ExplainDiagnostic {
        /// Severity name.
        pub severity: String,
        /// Stable diagnostic code.
        pub code: String,
        /// Human-readable message.
        pub message: String,
        /// Optional source span.
        pub span: Option<ByteSpan>,
        /// Optional help text.
        pub help: Option<String>,
        /// Optional longer explanation.
        pub explanation: Option<String>,
        /// Deterministic suggestions.
        pub suggestions: Vec<RankedSuggestion>,
    }

    impl From<windrust_compiler::ExplainDiagnostic> for ExplainDiagnostic {
        fn from(value: windrust_compiler::ExplainDiagnostic) -> Self {
            let windrust_compiler::ExplainDiagnostic {
                severity,
                code,
                message,
                span,
                help,
                explanation,
                suggestions,
            } = value;
            Self {
                severity,
                code,
                message,
                span: span.map(Into::into),
                help,
                explanation,
                suggestions: suggestions.into_iter().map(Into::into).collect(),
            }
        }
    }

    /// A ranked correction suggestion for a candidate.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RankedSuggestion {
        /// Suggested candidate text.
        pub candidate: String,
        /// Lower scores are better.
        pub score: u32,
        /// Why this alternative was selected.
        pub reason: String,
    }

    impl From<windrust_compiler::ExplainSuggestion> for RankedSuggestion {
        fn from(value: windrust_compiler::ExplainSuggestion) -> Self {
            let windrust_compiler::ExplainSuggestion { candidate, score, reason } = value;
            Self { candidate, score, reason }
        }
    }

    /// Provenance describing which semantic source introduced a behavior.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Provenance {
        /// Source category (`utility`, `variant`, `theme`, or `preset`).
        pub kind: String,
        /// Stable source key.
        pub key: String,
        /// Optional detail.
        pub detail: Option<String>,
    }

    impl From<windrust_compiler::ProvenanceEntry> for Provenance {
        fn from(value: windrust_compiler::ProvenanceEntry) -> Self {
            let windrust_compiler::ProvenanceEntry { kind, key, detail } = value;
            Self { kind, key, detail }
        }
    }

    /// Machine-readable registry, grammar, theme, and diagnostics capabilities.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Capabilities {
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
        pub utilities: Vec<UtilityDescriptor>,
        /// Built-in variant descriptors.
        pub variants: Vec<VariantDescriptor>,
        /// Available theme tokens.
        pub theme: Vec<ThemeToken>,
        /// Stable diagnostic catalog.
        pub diagnostics: Vec<DiagnosticDescriptor>,
        /// Compatibility profiles exposed by this build.
        pub compatibility_profiles: Vec<String>,
        /// Extraction modes supported by the compiler facade.
        pub extraction_modes: Vec<String>,
        /// Browser target configured for this compiler instance.
        pub browser_target: String,
    }

    impl From<windrust_compiler::CapabilityManifest> for Capabilities {
        fn from(value: windrust_compiler::CapabilityManifest) -> Self {
            let windrust_compiler::CapabilityManifest {
                schema_version,
                grammar_version,
                grammar,
                compiler_version,
                active_preset,
                utilities,
                variants,
                theme,
                diagnostics,
                compatibility_profiles,
                extraction_modes,
                browser_target,
            } = value;
            Self {
                schema_version,
                grammar_version,
                grammar,
                compiler_version,
                active_preset,
                utilities: utilities.into_iter().map(Into::into).collect(),
                variants: variants.into_iter().map(Into::into).collect(),
                theme: theme.into_iter().map(Into::into).collect(),
                diagnostics: diagnostics.into_iter().map(Into::into).collect(),
                compatibility_profiles,
                extraction_modes,
                browser_target,
            }
        }
    }

    /// One stable diagnostic code in the capability manifest.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct DiagnosticDescriptor {
        /// Stable code.
        pub code: String,
        /// Default severity.
        pub severity: String,
        /// Short explanation.
        pub explanation: String,
    }

    impl From<windrust_compiler::DiagnosticDescriptor> for DiagnosticDescriptor {
        fn from(value: windrust_compiler::DiagnosticDescriptor) -> Self {
            let windrust_compiler::DiagnosticDescriptor { code, severity, explanation } = value;
            Self { code, severity, explanation }
        }
    }

    /// Portable syntax of one parsed candidate.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ParsedCandidate {
        /// Original candidate text.
        pub raw: String,
        /// Important marker state.
        pub important: Important,
        /// Variants in author order.
        pub variants: Vec<ParsedVariant>,
        /// Parsed base utility.
        pub utility: ParsedUtility,
    }

    impl From<windrust_syntax::CandidateAstOwned> for ParsedCandidate {
        fn from(value: windrust_syntax::CandidateAstOwned) -> Self {
            let windrust_syntax::CandidateAstOwned { raw, important, variants, utility } = value;
            Self {
                raw,
                important: important.into(),
                variants: variants.into_iter().map(Into::into).collect(),
                utility: utility.into(),
            }
        }
    }

    /// One parsed variant in a candidate.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ParsedVariant {
        /// Original variant segment.
        pub raw: String,
        /// Structural variant kind.
        pub kind: VariantKind,
    }

    impl From<windrust_syntax::VariantAstOwned> for ParsedVariant {
        fn from(value: windrust_syntax::VariantAstOwned) -> Self {
            let windrust_syntax::VariantAstOwned { raw, kind } = value;
            Self { raw, kind: kind.into() }
        }
    }

    /// The parsed utility after its variants.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ParsedUtility {
        /// Original utility segment.
        pub raw: String,
        /// Negative marker state.
        pub negative: bool,
        /// Utility family, or an empty string for arbitrary properties.
        pub family: String,
        /// Optional value.
        pub value: Option<ParsedValue>,
        /// Optional modifier.
        pub modifier: Option<ParsedValue>,
        /// Optional arbitrary property.
        pub arbitrary_property: Option<ParsedProperty>,
    }

    impl From<windrust_syntax::UtilityAstOwned> for ParsedUtility {
        fn from(value: windrust_syntax::UtilityAstOwned) -> Self {
            let windrust_syntax::UtilityAstOwned {
                raw,
                negative,
                family,
                value,
                modifier,
                arbitrary_property,
            } = value;
            Self {
                raw,
                negative,
                family,
                value: value.map(Into::into),
                modifier: modifier.map(Into::into),
                arbitrary_property: arbitrary_property.map(Into::into),
            }
        }
    }

    /// The contents of an arbitrary CSS declaration.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ParsedProperty {
        /// Complete content without the outer brackets.
        pub raw: String,
        /// CSS property name.
        pub property: String,
        /// CSS declaration value.
        pub value: ParsedValue,
    }

    impl From<windrust_syntax::ArbitraryPropertyAstOwned> for ParsedProperty {
        fn from(value: windrust_syntax::ArbitraryPropertyAstOwned) -> Self {
            let windrust_syntax::ArbitraryPropertyAstOwned { raw, property, value } = value;
            Self { raw, property, value: value.into() }
        }
    }

    /// Owned structural forms of a variant.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum VariantKind {
        /// A named variant and optional value.
        Named {
            /// Variant name.
            name: String,
            /// Optional value.
            value: Option<ParsedValue>,
            /// Optional slash-separated variant modifier.
            modifier: Option<String>,
        },
        /// An arbitrary selector variant.
        ArbitrarySelector {
            /// Selector content.
            selector: String,
        },
        /// An arbitrary at-rule variant.
        ArbitraryAtRule {
            /// At-rule name.
            name: String,
            /// At-rule prelude.
            prelude: String,
        },
    }

    impl From<windrust_syntax::VariantKindOwned> for VariantKind {
        fn from(value: windrust_syntax::VariantKindOwned) -> Self {
            match value {
                windrust_syntax::VariantKindOwned::Named { name, value, modifier } => {
                    Self::Named { name, value: value.map(Into::into), modifier }
                }
                windrust_syntax::VariantKindOwned::ArbitrarySelector { selector } => {
                    Self::ArbitrarySelector { selector }
                }
                windrust_syntax::VariantKindOwned::ArbitraryAtRule { name, prelude } => {
                    Self::ArbitraryAtRule { name, prelude }
                }
            }
        }
    }

    /// A named or structured value in a candidate.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum ParsedValue {
        /// A named value.
        Named(String),
        /// An untyped arbitrary value.
        Arbitrary {
            /// Raw bracketed value.
            raw: String,
            /// Inner content.
            content: String,
        },
        /// A typed arbitrary value.
        TypedArbitrary {
            /// Raw bracketed value.
            raw: String,
            /// Type hint.
            hint: String,
            /// Inner content.
            content: String,
        },
        /// A custom-property reference.
        CustomProperty {
            /// Raw parenthesized value.
            raw: String,
            /// Optional type hint.
            hint: Option<String>,
            /// Custom property name including `--`.
            name: String,
        },
        /// A numeric fraction.
        Fraction {
            /// Numerator.
            numerator: String,
            /// Denominator.
            denominator: String,
        },
    }

    impl From<windrust_syntax::ValueAstOwned> for ParsedValue {
        fn from(value: windrust_syntax::ValueAstOwned) -> Self {
            match value {
                windrust_syntax::ValueAstOwned::Named(inner) => Self::Named(inner),
                windrust_syntax::ValueAstOwned::Arbitrary { raw, content } => {
                    Self::Arbitrary { raw, content }
                }
                windrust_syntax::ValueAstOwned::TypedArbitrary { raw, hint, content } => {
                    Self::TypedArbitrary { raw, hint, content }
                }
                windrust_syntax::ValueAstOwned::CustomProperty { raw, hint, name } => {
                    Self::CustomProperty { raw, hint, name }
                }
                windrust_syntax::ValueAstOwned::Fraction { numerator, denominator } => {
                    Self::Fraction { numerator, denominator }
                }
            }
        }
    }

    /// The canonical important marker state.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum Important {
        /// No important marker was present.
        None,
        /// An important marker was present.
        Important,
    }

    impl From<windrust_syntax::ImportantAst> for Important {
        fn from(value: windrust_syntax::ImportantAst) -> Self {
            match value {
                windrust_syntax::ImportantAst::None => Self::None,
                windrust_syntax::ImportantAst::Important => Self::Important,
            }
        }
    }

    /// Resolution classification returned by explain and validation APIs.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum ResolutionStatus {
        /// Candidate parsed, resolved, and emitted successfully.
        Valid,
        /// Candidate syntax is invalid.
        InvalidSyntax,
        /// Candidate syntax is valid but no semantic definition resolved it.
        Unresolved,
        /// Candidate is accepted by the language but needs a browser capability warning.
        UnsupportedBrowser,
        /// Candidate uses deprecated compatibility behavior.
        Deprecated,
        /// Candidate exists only in a compatibility profile.
        CompatibilityOnly,
    }

    impl From<windrust_compiler::ResolutionStatus> for ResolutionStatus {
        fn from(value: windrust_compiler::ResolutionStatus) -> Self {
            match value {
                windrust_compiler::ResolutionStatus::Valid => Self::Valid,
                windrust_compiler::ResolutionStatus::InvalidSyntax => Self::InvalidSyntax,
                windrust_compiler::ResolutionStatus::Unresolved => Self::Unresolved,
                windrust_compiler::ResolutionStatus::UnsupportedBrowser => Self::UnsupportedBrowser,
                windrust_compiler::ResolutionStatus::Deprecated => Self::Deprecated,
                windrust_compiler::ResolutionStatus::CompatibilityOnly => Self::CompatibilityOnly,
            }
        }
    }

    /// Machine-readable metadata for one registered utility family.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct UtilityDescriptor {
        /// Stable semantic utility identifier.
        pub id: String,
        /// Canonical and alias names accepted by the registry.
        pub names: Vec<String>,
        /// Semantic category.
        pub category: UtilityCategory,
        /// Human-readable description.
        pub description: String,
        /// Primary value schema.
        pub value_schema: ValueSchema,
        /// Modifier schema.
        pub modifier_schema: ModifierSchema,
        /// Negative marker policy.
        pub negative_policy: NegativePolicy,
        /// Arbitrary value policy.
        pub arbitrary_policy: ArbitraryPolicy,
        /// Theme namespaces used by the utility.
        pub theme_namespaces: Vec<String>,
        /// CSS properties this family may emit.
        pub emitted_properties: Vec<String>,
        /// Custom-property dependencies emitted or consumed by this family.
        pub dependencies: Vec<String>,
        /// Stable ordering group.
        pub ordering_group: u32,
        /// Deterministic examples.
        pub examples: Vec<UtilityExample>,
        /// Documentation key.
        pub docs_key: String,
        /// Stability status.
        pub stability: Stability,
    }

    impl From<windrust_utilities::UtilityDescriptor> for UtilityDescriptor {
        fn from(value: windrust_utilities::UtilityDescriptor) -> Self {
            let windrust_utilities::UtilityDescriptor {
                id,
                names,
                category,
                description,
                value_schema,
                modifier_schema,
                negative_policy,
                arbitrary_policy,
                theme_namespaces,
                emitted_properties,
                dependencies,
                ordering_group,
                examples,
                docs_key,
                stability,
            } = value;
            Self {
                id: id.as_str().to_owned(),
                names,
                category: category.into(),
                description,
                value_schema: value_schema.into(),
                modifier_schema: modifier_schema.into(),
                negative_policy: negative_policy.into(),
                arbitrary_policy: arbitrary_policy.into(),
                theme_namespaces,
                emitted_properties: emitted_properties
                    .into_iter()
                    .map(|property| property.as_str().to_owned())
                    .collect(),
                dependencies,
                ordering_group,
                examples: examples.into_iter().map(Into::into).collect(),
                docs_key,
                stability: stability.into(),
            }
        }
    }

    /// A deterministic utility documentation example.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct UtilityExample {
        /// Candidate text.
        pub candidate: String,
        /// Human-readable meaning.
        pub description: String,
    }

    impl From<windrust_utilities::UtilityExample> for UtilityExample {
        fn from(value: windrust_utilities::UtilityExample) -> Self {
            let windrust_utilities::UtilityExample { candidate, description } = value;
            Self { candidate, description }
        }
    }

    /// Schema for a utility's primary value.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ValueSchema {
        /// Value namespace or primitive type.
        pub namespace: ValueNamespace,
        /// Whether the value is required.
        pub required: bool,
        /// Whether arbitrary bracketed values are accepted.
        pub arbitrary: ArbitraryPolicy,
        /// Finite named values accepted directly by the utility, when applicable.
        pub allowed_values: Vec<String>,
        /// Short human-readable description.
        pub description: String,
    }

    impl From<windrust_utilities::ValueSchema> for ValueSchema {
        fn from(value: windrust_utilities::ValueSchema) -> Self {
            let windrust_utilities::ValueSchema {
                namespace,
                required,
                arbitrary,
                allowed_values,
                description,
            } = value;
            Self {
                namespace: namespace.into(),
                required,
                arbitrary: arbitrary.into(),
                allowed_values,
                description,
            }
        }
    }

    /// Schema for a utility modifier after `/`.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ModifierSchema {
        /// Whether the modifier may be omitted.
        pub supported: bool,
        /// Whether the modifier must be present for this utility family.
        pub required: bool,
        /// Accepted modifier value kind.
        pub namespace: ValueNamespace,
        /// Semantic kind of the modifier value.
        pub kind: ModifierKind,
        /// Whether arbitrary bracketed modifier values are accepted.
        pub arbitrary: ArbitraryPolicy,
        /// Short human-readable description.
        pub description: String,
    }

    impl From<windrust_utilities::ModifierSchema> for ModifierSchema {
        fn from(value: windrust_utilities::ModifierSchema) -> Self {
            let windrust_utilities::ModifierSchema {
                supported,
                required,
                namespace,
                kind,
                arbitrary,
                description,
            } = value;
            Self {
                supported,
                required,
                namespace: namespace.into(),
                kind: kind.into(),
                arbitrary: arbitrary.into(),
                description,
            }
        }
    }

    /// High-level semantic category used by tooling and generated documentation.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum UtilityCategory {
        /// Layout, display, position, overflow, and containment.
        Layout,
        /// Flexbox and grid behavior.
        FlexGrid,
        /// Margins, padding, gaps, and dimensions.
        SpacingSizing,
        /// Fonts, text, lists, and content.
        Typography,
        /// Backgrounds, gradients, borders, and outlines.
        BackgroundBorder,
        /// Shadows, opacity, filters, masks, and compositing.
        Effects,
        /// Transforms, transitions, and animations.
        TransformsTransitions,
        /// Pointer, scrolling, selection, and accessibility behavior.
        Interactivity,
        /// Table and SVG presentation.
        TablesSvg,
        /// New or browser-sensitive CSS features.
        ModernCss,
        /// User-provided extension.
        Custom,
    }

    impl From<windrust_utilities::UtilityCategory> for UtilityCategory {
        fn from(value: windrust_utilities::UtilityCategory) -> Self {
            match value {
                windrust_utilities::UtilityCategory::Layout => Self::Layout,
                windrust_utilities::UtilityCategory::FlexGrid => Self::FlexGrid,
                windrust_utilities::UtilityCategory::SpacingSizing => Self::SpacingSizing,
                windrust_utilities::UtilityCategory::Typography => Self::Typography,
                windrust_utilities::UtilityCategory::BackgroundBorder => Self::BackgroundBorder,
                windrust_utilities::UtilityCategory::Effects => Self::Effects,
                windrust_utilities::UtilityCategory::TransformsTransitions => {
                    Self::TransformsTransitions
                }
                windrust_utilities::UtilityCategory::Interactivity => Self::Interactivity,
                windrust_utilities::UtilityCategory::TablesSvg => Self::TablesSvg,
                windrust_utilities::UtilityCategory::ModernCss => Self::ModernCss,
                windrust_utilities::UtilityCategory::Custom => Self::Custom,
            }
        }
    }

    /// Stability annotation exposed in capability manifests.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum Stability {
        /// Supported native behavior.
        Stable,
        /// Implemented but browser or language behavior may evolve.
        Experimental,
        /// Retained for migration and not recommended for new code.
        Deprecated,
        /// Only enabled by an explicit compatibility profile.
        CompatibilityOnly,
    }

    impl From<windrust_utilities::Stability> for Stability {
        fn from(value: windrust_utilities::Stability) -> Self {
            match value {
                windrust_utilities::Stability::Stable => Self::Stable,
                windrust_utilities::Stability::Experimental => Self::Experimental,
                windrust_utilities::Stability::Deprecated => Self::Deprecated,
                windrust_utilities::Stability::CompatibilityOnly => Self::CompatibilityOnly,
            }
        }
    }

    /// Policy for a utility's negative marker.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum NegativePolicy {
        /// A negative marker is rejected.
        Unsupported,
        /// A negative marker is lowered by negating the resolved value.
        Allowed,
    }

    impl From<windrust_utilities::NegativePolicy> for NegativePolicy {
        fn from(value: windrust_utilities::NegativePolicy) -> Self {
            match value {
                windrust_utilities::NegativePolicy::Unsupported => Self::Unsupported,
                windrust_utilities::NegativePolicy::Allowed => Self::Allowed,
            }
        }
    }

    /// Policy for bracketed arbitrary values.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum ArbitraryPolicy {
        /// Bracketed values are rejected.
        Unsupported,
        /// Bracketed values are accepted after CSS safety validation.
        Allowed,
        /// Bracketed values are accepted and may carry a type hint.
        Typed,
    }

    impl From<windrust_utilities::ArbitraryPolicy> for ArbitraryPolicy {
        fn from(value: windrust_utilities::ArbitraryPolicy) -> Self {
            match value {
                windrust_utilities::ArbitraryPolicy::Unsupported => Self::Unsupported,
                windrust_utilities::ArbitraryPolicy::Allowed => Self::Allowed,
                windrust_utilities::ArbitraryPolicy::Typed => Self::Typed,
            }
        }
    }

    /// Semantic kind of the value accepted after a utility modifier slash.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum ModifierKind {
        /// The utility does not accept a modifier.
        Unsupported,
        /// The modifier is a numeric value.
        Numeric,
        /// The modifier is a percentage value.
        Percentage,
        /// The modifier resolves through a theme namespace.
        ThemeBacked,
        /// The modifier is arbitrary validated CSS.
        Arbitrary,
        /// The modifier has utility-specific semantics.
        UtilitySpecific,
    }

    impl From<windrust_utilities::ModifierKind> for ModifierKind {
        fn from(value: windrust_utilities::ModifierKind) -> Self {
            match value {
                windrust_utilities::ModifierKind::Unsupported => Self::Unsupported,
                windrust_utilities::ModifierKind::Numeric => Self::Numeric,
                windrust_utilities::ModifierKind::Percentage => Self::Percentage,
                windrust_utilities::ModifierKind::ThemeBacked => Self::ThemeBacked,
                windrust_utilities::ModifierKind::Arbitrary => Self::Arbitrary,
                windrust_utilities::ModifierKind::UtilitySpecific => Self::UtilitySpecific,
            }
        }
    }

    /// Theme/value namespace consulted by a functional utility.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum ValueNamespace {
        /// No theme lookup; values are validated CSS or keywords.
        Raw,
        /// Spacing tokens and numeric spacing scale values.
        Spacing,
        /// Color tokens.
        Color,
        /// Width tokens and spacing scale values.
        Width,
        /// Height tokens and spacing scale values.
        Height,
        /// Border-radius tokens.
        Radius,
        /// Font-family tokens.
        FontFamily,
        /// Font-size tokens.
        FontSize,
        /// Line-height tokens.
        LineHeight,
        /// Letter-spacing tokens.
        LetterSpacing,
        /// Box-shadow tokens.
        Shadow,
        /// Inset box-shadow tokens.
        InsetShadow,
        /// Text-shadow tokens.
        TextShadow,
        /// Transition duration tokens.
        Duration,
        /// Easing tokens.
        Ease,
        /// Z-index tokens.
        ZIndex,
        /// Numeric values.
        Number,
        /// CSS length values.
        Length,
        /// Numeric lengths rendered in pixels.
        PixelLength,
        /// Percentage values.
        Percentage,
        /// Integer values.
        Integer,
        /// A finite set of CSS keyword/value pairs.
        Keyword,
    }

    impl From<windrust_utilities::ValueNamespace> for ValueNamespace {
        fn from(value: windrust_utilities::ValueNamespace) -> Self {
            match value {
                windrust_utilities::ValueNamespace::Raw => Self::Raw,
                windrust_utilities::ValueNamespace::Spacing => Self::Spacing,
                windrust_utilities::ValueNamespace::Color => Self::Color,
                windrust_utilities::ValueNamespace::Width => Self::Width,
                windrust_utilities::ValueNamespace::Height => Self::Height,
                windrust_utilities::ValueNamespace::Radius => Self::Radius,
                windrust_utilities::ValueNamespace::FontFamily => Self::FontFamily,
                windrust_utilities::ValueNamespace::FontSize => Self::FontSize,
                windrust_utilities::ValueNamespace::LineHeight => Self::LineHeight,
                windrust_utilities::ValueNamespace::LetterSpacing => Self::LetterSpacing,
                windrust_utilities::ValueNamespace::Shadow => Self::Shadow,
                windrust_utilities::ValueNamespace::InsetShadow => Self::InsetShadow,
                windrust_utilities::ValueNamespace::TextShadow => Self::TextShadow,
                windrust_utilities::ValueNamespace::Duration => Self::Duration,
                windrust_utilities::ValueNamespace::Ease => Self::Ease,
                windrust_utilities::ValueNamespace::ZIndex => Self::ZIndex,
                windrust_utilities::ValueNamespace::Number => Self::Number,
                windrust_utilities::ValueNamespace::Length => Self::Length,
                windrust_utilities::ValueNamespace::PixelLength => Self::PixelLength,
                windrust_utilities::ValueNamespace::Percentage => Self::Percentage,
                windrust_utilities::ValueNamespace::Integer => Self::Integer,
                windrust_utilities::ValueNamespace::Keyword => Self::Keyword,
            }
        }
    }

    /// Machine-readable metadata for a named variant.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct VariantDescriptor {
        /// Stable semantic identifier.
        pub id: String,
        /// Accepted canonical names.
        pub names: Vec<String>,
        /// Human-readable description.
        pub description: String,
        /// Whether the variant can be composed with other variants.
        pub composable: bool,
        /// Stable ordering rank.
        pub ordering: u32,
        /// Allowed nesting guidance.
        pub allowed_nesting: Vec<String>,
        /// Compatibility profile annotation.
        pub compatibility_profile: String,
        /// Deterministic examples.
        pub examples: Vec<String>,
        /// Variant category.
        pub category: VariantCategory,
    }

    impl From<windrust_variants::VariantDescriptor> for VariantDescriptor {
        fn from(value: windrust_variants::VariantDescriptor) -> Self {
            let windrust_variants::VariantDescriptor {
                id,
                names,
                description,
                composable,
                ordering,
                allowed_nesting,
                compatibility_profile,
                examples,
                category,
            } = value;
            Self {
                id: id.as_str().to_owned(),
                names,
                description,
                composable,
                ordering,
                allowed_nesting,
                compatibility_profile,
                examples,
                category: category.into(),
            }
        }
    }

    /// High-level variant category exposed to tooling.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum VariantCategory {
        /// Pseudo-class or pseudo-element selector transformation.
        Pseudo,
        /// Ancestor or arbitrary selector transformation.
        Selector,
        /// Media, supports, container, or other at-rule wrapper.
        AtRule,
    }

    impl From<windrust_variants::VariantCategory> for VariantCategory {
        fn from(value: windrust_variants::VariantCategory) -> Self {
            match value {
                windrust_variants::VariantCategory::Pseudo => Self::Pseudo,
                windrust_variants::VariantCategory::Selector => Self::Selector,
                windrust_variants::VariantCategory::AtRule => Self::AtRule,
            }
        }
    }

    /// One deterministic theme token with its namespace and provenance key.
    #[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ThemeToken {
        /// Token namespace, such as `color` or `spacing`.
        pub namespace: String,
        /// Token key within the namespace.
        pub key: String,
        /// CSS value.
        pub value: String,
    }

    impl From<windrust_theme::ThemeToken> for ThemeToken {
        fn from(value: windrust_theme::ThemeToken) -> Self {
            let windrust_theme::ThemeToken { namespace, key, value } = value;
            Self { namespace, key, value }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};
    use windrust_diagnostics::{Diagnostic, DiagnosticCode, DiagnosticSuggestion, Severity};
    use windrust_span::{SourceId, Span};

    use super::{
        protocol_diagnostic, ProtocolCandidate, ProtocolError, ProtocolRequest, ProtocolResponse,
        ProtocolSession, MAX_REQUEST_BYTES, MAX_REQUEST_CANDIDATES, PROTOCOL_VERSION,
    };

    fn receive(session: &mut ProtocolSession, request: Value) -> Value {
        let response = session.handle_json(&request.to_string()).expect("request succeeds");
        serde_json::from_str(&response).expect("response is valid JSON")
    }

    #[test]
    fn configured_initialization_loads_json_and_css_and_preserves_legacy_defaults() {
        let mut session = ProtocolSession::new();
        for (config, pretty, css) in [
            (None, None, ".p-4{padding:1rem;}"),
            (
                Some(r#"{"mode":"pretty","theme":{"spacing":{"4":"1.25rem"}}}"#),
                Some(false),
                ".p-4{padding:1.25rem;}",
            ),
            (Some("@theme { --spacing-4: 1.5rem; }"), Some(false), ".p-4{padding:1.5rem;}"),
        ] {
            let mut initialize = json!({ "type":"initialize", "protocolVersion":2 });
            if let Some(config) = config {
                initialize["configSource"] = json!(config);
            }
            if let Some(pretty) = pretty {
                initialize["pretty"] = json!(pretty);
            }
            assert_eq!(
                receive(&mut session, initialize),
                json!({ "type": "initialized", "protocolVersion": 2 })
            );
            receive(&mut session, json!({ "type":"updateSource", "id":"app", "content":"p-4" }));
            let response = receive(&mut session, json!({ "type": "build" }));
            assert_eq!(response["result"]["css"], css);
            // The v2 stats keys are unchanged for existing clients.
            assert_eq!(response["result"]["stats"]["sources_scanned"], 1);
        }
    }

    #[test]
    fn configured_formatting_is_used_when_no_pretty_override_is_supplied() {
        let mut session = ProtocolSession::new();
        receive(
            &mut session,
            json!({
                "type":"initialize", "protocolVersion":2, "configSource": r#"{"mode":"pretty"}"#
            }),
        );
        receive(&mut session, json!({ "type":"updateSource", "id":"app", "content":"flex" }));
        let response = receive(&mut session, json!({ "type":"build" }));
        let css = response["result"]["css"].as_str().expect("CSS string");
        assert!(css.contains("\n  display: flex;"), "{css}");
    }

    #[test]
    fn rejects_unknown_fields_in_requests_and_nested_candidates() {
        let mut session = ProtocolSession::new();
        let invalid = [
            r#"{"type":"initialize","protocolVersion":2,"configSorce":"{}"}"#,
            r#"{"type":"capabilities","misspelled":true}"#,
            r#"{"type":"build","misspelled":true}"#,
            r#"{"type":"reset","misspelled":true}"#,
            r#"{"type":"updateSource","id":"app","content":"flex","candidates":[{"raw":"flex","start":0,"end":4,"mode":"ast"}]}"#,
            r#"{"type":"#,
        ];
        for request in invalid {
            let error = session.handle_json(request).expect_err("malformed request fails decoding");
            assert!(matches!(error, ProtocolError::InvalidJson(_)), "{error}");
        }
        assert!(
            serde_json::from_str::<ProtocolResponse>(r#"{"type":"updated","extra":1}"#).is_err()
        );
    }

    #[test]
    fn unsupported_versions_and_malformed_config_do_not_replace_the_session() {
        let mut session = ProtocolSession::new();
        for request in [
            ProtocolRequest::Build,
            ProtocolRequest::Reset,
            ProtocolRequest::RemoveSource { id: "missing".to_owned() },
            ProtocolRequest::Capabilities,
        ] {
            let error = session.handle(request).expect_err("session is uninitialized");
            assert!(matches!(error, ProtocolError::NotInitialized));
        }
        receive(&mut session, json!({ "type":"initialize", "protocolVersion":2 }));
        receive(&mut session, json!({ "type":"updateSource", "id":"app", "content":"flex" }));
        assert!(matches!(
            session.handle_json(r#"{"type":"initialize","protocolVersion":1}"#),
            Err(ProtocolError::UnsupportedVersion(1))
        ));
        assert!(matches!(
            session
                .handle_json(r#"{"type":"initialize","protocolVersion":2,"configSource":"{oops"}"#),
            Err(ProtocolError::InvalidConfig(_))
        ));
        let response = receive(&mut session, json!({ "type": "build" }));
        assert_eq!(response["result"]["css"], ".flex{display:flex;}");
    }

    #[test]
    fn reset_and_reinitialization_clear_sources_and_missing_removal_reports_false() {
        let mut session = ProtocolSession::new();
        let initialize = json!({ "type":"initialize", "protocolVersion":2 });
        let update = json!({ "type":"updateSource", "id":"app", "content":"flex" });
        let build = json!({ "type":"build" });

        receive(&mut session, initialize.clone());
        assert_eq!(
            receive(&mut session, json!({ "type":"removeSource", "id":"missing" })),
            json!({ "type":"removed", "existed":false })
        );
        receive(&mut session, update.clone());
        assert_eq!(receive(&mut session, json!({ "type":"reset" })), json!({ "type":"reset" }));
        assert_eq!(receive(&mut session, build.clone())["result"]["css"], "");
        receive(&mut session, update);
        receive(&mut session, initialize);
        assert_eq!(receive(&mut session, build)["result"]["css"], "");
    }

    #[test]
    fn rejects_typed_requests_through_a_different_schema() {
        let mut session = ProtocolSession::new();
        receive(&mut session, json!({"type":"initialize", "protocolVersion":3}));
        let wrong_schema = ProtocolRequest::UpdateSource {
            id: "app".into(),
            content: "p-4".into(),
            path: None,
            candidates: None,
        };
        assert!(matches!(
            session.handle(wrong_schema),
            Err(ProtocolError::VersionMismatch { negotiated: 3, requested: 2 })
        ));
        assert_eq!(receive(&mut session, json!({"type":"build"}))["result"]["css"], "");
        receive(&mut session, json!({"type":"initialize", "protocolVersion":2}));
        assert!(matches!(
            session.handle_v3(ProtocolRequest::Build),
            Err(ProtocolError::VersionMismatch { negotiated: 2, requested: 3 })
        ));
    }

    #[test]
    fn rejected_candidate_update_does_not_replace_source_or_charge_budget() {
        let mut session = ProtocolSession::new();
        receive(&mut session, json!({"type":"initialize","protocolVersion":2}));
        receive(&mut session, json!({"type":"updateSource","id":"app","content":"p-4"}));
        let used = session.source_bytes;
        let error = session
            .handle_json(
                &json!({
                    "type":"updateSource", "id":"app", "content":"p-8",
                    "candidates":[{"raw":"p-7","start":0,"end":3}]
                })
                .to_string(),
            )
            .expect_err("invalid replacement");
        assert!(matches!(error, ProtocolError::InvalidCandidateSpan { .. }));
        assert_eq!(session.source_bytes, used);
        assert_eq!(
            receive(&mut session, json!({"type":"build"}))["result"]["css"],
            ".p-4{padding:1rem;}"
        );
        receive(&mut session, json!({"type":"removeSource","id":"app"}));
        assert_eq!(session.source_bytes, 0);
    }

    #[test]
    fn rejects_updates_at_the_session_byte_limit_without_changing_the_graph() {
        let mut session = ProtocolSession::new();
        receive(&mut session, json!({"type":"initialize","protocolVersion":2}));
        // Simulate the bytes of a large existing source without allocating a large fixture.
        session
            .source_lengths
            .insert(windrust_span::SourceId::new("large"), super::MAX_SESSION_BYTES);
        session.source_bytes = super::MAX_SESSION_BYTES;

        let request = ProtocolRequest::UpdateSource {
            id: "app".into(),
            content: "p-4".into(),
            path: None,
            candidates: None,
        };
        assert!(matches!(session.handle(request), Err(ProtocolError::SessionTooLarge { .. })));
        assert_eq!(session.source_lengths.len(), 1);
        assert_eq!(session.source_bytes, super::MAX_SESSION_BYTES);
        assert_eq!(receive(&mut session, json!({"type":"build"}))["result"]["css"], "");
    }

    #[test]
    fn releases_source_slots_on_remove_and_reset() {
        let mut session = ProtocolSession::new();
        receive(&mut session, json!({"type":"initialize","protocolVersion":2}));
        let request = |id: String| ProtocolRequest::UpdateSource {
            id,
            content: String::new(),
            path: None,
            candidates: None,
        };
        for index in 0..super::MAX_SESSION_SOURCES {
            session.handle(request(index.to_string())).expect("within budget");
        }
        assert!(matches!(
            session.handle(request("extra".into())),
            Err(ProtocolError::TooManySources)
        ));
        session.handle(request("0".into())).expect("replacement needs no new slot");
        receive(&mut session, json!({"type":"removeSource","id":"0"}));
        session.handle(request("extra".into())).expect("slot recovered");
        receive(&mut session, json!({"type":"reset"}));
        assert_eq!(session.source_bytes, 0);
        assert!(session.source_lengths.is_empty());
    }

    #[test]
    fn all_invalid_candidate_ranges_use_the_protocol_span_error() {
        let mut session = ProtocolSession::new();
        receive(&mut session, json!({ "type":"initialize", "protocolVersion":2 }));
        for (raw, start, end) in [("p-4", 6, 3), ("p-4", 3, 99), ("é", 1, 3), ("p-8", 3, 6)] {
            let request = json!({
                "type":"updateSource", "id":"app", "content":"é p-4",
                "candidates":[{ "raw":raw, "start":start, "end":end }]
            });
            let error = session.handle_json(&request.to_string()).expect_err("span is invalid");
            assert!(
                matches!(
                    error,
                    ProtocolError::InvalidCandidateSpan { start: actual_start, end: actual_end }
                        if actual_start == start && actual_end == end
                ),
                "{error}"
            );
        }
        let response = receive(
            &mut session,
            json!({
                "type":"updateSource", "id":"app", "content":"é p-4",
                "candidates":[{ "raw":"p-4", "start":3, "end":6 }]
            }),
        );
        assert_eq!(response, json!({ "type":"updated" }));
    }

    #[test]
    fn rejects_oversized_json_before_decoding_and_bounds_typed_requests() {
        let mut session = ProtocolSession::new();
        let length = MAX_REQUEST_BYTES + 1;
        let oversized = " ".repeat(length);
        assert!(matches!(
            session.handle_json(&oversized),
            Err(ProtocolError::RequestTooLarge { length: actual }) if actual == length
        ));
        assert!(matches!(
            session.handle(ProtocolRequest::UpdateSource {
                id: "app".to_owned(),
                path: None,
                content: oversized,
                candidates: None,
            }),
            Err(ProtocolError::RequestTooLarge { length: actual }) if actual == length + 3
        ));
        let count = MAX_REQUEST_CANDIDATES + 1;
        let candidate = ProtocolCandidate {
            raw: String::new(),
            start: 0,
            end: 0,
            extraction_mode: None,
            html_attribute: None,
        };
        assert!(matches!(
            session.handle(ProtocolRequest::UpdateSource {
                id: "app".to_owned(),
                path: None,
                content: String::new(),
                candidates: Some(vec![candidate; count]),
            }),
            Err(ProtocolError::TooManyCandidates { count: actual }) if actual == count
        ));
    }

    #[test]
    fn maps_structured_diagnostic_fields_to_the_v2_wire_shape() {
        let diagnostic = Diagnostic::new(Severity::Warning, DiagnosticCode::new("test"), "details")
            .with_source(SourceId::new("app"))
            .with_span(Span::new(1, 4).expect("valid span"))
            .with_help("fix it")
            .with_explanation("more details")
            .with_suggestion(DiagnosticSuggestion::new("flex", "use a known utility"));

        let encoded =
            serde_json::to_value(protocol_diagnostic(&diagnostic)).expect("diagnostic serializes");
        assert_eq!(
            encoded,
            json!({
                "severity":"warning", "code":"test", "message":"details", "source":"app",
                "start":1, "end":4, "help":"fix it", "explanation":"more details", "suggestions":["flex"]
            })
        );
    }

    #[test]
    fn configured_profile_labels_and_explicit_custom_labels_are_reported() {
        let mut session = ProtocolSession::new();
        session.compiler = Some(super::Compiler::new(
            super::CompilerConfig::new().with_preset_name("tailwind-v3-subset"),
        ));

        for (compatibility, expected) in [
            (None, "tailwind-v3-like"),
            (Some("tailwind-v4-subset"), "tailwind-v4-like"),
            (Some("custom:vendor.v2"), "vendor.v2"),
        ] {
            let response = session
                .handle_json(
                    &serde_json::json!({
                        "type": "explain", "candidate": "p-4", "compatibility": compatibility
                    })
                    .to_string(),
                )
                .expect("label is supported");
            let response: serde_json::Value = serde_json::from_str(&response).expect("valid JSON");
            assert_eq!(response["result"]["compatibility"], expected);
            assert_eq!(response["result"]["css"], ".p-4{padding:1rem;}");
        }
    }

    #[test]
    fn invalid_profile_labels_are_typed_errors_for_explain_and_validate() {
        let mut session = ProtocolSession::new();
        session.compiler = Some(super::Compiler::default());
        for request in [
            ProtocolRequest::Explain {
                candidate: "p-4".into(),
                compatibility: Some("tailwind-v4".into()),
            },
            ProtocolRequest::Validate {
                candidate: "p-4".into(),
                compatibility: Some("custom:".into()),
            },
        ] {
            assert!(matches!(
                session.handle(request),
                Err(ProtocolError::InvalidCompatibilityProfile(_))
            ));
        }
        assert!(matches!(
            session.handle(ProtocolRequest::Validate {
                candidate: "p-4".into(), compatibility: Some("custom:workbench".into()),
            }),
            Ok(ProtocolResponse::Validated { result }) if result["valid"] == true
        ));
    }

    #[test]
    fn typed_session_builds_one_source() {
        let mut session = ProtocolSession::new();
        assert_eq!(
            session
                .handle(ProtocolRequest::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    pretty: Some(false),
                    config_source: None,
                })
                .expect("version is supported"),
            ProtocolResponse::Initialized { protocol_version: PROTOCOL_VERSION }
        );
        session
            .handle(ProtocolRequest::UpdateSource {
                id: "src/app.html".to_owned(),
                path: None,
                content: r#"<div class="p-4"></div>"#.to_owned(),
                candidates: None,
            })
            .expect("source update succeeds");

        let ProtocolResponse::Build { result } =
            session.handle(ProtocolRequest::Build).expect("build succeeds")
        else {
            panic!("expected build response");
        };
        assert!(result.css.contains(".p-4{"));
    }

    #[test]
    fn json_round_trip_uses_stable_field_names() {
        let mut session = ProtocolSession::new();
        let response = session
            .handle_json(r#"{"type":"initialize","protocolVersion":2,"pretty":true}"#)
            .expect("request is valid");

        assert_eq!(response, r#"{"type":"initialized","protocolVersion":2}"#);
    }

    #[test]
    fn introspection_requests_are_runtime_neutral() {
        let mut session = ProtocolSession::new();
        session
            .handle(ProtocolRequest::Initialize {
                protocol_version: PROTOCOL_VERSION,
                pretty: Some(false),
                config_source: None,
            })
            .expect("version is supported");

        let ProtocolResponse::Explained { result } = session
            .handle(ProtocolRequest::Explain {
                candidate: "hover:bg-red-500/50!".to_owned(),
                compatibility: None,
            })
            .expect("explanation succeeds")
        else {
            panic!("expected explanation response");
        };
        assert_eq!(result["status"], "Valid");
        assert_eq!(result["grammar_version"], 2);

        let ProtocolResponse::Capabilities { result } =
            session.handle(ProtocolRequest::Capabilities).expect("capabilities succeed")
        else {
            panic!("expected capabilities response");
        };
        assert!(result["utilities"].as_array().is_some_and(|items| !items.is_empty()));
    }

    #[test]
    fn version_three_uses_typed_camel_case_responses_until_reinitialized() {
        use super::{v3, PROTOCOL_VERSION_V3};

        let mut session = ProtocolSession::new();
        let initialize = json!({ "type": "initialize", "protocolVersion": PROTOCOL_VERSION_V3 });
        assert_eq!(
            receive(&mut session, initialize),
            json!({ "type": "initialized", "protocolVersion": PROTOCOL_VERSION_V3 })
        );

        receive(&mut session, json!({ "type": "updateSource", "id": "app", "content": "p-4" }));
        let build = receive(&mut session, json!({ "type": "build" }));
        assert_eq!(build["result"]["stats"]["sourcesScanned"], 1);
        assert!(build["result"]["stats"].get("sources_scanned").is_none());

        let explain = json!({ "type": "explain", "candidate": "hover:bg-red-500/50!" });
        let explanation = receive(&mut session, explain.clone());
        assert_eq!(explanation["result"]["grammarVersion"], 2);
        assert_eq!(explanation["result"]["browserTarget"], "modern");
        assert!(explanation["result"]["parsed"]["utility"].get("arbitraryProperty").is_some());
        let v3::Response::Explained { result } =
            serde_json::from_value(explanation).expect("typed response")
        else {
            panic!("expected explained");
        };
        assert_eq!(result.status, v3::ResolutionStatus::Valid);

        let validation = receive(&mut session, json!({ "type": "validate", "candidate": "flx" }));
        assert_eq!(validation["result"]["status"], "unresolved");
        let v3::Response::Validated { result } =
            serde_json::from_value(validation).expect("typed response")
        else {
            panic!("expected validated");
        };
        assert!(result
            .alternatives
            .iter()
            .any(|item| item.candidate == "flex" && !item.reason.is_empty()));

        let capabilities = receive(&mut session, json!({ "type": "capabilities" }));
        assert_eq!(capabilities["result"]["grammarVersion"], 2);
        let schema = &capabilities["result"]["utilities"][0]["valueSchema"];
        assert!(schema.get("allowedValues").is_some());
        assert!(serde_json::from_value::<v3::Response>(capabilities).is_ok());

        let invalid_initialize = r#"{"type":"initialize","protocolVersion":2,"configSource":"{"}"#;
        assert!(matches!(
            session.handle_json(invalid_initialize),
            Err(ProtocolError::InvalidConfig(_))
        ));
        assert_eq!(receive(&mut session, explain.clone())["result"]["status"], "valid");

        receive(&mut session, json!({ "type": "initialize", "protocolVersion": PROTOCOL_VERSION }));
        let legacy = receive(&mut session, explain);
        assert_eq!(legacy["result"]["grammar_version"], 2);
        assert!(legacy["result"].get("grammarVersion").is_none());
        assert_eq!(legacy["result"]["status"], "Valid");
    }

    #[test]
    fn version_three_diagnostic_suggestions_keep_the_replacement_and_reason() {
        let diagnostic = Diagnostic::new(Severity::Warning, DiagnosticCode::new("test"), "details")
            .with_suggestion(DiagnosticSuggestion::new("flex", "use a known utility"));

        let encoded = serde_json::to_value(super::v3::BuildDiagnostic::from(&diagnostic))
            .expect("diagnostic serializes");
        assert_eq!(
            encoded["suggestions"],
            json!([{ "replacement": "flex", "reason": "use a known utility" }])
        );
    }

    #[test]
    fn candidate_transport_preserves_optional_extraction_mode() {
        let candidate = ProtocolCandidate {
            raw: "p-4".to_owned(),
            start: 0,
            end: 3,
            extraction_mode: Some("ast".to_owned()),
            html_attribute: None,
        };
        let encoded = serde_json::to_string(&candidate).expect("candidate serializes");
        assert!(encoded.contains("\"extractionMode\":\"ast\""));

        let decoded: ProtocolCandidate = serde_json::from_str(r#"{"raw":"p-4","start":0,"end":3}"#)
            .expect("legacy candidate payload remains valid");
        assert_eq!(decoded.extraction_mode, None);

        let mut session = ProtocolSession::new();
        session
            .handle(ProtocolRequest::Initialize {
                protocol_version: PROTOCOL_VERSION,
                pretty: Some(false),
                config_source: None,
            })
            .expect("version is supported");
        let error = session
            .handle(ProtocolRequest::UpdateSource {
                id: "src/app.tsx".to_owned(),
                path: None,
                content: "p-4".to_owned(),
                candidates: Some(vec![ProtocolCandidate {
                    extraction_mode: Some("unknown".to_owned()),
                    ..candidate
                }]),
            })
            .expect_err("unknown extraction modes are rejected");
        assert!(matches!(error, ProtocolError::InvalidExtractionMode(mode) if mode == "unknown"));
    }
}
