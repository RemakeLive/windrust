//! Structured diagnostics that can be rendered by any host adapter.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{fmt, sync::Arc};

use serde::Serialize;
use windrust_span::{SourceId, Span};

/// Stable severity levels for compiler diagnostics.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Severity {
    /// A condition that prevents the requested operation from succeeding.
    Error,
    /// A condition that does not prevent completion but may indicate a mistake.
    Warning,
    /// Context that explains another diagnostic.
    Note,
    /// An actionable suggestion for resolving a diagnostic.
    Help,
}

/// A stable diagnostic code represented as a static identifier.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct DiagnosticCode(&'static str);

impl DiagnosticCode {
    /// Creates a diagnostic code from a static identifier.
    #[must_use]
    pub const fn new(code: &'static str) -> Self {
        Self(code)
    }

    /// Returns the diagnostic code identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A structured compiler diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    severity: Severity,
    code: DiagnosticCode,
    source: Option<Arc<SourceId>>,
    span: Option<Span>,
    payload: Arc<DiagnosticPayload>,
}

// One cached diagnostic can be rendered at many occurrences. Share text and
// related metadata without conflating the locations of those occurrences.
#[derive(Clone, Debug, Eq, PartialEq)]
struct DiagnosticPayload {
    message: String,
    help: Option<String>,
    explanation: Option<String>,
    suggestions: Vec<DiagnosticSuggestion>,
    provenance: Option<DiagnosticProvenance>,
}

// Keep the existing serialization layout and field order regardless of the
// in-memory sharing strategy.
impl Serialize for Diagnostic {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut state = serializer.serialize_struct("Diagnostic", 9)?;
        state.serialize_field("severity", &self.severity)?;
        state.serialize_field("code", &self.code)?;
        state.serialize_field("message", &self.payload.message)?;
        state.serialize_field("source", &self.source())?;
        state.serialize_field("span", &self.span)?;
        state.serialize_field("help", &self.payload.help)?;
        state.serialize_field("explanation", &self.payload.explanation)?;
        state.serialize_field("suggestions", &self.payload.suggestions)?;
        state.serialize_field("provenance", &self.payload.provenance)?;
        state.end()
    }
}

/// A machine-readable repair suggestion attached to a diagnostic.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DiagnosticSuggestion {
    /// Replacement text, usually a candidate or configuration fragment.
    pub replacement: String,
    /// Explanation of why the replacement is useful.
    pub description: String,
}

impl DiagnosticSuggestion {
    /// Creates a suggestion from replacement text and a short explanation.
    #[must_use]
    pub fn new(replacement: impl Into<String>, description: impl Into<String>) -> Self {
        Self { replacement: replacement.into(), description: description.into() }
    }
}

/// Provenance describing the registry, preset, or theme source behind a result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DiagnosticProvenance {
    /// Provenance category, such as `utility`, `theme`, or `preset`.
    pub kind: String,
    /// Stable key within that category.
    pub key: String,
    /// Optional human-readable detail.
    pub detail: Option<String>,
}

impl DiagnosticProvenance {
    /// Creates a provenance entry.
    #[must_use]
    pub fn new(kind: impl Into<String>, key: impl Into<String>) -> Self {
        Self { kind: kind.into(), key: key.into(), detail: None }
    }

