//! Thin N-API transport bindings over the runtime-independent compiler facade.

// The N-API proc macro emits its own unsafe FFI glue and locally allows that generated code.
// This crate contains no handwritten unsafe blocks.
#![deny(unsafe_code)]
#![deny(missing_docs)]

use napi::{
    bindgen_prelude::{Array, JsObjectValue, Object},
    Error, JsValue, Result, Status, ValueType,
};
use napi_derive::napi;
use windrust_compiler::{
    AdapterSourceBudget, CandidateInput, Compiler as CoreCompiler, CompilerConfig, SourceInput,
    MAX_ADAPTER_CANDIDATES,
};
use windrust_config::{parse_css, parse_json, ConfigFile};
use windrust_css_ir::{BrowserTarget, CssSerializationMode};
use windrust_diagnostics::Severity;
use windrust_extractor::{extract_for_framework, Framework};
use windrust_scanner::ExtractionMode;
use windrust_span::{validate_source_len, SourceId, Span};
use windrust_stylesheet::{transform_stylesheet, SourceDirective, StylesheetInput};
use windrust_swc::{extract as extract_swc, SourceKind as SwcSourceKind};
use windrust_theme::Theme;
use windrust_utilities::UtilityRegistry;

/// A diagnostic returned across the N-API boundary.
#[napi(object)]
pub struct JsDiagnostic {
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
    /// Optional longer explanation for IDE and agent clients.
    pub explanation: Option<String>,
    /// Deterministic replacement suggestions.
    pub suggestions: Vec<String>,
}

/// A statically extracted candidate accepted by the batched source update API.
#[napi(object)]
pub struct JsCandidate {
    /// Candidate text, which MUST match the source span exactly.
    pub raw: String,
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
    /// Extraction mode that produced this candidate.
    pub extraction_mode: Option<String>,
    /// Whether the exact source slice contains HTML attribute character references.
    pub html_attribute: Option<bool>,
}

fn candidate_offset(object: &Object<'_>, name: &str) -> Result<u32> {
    let value: f64 = object.get_named_property(name)?;
    if !value.is_finite() || value.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&value) {
        return Err(Error::new(
            Status::InvalidArg,
            format!("candidate {name} must be a u32 integer"),
        ));
    }
    Ok(value as u32)
}

/// Build counters returned across the N-API boundary.
#[napi(object)]
pub struct JsStats {
    /// Number of source units scanned on updates.
    pub sources_scanned: f64,
    /// Number of source bytes scanned on updates.
    pub bytes_scanned: f64,
    /// Number of candidate occurrences found on updates.
    pub candidates_found: f64,
    /// Number of unique active candidates.
    pub unique_candidates: f64,
    /// Number of candidates parsed on this build.
    pub candidates_parsed: f64,
    /// Number of active candidates served from cache.
    pub cache_hits: f64,
    /// Number of active rules emitted.
    pub rules_generated: f64,
    /// Number of rules removed from active references.
    pub rules_removed: f64,
}

/// A compiler build result returned to JavaScript.
#[napi(object)]
pub struct JsBuildResult {
    /// Serialized CSS output.
    pub css: String,
    /// Structured compiler diagnostics.
    pub diagnostics: Vec<JsDiagnostic>,
    /// Work counters for this build.
    pub stats: JsStats,
}

/// A source-discovery directive returned across the N-API boundary.
#[napi(object)]
pub struct JsSourceDirective {
    /// Directive kind: `path` or `inline`.
    pub kind: String,
    /// Path or inline source text.
    pub value: String,
}

/// A stylesheet transformation result returned across the N-API boundary.
#[napi(object)]
pub struct JsStylesheetResult {
    /// Transformed authored CSS.
    pub css: String,
    /// Structured stylesheet and composition diagnostics.
    pub diagnostics: Vec<JsDiagnostic>,
    /// Declarative plugin configuration paths declared by the stylesheet.
    pub plugins: Vec<String>,
    /// Explicit source-discovery directives declared by the stylesheet.
    pub sources: Vec<JsSourceDirective>,
}

/// A reusable JavaScript-facing compiler instance.
#[napi]
pub struct Compiler {
    inner: CoreCompiler,
    budget: AdapterSourceBudget,
    theme: Theme,
    utilities: UtilityRegistry,
}