    /// Adds a human-readable detail string.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl Diagnostic {
    /// Creates a diagnostic with no source location or help text.
    #[must_use]
    pub fn new(severity: Severity, code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            source: None,
            span: None,
            payload: Arc::new(DiagnosticPayload {
                message: message.into(),
                help: None,
                explanation: None,
                suggestions: Vec::new(),
                provenance: None,
            }),
        }
    }

    /// Creates an error diagnostic.
    #[must_use]
    pub fn error(code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    /// Attaches a source identity to the diagnostic.
    #[must_use]
    pub fn with_source(self, source: SourceId) -> Self {
        self.with_shared_source(Arc::new(source))
    }

    /// Attaches a source identity already shared by other diagnostics.
    #[must_use]
    pub fn with_shared_source(mut self, source: Arc<SourceId>) -> Self {
        self.source = Some(source);
        self
    }

    /// Attaches a source span to the diagnostic.
    #[must_use]
    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    /// Attaches an actionable help message to the diagnostic.
    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.payload).help = Some(help.into());
        self
    }

    /// Attaches a longer explanation suitable for IDE and LLM clients.
    #[must_use]
    pub fn with_explanation(mut self, explanation: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.payload).explanation = Some(explanation.into());
        self
    }

    /// Attaches a deterministic repair suggestion.
    #[must_use]
    pub fn with_suggestion(mut self, suggestion: DiagnosticSuggestion) -> Self {
        Arc::make_mut(&mut self.payload).suggestions.push(suggestion);
        self
    }

    /// Attaches provenance for the diagnostic.
    #[must_use]
    pub fn with_provenance(mut self, provenance: DiagnosticProvenance) -> Self {
        Arc::make_mut(&mut self.payload).provenance = Some(provenance);
        self
    }

    /// Returns the diagnostic severity.
    #[must_use]
    pub const fn severity(&self) -> Severity {
        self.severity
    }

    /// Returns the stable diagnostic code.
    #[must_use]
    pub const fn code(&self) -> DiagnosticCode {
        self.code
    }

    /// Returns the human-readable message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.payload.message
    }

    /// Returns the source identity, if one was attached.
    #[must_use]
    pub fn source(&self) -> Option<&SourceId> {
        self.source.as_deref()
    }

    /// Returns the source span, if one was attached.
    #[must_use]
    pub const fn span(&self) -> Option<Span> {
        self.span
    }

    /// Returns the help text, if one was attached.
    #[must_use]
    pub fn help(&self) -> Option<&str> {
        self.payload.help.as_deref()
    }

    /// Returns the optional explanatory text.
    #[must_use]
    pub fn explanation(&self) -> Option<&str> {
        self.payload.explanation.as_deref()
    }

    /// Returns deterministic repair suggestions.
    #[must_use]
    pub fn suggestions(&self) -> &[DiagnosticSuggestion] {
        &self.payload.suggestions
    }

    /// Returns the optional provenance entry.
    #[must_use]
    pub fn provenance(&self) -> Option<&DiagnosticProvenance> {
        self.payload.provenance.as_ref()
    }
}

/// A collection of diagnostics produced during one operation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiagnosticBag {
    diagnostics: Vec<Diagnostic>,
}

impl DiagnosticBag {
    /// Creates an empty diagnostic bag.
    #[must_use]
    pub const fn new() -> Self {
        Self { diagnostics: Vec::new() }
    }

    /// Appends a diagnostic in encounter order.
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Returns the number of diagnostics in the bag.
    #[must_use]
    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    /// Returns whether the bag contains no diagnostics.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Iterates over diagnostics in encounter order.
    pub fn iter(&self) -> std::slice::Iter<'_, Diagnostic> {
        self.diagnostics.iter()
    }

    /// Consumes the bag and returns its diagnostics.
    #[must_use]
    pub fn into_diagnostics(self) -> Vec<Diagnostic> {
        self.diagnostics
    }
}

impl IntoIterator for DiagnosticBag {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.diagnostics.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use windrust_span::{SourceId, Span};

    use super::{Diagnostic, DiagnosticBag, DiagnosticCode, Severity};

    #[test]
    fn diagnostics_preserve_actionable_context() {
        let diagnostic = Diagnostic::error(DiagnosticCode::new("parse.invalid"), "bad candidate")
            .with_source(SourceId::new("src/app.html"))
            .with_span(Span::new(3, 8).expect("valid span"))
            .with_help("use a valid utility name");

        assert_eq!(diagnostic.severity(), Severity::Error);
        assert_eq!(diagnostic.code().as_str(), "parse.invalid");
        assert_eq!(diagnostic.source().map(SourceId::as_str), Some("src/app.html"));
        assert_eq!(diagnostic.span().map(Span::len), Some(5));
        assert_eq!(diagnostic.help(), Some("use a valid utility name"));
    }

    #[test]
    fn relocated_diagnostics_share_payload_and_source_without_aliasing_edits() {
        use std::sync::Arc;

        let base = Diagnostic::error(DiagnosticCode::new("test"), "repeated text")
            .with_help("actionable help");
        let source = Arc::new(SourceId::new("src/app.html"));
        let first = base.clone().with_shared_source(Arc::clone(&source)).with_span(Span::empty(5));
        let second = base.clone().with_shared_source(source).with_span(Span::empty(15));
        assert!(Arc::ptr_eq(&first.payload, &second.payload));
        assert!(std::ptr::eq(first.source().unwrap(), second.source().unwrap()));
        assert_ne!(first.span(), second.span());

        let revised = first.with_help("new help");
        assert_eq!(revised.help(), Some("new help"));
        assert_eq!(second.help(), Some("actionable help"));
        assert_eq!(base.help(), Some("actionable help"));
    }

    #[test]
    fn bags_keep_diagnostic_order() {
        let mut bag = DiagnosticBag::new();
        bag.push(Diagnostic::new(Severity::Warning, DiagnosticCode::new("first"), "first"));
        bag.push(Diagnostic::new(Severity::Note, DiagnosticCode::new("second"), "second"));

        let codes = bag.iter().map(|diagnostic| diagnostic.code().as_str()).collect::<Vec<_>>();
        assert_eq!(codes, ["first", "second"]);
    }
}