#[napi]
impl Compiler {
    /// Creates a compiler with optional readable output, declarative config, and browser target.
    #[napi(constructor)]
    pub fn new(
        pretty: Option<bool>,
        config_source: Option<String>,
        browser_target: Option<String>,
    ) -> Result<Self> {
        let config = config_source.as_deref().map(parse_config_source).transpose()?;
        let browser_target = match browser_target.as_deref() {
            Some(target) => BrowserTarget::parse(target).map_err(|error| {
                Error::new(
                    Status::InvalidArg,
                    format!("unknown browser target `{}`", error.input()),
                )
            })?,
            None => {
                config.as_ref().map(ConfigFile::browser_target).unwrap_or(BrowserTarget::Modern)
            }
        };
        let mode = pretty.map_or_else(
            || {
                config
                    .as_ref()
                    .map(ConfigFile::serialization_mode)
                    .unwrap_or(CssSerializationMode::Minified)
            },
            |pretty| {
                if pretty {
                    CssSerializationMode::Pretty
                } else {
                    CssSerializationMode::Minified
                }
            },
        );
        let theme = config.as_ref().map_or_else(Theme::default, |config| config.theme().clone());
        let utilities =
            config.as_ref().map_or_else(UtilityRegistry::new, |config| config.utilities().clone());
        let mut compiler_config =
            CompilerConfig::new().with_serialization_mode(mode).with_browser_target(browser_target);
        if let Some(config) = config {
            compiler_config = compiler_config
                .with_theme(config.theme().clone())
                .with_utility_registry(config.utilities().clone())
                .with_variant_registry(config.variants().clone())
                .with_preset_name(config.preset().name());
        }
        Ok(Self {
            inner: CoreCompiler::new(compiler_config),
            budget: AdapterSourceBudget::default(),
            theme,
            utilities,
        })
    }

    /// Inserts or replaces one source unit.
    #[napi(
        ts_args_type = "id: string, content: string, path?: string | undefined | null, candidates?: Array<JsCandidate> | undefined | null"
    )]
    pub fn update_source(
        &mut self,
        id: String,
        content: String,
        path: Option<String>,
        candidates: Option<Array<'_>>,
    ) -> Result<()> {
        let candidates = candidates
            .map(|items| {
                if items.len() as usize > MAX_ADAPTER_CANDIDATES {
                    return Err(Error::new(
                        Status::InvalidArg,
                        format!("source update exceeds {MAX_ADAPTER_CANDIDATES} candidates"),
                    ));
                }
                (0..items.len())
                    .map(|index| {
                        let object = items.get::<Object<'_>>(index)?.ok_or_else(|| {
                            Error::new(Status::InvalidArg, "candidate array has a missing element")
                        })?;
                        if object.to_unknown().get_type()? != ValueType::Object
                            || object.is_array()?
                        {
                            return Err(Error::new(
                                Status::InvalidArg,
                                "each candidate must be an object",
                            ));
                        }
                        for key in Object::keys(&object)? {
                            if !matches!(
                                key.as_str(),
                                "raw" | "start" | "end" | "extractionMode" | "htmlAttribute"
                            ) {
                                return Err(Error::new(
                                    Status::InvalidArg,
                                    format!("unknown field `{key}` in candidate"),
                                ));
                            }
                        }
                        Ok(JsCandidate {
                            raw: object.get_named_property("raw")?,
                            start: candidate_offset(&object, "start")?,
                            end: candidate_offset(&object, "end")?,
                            extraction_mode: object.get_named_property("extractionMode")?,
                            html_attribute: object.get_named_property("htmlAttribute")?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        self.update_source_inputs(id, content, path, candidates)
    }

    fn update_source_inputs(
        &mut self,
        id: String,
        content: String,
        path: Option<String>,
        candidates: Option<Vec<JsCandidate>>,
    ) -> Result<()> {
        let source_id = SourceId::new(id);
        let source = match path {
            Some(path) => SourceInput::new(source_id, content).with_path(path),
            None => SourceInput::new(source_id, content),
        };
        let candidates = if let Some(candidates) = candidates {
            let candidates = candidates
                .into_iter()
                .map(|candidate| {
                    let span = Span::new(candidate.start, candidate.end).ok_or_else(|| {
                        Error::new(Status::InvalidArg, "candidate span is not ordered")
                    })?;
                    let input = CandidateInput::new(candidate.raw, span)
                        .with_html_attribute(candidate.html_attribute.unwrap_or(false));
                    match candidate.extraction_mode.as_deref() {
                        None => Ok(input),
                        Some(name) => ExtractionMode::parse(name)
                            .map(|mode| input.with_extraction_mode(mode))
                            .ok_or_else(|| {
                                Error::new(
                                    Status::InvalidArg,
                                    format!("unknown extraction mode `{name}`"),
                                )
                            }),
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            Some(candidates)
        } else {
            None
        };
        self.budget
            .update(&mut self.inner, source, candidates)
            .map_err(|error| Error::new(Status::InvalidArg, error.to_string()))
    }

    /// Extracts static class candidates using SWC or the selected framework adapter.
    #[napi]
    pub fn extract_candidates(
        &self,
        content: String,
        path: Option<String>,
    ) -> Result<Vec<JsCandidate>> {
        validate_source_len(content.len())
            .map_err(|error| Error::new(Status::InvalidArg, error.to_string()))?;
        let candidates = match source_kind(path.as_deref()) {
            SourceKind::JavaScript(kind) => extract_swc(&content, kind)
                .map_err(|error| Error::new(Status::InvalidArg, error.to_string()))?
                .into_iter()
                .map(|candidate| (candidate.raw(), candidate.span(), ExtractionMode::Ast, false))
                .collect::<Vec<_>>(),
            SourceKind::Framework(framework) => extract_for_framework(&content, framework)
                .map_err(|error| Error::new(Status::InvalidArg, error.to_string()))?
                .into_iter()
                .map(|candidate| {
                    (
                        candidate.raw(),
                        candidate.span(),
                        ExtractionMode::Static,
                        candidate.needs_html_attribute_decoding(),
                    )
                })
                .collect(),
        };
        Ok(candidates
            .into_iter()
            .map(|(raw, span, mode, html_attribute)| JsCandidate {
                raw: raw.to_owned(),
                start: span.start(),
                end: span.end(),
                extraction_mode: Some(mode.as_str().to_owned()),
                html_attribute: html_attribute.then_some(true),
            })
            .collect())
    }

    /// Removes one source unit and returns whether it existed.
    #[napi]
    pub fn remove_source(&mut self, id: String) -> bool {
        self.budget.remove(&mut self.inner, &SourceId::new(id))
    }

    /// Builds the current sources and returns CSS, diagnostics, and counters.
    #[napi]
    pub fn build(&mut self) -> JsBuildResult {
        let output = self.inner.build();
        let diagnostics = output.diagnostics().iter().map(js_diagnostic).collect();
        let stats = output.stats();
        JsBuildResult {
            css: output.css().to_owned(),
            diagnostics,
            stats: JsStats {
                sources_scanned: stats_number(stats.sources_scanned()),
                bytes_scanned: stats_number(stats.bytes_scanned()),
                candidates_found: stats_number(stats.candidates_found()),
                unique_candidates: stats_number(stats.unique_candidates()),
                candidates_parsed: stats_number(stats.candidates_parsed()),
                cache_hits: stats_number(stats.cache_hits()),
                rules_generated: stats_number(stats.rules_generated()),
                rules_removed: stats_number(stats.rules_removed()),
            },
        }
    }

    /// Explains one candidate and returns the stable JSON introspection payload.
    #[napi]
    pub fn explain(&self, candidate: String) -> Result<String> {
        serde_json::to_string(&self.inner.explain_candidate(&candidate))
            .map_err(|error| Error::new(Status::GenericFailure, error.to_string()))
    }

    /// Validates one candidate and returns the stable JSON validation payload.
    #[napi]
    pub fn validate(&self, candidate: String) -> Result<String> {
        serde_json::to_string(
            &self.inner.validate(windrust_compiler::ExplainRequest::new(&candidate)),
        )
        .map_err(|error| Error::new(Status::GenericFailure, error.to_string()))
    }

    /// Returns the active machine-readable capability manifest as JSON.
    #[napi]
    pub fn capabilities(&self) -> String {
        self.inner.capability_manifest_json()
    }

    /// Merges conflicting classes using the configured semantic registry.
    #[napi]
    pub fn merge_classes(&self, classes: String) -> String {
        windrust_merge::merge_classes(&classes, &self.theme, &self.utilities)
    }

    /// Transforms authored CSS and resolves explicit `@apply` directives.
    #[napi]
    pub fn transform_stylesheet(
        &mut self,
        id: String,
        content: String,
        path: Option<String>,
    ) -> JsStylesheetResult {
        let source_id = SourceId::new(id);
        let input = match path {
            Some(path) => StylesheetInput::new(source_id, content).with_path(path),
            None => StylesheetInput::new(source_id, content),
        };
        let output = transform_stylesheet(&mut self.inner, input);
        JsStylesheetResult {
            css: output.css().to_owned(),
            diagnostics: output.diagnostics().iter().map(js_diagnostic).collect(),
            plugins: output.build_directives().plugins.clone(),
            sources: output
                .build_directives()
                .sources
                .iter()
                .map(|source| match source {
                    SourceDirective::Path(value) => {
                        JsSourceDirective { kind: "path".to_owned(), value: value.clone() }
                    }
                    SourceDirective::Inline(value) => {
                        JsSourceDirective { kind: "inline".to_owned(), value: value.clone() }
                    }
                })
                .collect(),
        }
    }
}

fn js_diagnostic(diagnostic: &windrust_diagnostics::Diagnostic) -> JsDiagnostic {
    JsDiagnostic {
        severity: match diagnostic.severity() {
            Severity::Error => "error".to_owned(),
            Severity::Warning => "warning".to_owned(),
            Severity::Note => "note".to_owned(),
            Severity::Help => "help".to_owned(),
        },
        code: diagnostic.code().to_string(),
        message: diagnostic.message().to_owned(),
        source: diagnostic.source().map(ToString::to_string),
        start: diagnostic.span().map(|span| span.start()),
        end: diagnostic.span().map(|span| span.end()),
        help: diagnostic.help().map(str::to_owned),
        explanation: diagnostic.explanation().map(str::to_owned),
        suggestions: diagnostic
            .suggestions()
            .iter()
            .map(|suggestion| suggestion.replacement.clone())
            .collect(),
    }
}

fn parse_config_source(source: &str) -> Result<ConfigFile> {
    let trimmed = source.trim_start();
    let result = if trimmed.starts_with('{') { parse_json(source) } else { parse_css(source) };
    result.map_err(|error| Error::new(Status::InvalidArg, error.to_string()))
}

fn stats_number(value: usize) -> f64 {
    value as f64
}

enum SourceKind {
    JavaScript(SwcSourceKind),
    Framework(Framework),
}

fn source_kind(path: Option<&str>) -> SourceKind {
    let extension = path
        .map(std::path::Path::new)
        .and_then(std::path::Path::extension)
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("js") | Some("mjs") | Some("cjs") => SourceKind::JavaScript(SwcSourceKind::JavaScript),
        Some("jsx") | Some("mjsx") | Some("cjsx") => SourceKind::JavaScript(SwcSourceKind::Jsx),
        Some("ts") | Some("mts") | Some("cts") => SourceKind::JavaScript(SwcSourceKind::TypeScript),
        Some("tsx") | Some("mtsx") | Some("ctsx") => SourceKind::JavaScript(SwcSourceKind::Tsx),
        Some("vue") => SourceKind::Framework(Framework::Vue),
        Some("svelte") => SourceKind::Framework(Framework::Svelte),
        Some("astro") => SourceKind::Framework(Framework::Astro),
        _ => SourceKind::Framework(Framework::Html),
    }
}

#[cfg(test)]
mod tests {
    use super::{js_diagnostic, Compiler, JsCandidate};
    use napi::Status;
    use windrust_diagnostics::{Diagnostic, DiagnosticCode, DiagnosticSuggestion, Severity};
    use windrust_span::{SourceId, Span};

    #[test]
    fn preserves_diagnostic_metadata_at_the_native_boundary() {
        for (severity, name) in [
            (Severity::Error, "error"),
            (Severity::Warning, "warning"),
            (Severity::Note, "note"),
            (Severity::Help, "help"),
        ] {
            let diagnostic = Diagnostic::new(severity, DiagnosticCode::new("test.code"), "message")
                .with_source(SourceId::new("src/App.vue"))
                .with_span(Span::new(7, 11).expect("ordered span"))
                .with_help("repair")
                .with_explanation("reason")
                .with_suggestion(DiagnosticSuggestion::new("p-4", "use a spacing value"));
            let output = js_diagnostic(&diagnostic);

            assert_eq!(output.severity, name);
            assert_eq!(output.code, "test.code");
            assert_eq!(output.message, "message");
            assert_eq!(output.source.as_deref(), Some("src/App.vue"));
            assert_eq!((output.start, output.end), (Some(7), Some(11)));
            assert_eq!(output.help.as_deref(), Some("repair"));
            assert_eq!(output.explanation.as_deref(), Some("reason"));
            assert_eq!(output.suggestions, ["p-4"]);
        }

        let unlocated =
            js_diagnostic(&Diagnostic::error(DiagnosticCode::new("test.global"), "message"));
        assert_eq!((unlocated.source, unlocated.start, unlocated.end), (None, None, None));
        assert!(unlocated.suggestions.is_empty());
    }

    #[test]
    fn extracted_candidates_preserve_utf8_offsets_and_adapter_mode() {
        let compiler = Compiler::new(None, None, None).expect("default compiler");
        for (source, path, mode) in [
            (r#"const element = <div title="é" className="p-4" />;"#, "App.tsx", "ast"),
            (r#"<div title="é" :class="'p-4'"></div>"#, "App.vue", "static"),
        ] {
            let candidates = compiler
                .extract_candidates(source.to_owned(), Some(path.to_owned()))
                .expect("fixture extracts");
            assert_eq!(candidates.len(), 1);
            let candidate = &candidates[0];
            let start = usize::try_from(candidate.start).expect("start fits usize");
            let end = usize::try_from(candidate.end).expect("end fits usize");
            assert_eq!(candidate.raw, "p-4");
            assert_eq!(&source[start..end], candidate.raw);
            assert_eq!(candidate.extraction_mode.as_deref(), Some(mode));
        }
    }

    #[test]
    fn html_attribute_runtime_classes_roundtrip_through_native_candidates() {
        let mut compiler = Compiler::new(None, None, None).unwrap();
        let source = r#"<div class="p&#45;4&Tab;hover&colon;bg-red-500">"#;
        let candidates =
            compiler.extract_candidates(source.to_owned(), Some("index.html".to_owned())).unwrap();
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| (candidate.raw.as_str(), candidate.html_attribute))
                .collect::<Vec<_>>(),
            [("p&#45;4", Some(true)), ("hover&colon;bg-red-500", Some(true))]
        );
        compiler
            .update_source_inputs(
                "index".to_owned(),
                source.to_owned(),
                Some("index.html".to_owned()),
                Some(candidates),
            )
            .unwrap();
        let css = compiler.build().css;
        assert!(css.contains(".p-4"), "{css}");
        assert!(css.contains("hover\\:bg-red-500"), "{css}");
    }

    #[test]
    fn invalid_supplied_candidates_leave_the_last_valid_source_active() {
        let mut compiler = Compiler::new(None, None, None).expect("default compiler");
        let id = String::from("src/app.html");
        compiler
            .update_source_inputs(id.clone(), "p-4".to_owned(), None, None)
            .expect("initial source");

        for (raw, start, end, mode, expected) in [
            ("p-8", 3, 0, "static", "not ordered"),
            ("p-8", 0, 3, "unknown", "unknown extraction mode"),
            ("p-2", 0, 3, "static", "does not match"),
        ] {
            let error = compiler
                .update_source_inputs(
                    id.clone(),
                    "p-8".to_owned(),
                    None,
                    Some(vec![JsCandidate {
                        raw: raw.to_owned(),
                        start,
                        end,
                        extraction_mode: Some(mode.to_owned()),
                        html_attribute: None,
                    }]),
                )
                .expect_err("invalid candidate is rejected");

            assert_eq!(error.status, Status::InvalidArg);
            assert!(error.reason.contains(expected), "{}", error.reason);
        }

        let output = compiler.build();
        assert!(output.css.contains(".p-4{"));
        assert!(!output.css.contains(".p-8{"));
    }
}
