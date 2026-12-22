//! Parser and borrowed AST for the WindRust candidate DSL.
//!
//! Parsing is independent of themes and utility registries. Semantic resolution belongs to later
//! compiler phases.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{fmt, str};

use serde::Serialize;
use windrust_diagnostics::{Diagnostic, DiagnosticCode};
use windrust_span::{SourceId, Span};

/// Version of the native candidate grammar implemented by this crate.
pub const GRAMMAR_VERSION: u16 = 2;

/// Returns the byte index where the first compound selector subject ends.
///
/// The scan understands CSS escape sequences, attribute brackets, and parentheses so
/// escaped breakpoint selectors such as `.\\32 xl\\:p-4` do not expose their hexadecimal escape
/// terminator as a descendant combinator.
#[must_use]
pub fn selector_subject_end(selector: &str) -> usize {
    let bytes = selector.as_bytes();
    let mut index = 0;
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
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
            b'\'' | b'"' if parentheses > 0 || brackets > 0 => {
                quote = Some(bytes[index]);
                index += 1;
            }
            b'\\' => {
                index += 1;
                if index < bytes.len() {
                    if bytes[index].is_ascii_hexdigit() {
                        let mut digits = 0;
                        while index < bytes.len() && digits < 6 && bytes[index].is_ascii_hexdigit()
                        {
                            index += 1;
                            digits += 1;
                        }
                        if index < bytes.len() && bytes[index].is_ascii_whitespace() {
                            index += 1;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'(' if brackets == 0 => {
                parentheses = parentheses.saturating_add(1);
                index += 1;
            }
            b')' if parentheses > 0 => {
                parentheses -= 1;
                index += 1;
            }
            b'[' => {
                brackets = brackets.saturating_add(1);
                index += 1;
            }
            b']' if brackets > 0 => {
                brackets -= 1;
                index += 1;
            }
            b'>' | b'+' | b'~' if parentheses == 0 && brackets == 0 => return index,
            byte if byte.is_ascii_whitespace() && parentheses == 0 && brackets == 0 => {
                return index;
            }
            _ => index += 1,
        }
    }
    selector.len()
}

/// A parsed utility candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CandidateAst<'source> {
    raw: &'source str,
    important: bool,
    variants: Vec<VariantAst<'source>>,
    utility: UtilityAst<'source>,
}

impl<'source> CandidateAst<'source> {
    /// Returns the original candidate text.
    #[must_use]
    pub const fn raw(&self) -> &'source str {
        self.raw
    }

    /// Returns whether the candidate has an important marker.
    #[must_use]
    pub const fn is_important(&self) -> bool {
        self.important
    }

    /// Returns the structured important marker.
    #[must_use]
    pub const fn important(&self) -> ImportantAst {
        if self.important {
            ImportantAst::Important
        } else {
            ImportantAst::None
        }
    }

    /// Returns variants in author order.
    #[must_use]
    pub fn variants(&self) -> &[VariantAst<'source>] {
        &self.variants
    }

    /// Returns the parsed base utility.
    #[must_use]
    pub const fn utility(&self) -> &UtilityAst<'source> {
        &self.utility
    }

    /// Returns the canonical native spelling with important normalized to trailing `!`.
    #[must_use]
    pub fn normalized(&self) -> String {
        let mut normalized = String::new();
        for (index, variant) in self.variants.iter().enumerate() {
            if index > 0 {
                normalized.push(':');
            }
            normalized.push_str(variant.raw);
        }
        if !self.variants.is_empty() {
            normalized.push(':');
        }
        normalized.push_str(self.utility.raw);
        if self.important {
            normalized.push('!');
        }
        normalized
    }

    /// Converts the borrowed AST into an owned representation for protocols and tooling.
    #[must_use]
    pub fn to_owned_ast(&self) -> CandidateAstOwned {
        CandidateAstOwned {
            raw: self.raw.to_owned(),
            important: self.important(),
            variants: self.variants.iter().copied().map(VariantAst::to_owned_ast).collect(),
            utility: self.utility.to_owned_ast(),
        }
    }
}

/// The canonical important marker state.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ImportantAst {
    /// No important marker was present.
    None,
    /// An important marker was present.
    Important,
}

impl ImportantAst {
    /// Returns whether this marker state is important.
    #[must_use]
    pub const fn is_important(self) -> bool {
        matches!(self, Self::Important)
    }
}

/// Owned form of [`CandidateAst`] for introspection and transport APIs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CandidateAstOwned {
    /// Original candidate text.
    pub raw: String,
    /// Important marker state.
    pub important: ImportantAst,
    /// Variants in author order.
    pub variants: Vec<VariantAstOwned>,
    /// Parsed base utility.
    pub utility: UtilityAstOwned,
}

/// A variant in a candidate's author-ordered variant chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct VariantAst<'source> {
    raw: &'source str,
    kind: VariantKind<'source>,
}

impl<'source> VariantAst<'source> {
    /// Returns the original variant segment.
    #[must_use]
    pub const fn raw(self) -> &'source str {
        self.raw
    }

    /// Returns the structural variant kind.
    #[must_use]
    pub const fn kind(self) -> VariantKind<'source> {
        self.kind
    }

    /// Converts this borrowed variant into an owned representation.
    #[must_use]
    pub fn to_owned_ast(self) -> VariantAstOwned {
        VariantAstOwned { raw: self.raw.to_owned(), kind: self.kind.to_owned() }
    }

    /// Returns whether this is an arbitrary selector variant.
    #[must_use]
    pub const fn is_arbitrary_selector(self) -> bool {
        matches!(self.kind, VariantKind::Arbitrary { .. })
    }

    /// Returns whether this is an arbitrary at-rule variant.
    #[must_use]
    pub const fn is_arbitrary_at_rule(self) -> bool {
        matches!(self.kind, VariantKind::ArbitraryAtRule { .. })
    }
}

/// Owned form of [`VariantAst`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct VariantAstOwned {
    /// Original variant segment.
    pub raw: String,
    /// Structural variant kind.
    pub kind: VariantKindOwned,
}

/// Structural forms of a parsed variant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum VariantKind<'source> {
    /// A named variant, optionally carrying an arbitrary value such as `data-[state=open]`.
    Named {
        /// The named variant prefix.
        name: &'source str,
        /// The optional variant value.
        value: Option<ValueAst<'source>>,
        /// An optional slash-separated variant modifier, such as a container or group label.
        modifier: Option<&'source str>,
    },
    /// An arbitrary selector variant such as `[&>*]`.
    Arbitrary {
        /// The selector content without the surrounding brackets.
        selector: &'source str,
    },
    /// An arbitrary at-rule variant such as `[@supports(display:grid)]`.
    ArbitraryAtRule {
        /// At-rule name without `@`.
        name: &'source str,
        /// At-rule prelude after the name.
        prelude: &'source str,
    },
}

impl<'source> VariantKind<'source> {
    fn to_owned(self) -> VariantKindOwned {
        match self {
            Self::Named { name, value, modifier } => VariantKindOwned::Named {
                name: name.to_owned(),
                value: value.map(ValueAst::to_owned),
                modifier: modifier.map(str::to_owned),
            },
            Self::Arbitrary { selector } => {
                VariantKindOwned::ArbitrarySelector { selector: selector.to_owned() }
            }
            Self::ArbitraryAtRule { name, prelude } => VariantKindOwned::ArbitraryAtRule {
                name: name.to_owned(),
                prelude: prelude.to_owned(),
            },
        }
    }
}

/// Owned structural forms of a variant.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum VariantKindOwned {
    /// A named variant and optional value.
    Named {
        /// Variant name.
        name: String,
        /// Optional value.
        value: Option<ValueAstOwned>,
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

/// A parsed base utility and its optional value and modifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct UtilityAst<'source> {
    raw: &'source str,
    negative: bool,
    family: &'source str,
    value: Option<ValueAst<'source>>,
    modifier: Option<ValueAst<'source>>,
    arbitrary_property: Option<ArbitraryPropertyAst<'source>>,
}

impl<'source> UtilityAst<'source> {
    /// Returns the original utility segment without variants or the important marker.
    #[must_use]
    pub const fn raw(self) -> &'source str {
        self.raw
    }

    /// Returns whether the utility has a leading negative marker.
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.negative
    }

    /// Returns the parsed utility family.
    #[must_use]
    pub const fn family(self) -> &'source str {
        self.family
    }

    /// Returns the optional utility value.
    #[must_use]
    pub const fn value(self) -> Option<ValueAst<'source>> {
        self.value
    }

    /// Returns the optional utility modifier.
    #[must_use]
    pub const fn modifier(self) -> Option<ValueAst<'source>> {
        self.modifier
    }

    /// Returns whether this utility is a structural arbitrary property.
    #[must_use]
    pub const fn is_arbitrary_property(self) -> bool {
        self.arbitrary_property.is_some()
    }

    /// Returns the parsed arbitrary property, if present.
    #[must_use]
    pub const fn arbitrary_property(self) -> Option<ArbitraryPropertyAst<'source>> {
        self.arbitrary_property
    }

    /// Converts this borrowed utility into an owned representation.
    #[must_use]
    pub fn to_owned_ast(self) -> UtilityAstOwned {
        UtilityAstOwned {
            raw: self.raw.to_owned(),
            negative: self.negative,
            family: self.family.to_owned(),
            value: self.value.map(ValueAst::to_owned),
            modifier: self.modifier.map(ValueAst::to_owned),
            arbitrary_property: self.arbitrary_property.map(ArbitraryPropertyAst::to_owned),
        }
    }
}

/// A parsed arbitrary property utility such as `[content-visibility:auto]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct ArbitraryPropertyAst<'source> {
    /// Complete content without the outer brackets.
    pub raw: &'source str,
    /// CSS property name.
    pub property: &'source str,
    /// CSS declaration value.
    pub value: ValueAst<'source>,
}

impl<'source> ArbitraryPropertyAst<'source> {
    /// Converts the property AST into an owned representation.
    #[must_use]
    pub fn to_owned(self) -> ArbitraryPropertyAstOwned {
        ArbitraryPropertyAstOwned {
            raw: self.raw.to_owned(),
            property: self.property.to_owned(),
            value: self.value.to_owned(),
        }
    }
}

/// Owned form of [`UtilityAst`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct UtilityAstOwned {
    /// Original utility segment.
    pub raw: String,
    /// Negative marker state.
    pub negative: bool,
    /// Utility family, or an empty string for arbitrary properties.
    pub family: String,
    /// Optional value.
    pub value: Option<ValueAstOwned>,
    /// Optional modifier.
    pub modifier: Option<ValueAstOwned>,
    /// Optional arbitrary property.
    pub arbitrary_property: Option<ArbitraryPropertyAstOwned>,
}

/// Owned form of [`ArbitraryPropertyAst`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ArbitraryPropertyAstOwned {
    /// Complete content without the outer brackets.
    pub raw: String,
    /// CSS property name.
    pub property: String,
    /// CSS declaration value.
    pub value: ValueAstOwned,
}

/// A named or bracketed utility/variant value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum ValueAst<'source> {
    /// A value made of the candidate's non-bracketed source text.
    Named(&'source str),
    /// A value with balanced brackets, retaining both raw and inner text.
    Arbitrary {
        /// The value including its surrounding brackets.
        raw: &'source str,
        /// The value excluding its surrounding brackets.
        content: &'source str,
    },
    /// A typed arbitrary value such as `[color:var(--brand)]`.
    TypedArbitrary {
        /// The value including its surrounding brackets.
        raw: &'source str,
        /// Type hint such as `color` or `length`.
        hint: &'source str,
        /// The hinted CSS content without the type prefix.
        content: &'source str,
    },
    /// A custom-property reference such as `(--brand)` or `(length:--size)`.
    CustomProperty {
        /// The value including its surrounding parentheses.
        raw: &'source str,
        /// Optional type hint such as `color` or `length`.
        hint: Option<&'source str>,
        /// Custom property name including the leading `--`.
        name: &'source str,
    },
    /// A numeric fraction such as `1/2`.
    Fraction {
        /// The original numerator, slash and denominator.
        raw: &'source str,
        /// Fraction numerator.
        numerator: &'source str,
        /// Fraction denominator.
        denominator: &'source str,
    },
}

impl<'source> ValueAst<'source> {
    /// Returns the value exactly as represented in the candidate.
    #[must_use]
    pub const fn raw(self) -> &'source str {
        match self {
            Self::Named(value) => value,
            Self::Arbitrary { raw, .. } => raw,
            Self::TypedArbitrary { raw, .. } => raw,
            Self::CustomProperty { raw, .. } => raw,
            Self::Fraction { raw, .. } => raw,
        }
    }

    /// Returns the semantic value content without its outer syntax.
    #[must_use]
    pub const fn content(self) -> &'source str {
        match self {
            Self::Named(value) => value,
            Self::Arbitrary { content, .. } => content,
            Self::TypedArbitrary { content, .. } => content,
            Self::CustomProperty { name, .. } => name,
            Self::Fraction { raw, .. } => raw,
        }
    }

    /// Returns whether this is an arbitrary or custom-property runtime value.
    #[must_use]
    pub const fn is_arbitrary(self) -> bool {
        matches!(
            self,
            Self::Arbitrary { .. } | Self::TypedArbitrary { .. } | Self::CustomProperty { .. }
        )
    }

    /// Returns the type hint for a typed arbitrary or custom-property value.
    #[must_use]
    pub const fn type_hint(self) -> Option<&'source str> {
        match self {
            Self::TypedArbitrary { hint, .. } => Some(hint),
            Self::CustomProperty { hint, .. } => hint,
            _ => None,
        }
    }

    /// Returns the fraction components when this is a fraction.
    #[must_use]
    pub const fn fraction(self) -> Option<(&'source str, &'source str)> {
        match self {
            Self::Fraction { numerator, denominator, .. } => Some((numerator, denominator)),
            _ => None,
        }
    }
}

impl<'source> ValueAst<'source> {
    fn to_owned(self) -> ValueAstOwned {
        match self {
            Self::Named(value) => ValueAstOwned::Named(value.to_owned()),
            Self::Arbitrary { raw, content } => {
                ValueAstOwned::Arbitrary { raw: raw.to_owned(), content: content.to_owned() }
            }
            Self::TypedArbitrary { raw, hint, content } => ValueAstOwned::TypedArbitrary {
                raw: raw.to_owned(),
                hint: hint.to_owned(),
                content: content.to_owned(),
            },
            Self::CustomProperty { raw, hint, name } => ValueAstOwned::CustomProperty {
                raw: raw.to_owned(),
                hint: hint.map(str::to_owned),
                name: name.to_owned(),
            },
            Self::Fraction { numerator, denominator, .. } => ValueAstOwned::Fraction {
                numerator: numerator.to_owned(),
                denominator: denominator.to_owned(),
            },
        }
    }
}

/// Owned form of [`ValueAst`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum ValueAstOwned {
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

/// The category of a parser failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParseErrorKind {
    /// The candidate was empty.
    EmptyCandidate,
    /// A variant segment was empty.
    EmptyVariant,
    /// The utility segment was empty.
    EmptyUtility,
    /// A utility or named variant had no name.
    MissingName,
    /// A value was required but absent.
    MissingValue,
    /// An arbitrary value did not have a closing bracket.
    UnterminatedArbitraryValue,
    /// An arbitrary value had no content.
    EmptyArbitraryValue,
    /// Characters followed a complete arbitrary value where none were allowed.
    UnexpectedTrailingCharacters,
    /// An arbitrary property did not contain a top-level property/value separator.
    InvalidArbitraryProperty,
    /// A parenthesized value was not a valid custom-property reference.
    InvalidCustomProperty,
    /// The candidate has more nested variants than can be rendered safely.
    TooManyVariants,
    /// The input bytes were not valid UTF-8.
    InvalidUtf8,
}

impl ParseErrorKind {
    const fn code(self) -> DiagnosticCode {
        let code = match self {
            Self::EmptyCandidate => "syntax.empty-candidate",
            Self::EmptyVariant => "syntax.empty-variant",
            Self::EmptyUtility => "syntax.empty-utility",
            Self::MissingName => "syntax.missing-name",
            Self::MissingValue => "syntax.missing-value",
            Self::UnterminatedArbitraryValue => "syntax.unterminated-arbitrary-value",
            Self::EmptyArbitraryValue => "syntax.empty-arbitrary-value",
            Self::UnexpectedTrailingCharacters => "syntax.unexpected-trailing-characters",
            Self::InvalidArbitraryProperty => "syntax.invalid-arbitrary-property",
            Self::InvalidCustomProperty => "syntax.invalid-custom-property",
            Self::TooManyVariants => "syntax.too-many-variants",
            Self::InvalidUtf8 => "syntax.invalid-utf8",
        };
        DiagnosticCode::new(code)
    }
}

/// A non-panicking parser error with a byte offset in the candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError {
    kind: ParseErrorKind,
    offset: usize,
}

impl ParseError {
    const fn new(kind: ParseErrorKind, offset: usize) -> Self {
        Self { kind, offset }
    }

    fn shifted(self, base: usize) -> Self {
        Self::new(self.kind, base + self.offset)
    }

    /// Returns the parser error category.
    #[must_use]
    pub const fn kind(&self) -> ParseErrorKind {
        self.kind
    }

    /// Returns the byte offset at which parsing could no longer continue.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Converts the error into a source-aware diagnostic.
    #[must_use]
    pub fn to_diagnostic(&self, source: SourceId, span: Span) -> Diagnostic {
        let relative = u32::try_from(self.offset).unwrap_or(u32::MAX);
        let absolute = if span.is_empty() {
            span.start().saturating_add(relative)
        } else {
            span.start() + relative.min(span.len())
        };
        self.to_diagnostic_at_source_span(source, Span::empty(absolute))
    }

    /// Converts the error using a mapped source span rather than adding its candidate offset.
    /// A decoder can use the complete source candidate if the exact byte is not representable.
    #[must_use]
    pub fn to_diagnostic_at_source_span(&self, source: SourceId, span: Span) -> Diagnostic {
        let byte = span.start();
        Diagnostic::error(self.kind.code(), format!("{} at byte {byte}", self.description()))
            .with_source(source)
            .with_span(span)
            .with_explanation("The candidate does not match the versioned native class grammar.")
    }

    fn description(&self) -> &'static str {
        match self.kind {
            ParseErrorKind::EmptyCandidate => "candidate is empty",
            ParseErrorKind::EmptyVariant => "variant segment is empty",
            ParseErrorKind::EmptyUtility => "utility segment is empty",
            ParseErrorKind::MissingName => "utility or variant name is missing",
            ParseErrorKind::MissingValue => "utility value is missing",
            ParseErrorKind::UnterminatedArbitraryValue => "arbitrary value is not closed",
            ParseErrorKind::EmptyArbitraryValue => "arbitrary value is empty",
            ParseErrorKind::UnexpectedTrailingCharacters => "unexpected characters in candidate",
            ParseErrorKind::InvalidArbitraryProperty => {
                "arbitrary property must contain a property and value separated by `:`"
            }
            ParseErrorKind::InvalidCustomProperty => {
                "parenthesized values must reference a custom property such as `(--brand)`"
            }
            ParseErrorKind::TooManyVariants => "variant nesting limit exceeded",
            ParseErrorKind::InvalidUtf8 => "candidate bytes are not valid UTF-8",
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} at byte {}", self.description(), self.offset)
    }
}

impl std::error::Error for ParseError {}

/// Parses one candidate into a borrowed AST.
pub fn parse(candidate: &str) -> Result<CandidateAst<'_>, ParseError> {
    if candidate.is_empty() {
        return Err(ParseError::new(ParseErrorKind::EmptyCandidate, 0));
    }

    if candidate.starts_with("!!") {
        return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, 1));
    }
    if candidate.ends_with("!!") {
        return Err(ParseError::new(
            ParseErrorKind::UnexpectedTrailingCharacters,
            candidate.len() - 1,
        ));
    }

    let (leading_important, body) =
        candidate.strip_prefix('!').map_or((false, candidate), |body| (true, body));
    let (trailing_important, body) =
        body.strip_suffix('!').map_or((false, body), |body| (true, body));
    if leading_important && trailing_important {
        return Err(ParseError::new(
            ParseErrorKind::UnexpectedTrailingCharacters,
            candidate.len() - 1,
        ));
    }
    let important = leading_important || trailing_important;
    if body.is_empty() {
        return Err(ParseError::new(ParseErrorKind::EmptyUtility, candidate.len()));
    }

    let mut offset = usize::from(leading_important);
    let segments = split_variants(body).map_err(|error| error.shifted(offset))?;
    let Some((utility_segment, variant_segments)) = segments.split_last() else {
        return Err(ParseError::new(ParseErrorKind::EmptyUtility, offset));
    };
    let mut variants = Vec::with_capacity(variant_segments.len());
    for segment in variant_segments {
        if segment.is_empty() {
            return Err(ParseError::new(ParseErrorKind::EmptyVariant, offset));
        }
        variants.push(parse_variant(segment).map_err(|error| error.shifted(offset))?);
        offset += segment.len() + 1;
    }
    if utility_segment.is_empty() {
        return Err(ParseError::new(ParseErrorKind::EmptyUtility, offset));
    }
    if utility_segment.starts_with('!') {
        return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, offset));
    }
    let utility = parse_utility(utility_segment).map_err(|error| error.shifted(offset))?;

    Ok(CandidateAst { raw: candidate, important, variants, utility })
}

/// Parses bytes safely, returning a typed error for invalid UTF-8.
pub fn parse_bytes(candidate: &[u8]) -> Result<CandidateAst<'_>, ParseError> {
    let text = str::from_utf8(candidate)
        .map_err(|error| ParseError::new(ParseErrorKind::InvalidUtf8, error.valid_up_to()))?;
    parse(text)
}

fn parse_variant(segment: &str) -> Result<VariantAst<'_>, ParseError> {
    let (base_segment, modifier) = split_modifier(segment);
    if modifier == Some("") {
        return Err(ParseError::new(ParseErrorKind::MissingValue, segment.len()));
    }
    if base_segment.starts_with('[') {
        let closing = matching_bracket(segment, 0)?;
        if closing + 1 != segment.len() {
            return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, closing + 1));
        }
        if closing == 1 {
            return Err(ParseError::new(ParseErrorKind::EmptyArbitraryValue, 1));
        }
        let content = &base_segment[1..closing];
        if content.starts_with('@') {
            let (name, prelude) = split_at_rule(content)
                .ok_or_else(|| ParseError::new(ParseErrorKind::MissingName, 1))?;
            return Ok(VariantAst {
                raw: segment,
                kind: VariantKind::ArbitraryAtRule { name, prelude },
            });
        }
        return Ok(VariantAst { raw: segment, kind: VariantKind::Arbitrary { selector: content } });
    }

    if base_segment.starts_with("@[") {
        let value = parse_value_exact(base_segment, 1)?;
        return Ok(VariantAst {
            raw: segment,
            kind: VariantKind::Named { name: "@", value: Some(value), modifier },
        });
    }

    if let Some(value_start) = find_top_level_sequence(base_segment, "-[")
        .or_else(|| find_top_level_sequence(base_segment, "-("))
    {
        let name = &base_segment[..value_start];
        if name.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingName, 0));
        }
        reject_structural_name_delimiters(name)?;
        let value = parse_value_exact(base_segment, value_start + 1)?;
        return Ok(VariantAst {
            raw: segment,
            kind: VariantKind::Named { name, value: Some(value), modifier },
        });
    }

    if base_segment.is_empty() {
        return Err(ParseError::new(ParseErrorKind::MissingName, 0));
    }
    reject_structural_name_delimiters(base_segment)?;
    Ok(VariantAst {
        raw: segment,
        kind: VariantKind::Named { name: base_segment, value: None, modifier },
    })
}

fn reject_structural_name_delimiters(name: &str) -> Result<(), ParseError> {
    let mut escaped = false;
    for (offset, byte) in name.bytes().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if matches!(byte, b'[' | b']' | b'(' | b')') {
            return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, offset));
        }
    }
    Ok(())
}

fn parse_utility(segment: &str) -> Result<UtilityAst<'_>, ParseError> {
    if segment.starts_with('[') {
        return parse_arbitrary_property(segment);
    }
    let (base, modifier_text) = split_modifier(segment);
    if base.is_empty() {
        return Err(ParseError::new(ParseErrorKind::EmptyUtility, 0));
    }

    let (negative, unsigned) =
        base.strip_prefix('-').map_or((false, base), |unsigned| (true, unsigned));
    if unsigned.is_empty() {
        return Err(ParseError::new(ParseErrorKind::MissingName, 0));
    }
    if negative && unsigned.starts_with('[') {
        return Err(ParseError::new(ParseErrorKind::InvalidArbitraryProperty, 0));
    }

    let (family, mut value) =
        split_utility(unsigned).map_err(|error| error.shifted(usize::from(negative)))?;
    reject_structural_name_delimiters(family)
        .map_err(|error| error.shifted(usize::from(negative)))?;
    let mut modifier = modifier_text
        .map(|text| parse_value_exact(text, 0).map_err(|error| error.shifted(base.len() + 1)))
        .transpose()?;

    if let (Some(ValueAst::Named(numerator)), Some(ValueAst::Named(denominator))) =
        (value, modifier)
    {
        if is_fraction_utility_family(family)
            && is_fraction_part(numerator)
            && is_fraction_part(denominator)
        {
            let raw = &segment[base.len() - numerator.len()..];
            value = Some(ValueAst::Fraction { raw, numerator, denominator });
            modifier = None;
        }
    }

    Ok(UtilityAst { raw: segment, negative, family, value, modifier, arbitrary_property: None })
}

fn parse_arbitrary_property(segment: &str) -> Result<UtilityAst<'_>, ParseError> {
    let closing = matching_bracket(segment, 0)?;
    if closing + 1 != segment.len() {
        return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, closing + 1));
    }
    if closing == 1 {
        return Err(ParseError::new(ParseErrorKind::EmptyArbitraryValue, 1));
    }
    let content = &segment[1..closing];
    let (property, value_start) = find_top_level_delimiter(content, ':')
        .ok_or_else(|| ParseError::new(ParseErrorKind::InvalidArbitraryProperty, 1))?;
    if property.is_empty() {
        return Err(ParseError::new(ParseErrorKind::MissingName, 1));
    }
    let value_start = value_start + 1;
    if value_start >= content.len() {
        return Err(ParseError::new(ParseErrorKind::MissingValue, closing));
    }
    let value_content = &content[value_start..];
    if value_content.is_empty() {
        return Err(ParseError::new(ParseErrorKind::MissingValue, closing));
    }
    let value = ValueAst::Named(value_content);
    Ok(UtilityAst {
        raw: segment,
        negative: false,
        family: "",
        value: None,
        modifier: None,
        arbitrary_property: Some(ArbitraryPropertyAst { raw: content, property, value }),
    })
}

fn split_at_rule(content: &str) -> Option<(&str, &str)> {
    let content = content.strip_prefix('@')?;
    let name_end = content
        .char_indices()
        .find(|(_, character)| character.is_whitespace() || *character == '(')
        .map_or(content.len(), |(index, _)| index);
    let name = content.get(..name_end)?;
    if name.is_empty() {
        return None;
    }
    let prelude = content.get(name_end..)?.trim_start();
    if prelude.is_empty() {
        return None;
    }
    Some((name, prelude))
}

fn is_fraction_part(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_fraction_utility_family(family: &str) -> bool {
    matches!(
        family,
        "w" | "h"
            | "min-w"
            | "max-w"
            | "min-h"
            | "max-h"
            | "size"
            | "basis"
            | "translate"
            | "translate-x"
            | "translate-y"
            | "translate-z"
    )
}

fn split_utility(segment: &str) -> Result<(&str, Option<ValueAst<'_>>), ParseError> {
    if let Some(value_start) =
        find_top_level_sequence(segment, "-[").or_else(|| find_top_level_sequence(segment, "-("))
    {
        let family = &segment[..value_start];
        if family.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingName, 0));
        }
        let value = parse_value_exact(segment, value_start + 1)?;
        return Ok((family, Some(value)));
    }

    if COMPOUND_UTILITY_FAMILIES.binary_search(&segment).is_ok() {
        return Ok((segment, None));
    }
    for (boundary, _) in segment.rmatch_indices('-') {
        let family = &segment[..boundary];
        if COMPOUND_UTILITY_FAMILIES.binary_search(&family).is_ok() {
            let value = parse_value_exact(segment, boundary + 1)?;
            return Ok((family, Some(value)));
        }
    }

    if let Some(value_start) = find_top_level_char(segment, '-') {
        let family = &segment[..value_start];
        if family.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingName, 0));
        }
        let value = parse_value_exact(segment, value_start + 1)?;
        return Ok((family, Some(value)));
    }

    Ok((segment, None))
}

// Sorted for binary search. Delimiter boundaries are tried longest first.
const COMPOUND_UTILITY_FAMILIES: &[&str] = &[
    "align-content",
    "align-items",
    "align-self",
    "aspect-ratio",
    "auto-cols",
    "auto-rows",
    "backdrop-blur",
    "backdrop-brightness",
    "backdrop-contrast",
    "backdrop-grayscale",
    "backdrop-hue-rotate",
    "backdrop-invert",
    "backdrop-opacity",
    "backdrop-saturate",
    "backdrop-sepia",
    "background-attachment",
    "background-blend",
    "background-clip",
    "background-origin",
    "background-position",
    "background-repeat",
    "background-size",
    "bg-blend",
    "bg-conic",
    "bg-linear",
    "bg-radial",
    "border-b",
    "border-e",
    "border-l",
    "border-r",
    "border-radius",
    "border-s",
    "border-spacing",
    "border-style",
    "border-t",
    "border-width",
    "border-x",
    "border-y",
    "box-decoration",
    "box-sizing",
    "break-after",
    "break-before",
    "break-inside",
    "col-end",
    "col-span",
    "col-start",
    "contain-intrinsic",
    "divide-x",
    "divide-y",
    "drop-shadow",
    "font-family",
    "font-size",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "gap-x",
    "gap-y",
    "grid-cols",
    "grid-column",
    "grid-flow",
    "grid-row",
    "grid-rows",
    "hue-rotate",
    "inset-x",
    "inset-y",
    "justify-items",
    "justify-self",
    "letter-spacing",
    "line-clamp",
    "line-height",
    "mask-b-from",
    "mask-b-to",
    "mask-clip",
    "mask-composite",
    "mask-conic",
    "mask-conic-from",
    "mask-conic-to",
    "mask-l-from",
    "mask-l-to",
    "mask-linear",
    "mask-linear-from",
    "mask-linear-to",
    "mask-mode",
    "mask-origin",
    "mask-position",
    "mask-r-from",
    "mask-r-to",
    "mask-radial",
    "mask-radial-at",
    "mask-radial-from",
    "mask-radial-to",
    "mask-repeat",
    "mask-size",
    "mask-t-from",
    "mask-t-to",
    "mask-type",
    "mask-x-from",
    "mask-x-to",
    "mask-y-from",
    "mask-y-to",
    "max-h",
    "max-w",
    "min-h",
    "min-w",
    "mix-blend",
    "object-position",
    "outline-offset",
    "outline-width",
    "overflow-x",
    "overflow-y",
    "overscroll-x",
    "overscroll-y",
    "place-content",
    "place-items",
    "place-self",
    "pointer-events",
    "ring-offset",
    "rotate-x",
    "rotate-y",
    "rotate-z",
    "rounded-b",
    "rounded-e",
    "rounded-l",
    "rounded-r",
    "rounded-s",
    "rounded-t",
    "row-end",
    "row-span",
    "row-start",
    "scale-x",
    "scale-y",
    "scale-z",
    "scroll-m",
    "scroll-margin",
    "scroll-mb",
    "scroll-ml",
    "scroll-mr",
    "scroll-mt",
    "scroll-mx",
    "scroll-my",
    "scroll-p",
    "scroll-padding",
    "scroll-pb",
    "scroll-pl",
    "scroll-pr",
    "scroll-pt",
    "scroll-px",
    "scroll-py",
    "scroll-snap",
    "skew-x",
    "skew-y",
    "space-x",
    "space-y",
    "stroke-width",
    "text-align",
    "text-decoration",
    "text-indent",
    "text-overflow",
    "text-shadow",
    "text-underline",
    "text-underline-offset",
    "text-wrap",
    "touch-action",
    "transform-origin",
    "transform-style",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing",
    "translate-x",
    "translate-y",
    "translate-z",
    "underline-offset",
    "user-select",
    "will-change",
    "word-break",
];

fn split_modifier(segment: &str) -> (&str, Option<&str>) {
    find_top_level_char(segment, '/')
        .map_or((segment, None), |index| (&segment[..index], Some(&segment[index + 1..])))
}

/// Parses one utility value beginning at `start` within `input`.
///
/// This is primarily used by semantic registries that support compound utility family names.
pub fn parse_value_at(input: &str, start: usize) -> Result<ValueAst<'_>, ParseError> {
    parse_value_exact(input, start)
}

fn parse_value_exact(input: &str, start: usize) -> Result<ValueAst<'_>, ParseError> {
    if start >= input.len() {
        return Err(ParseError::new(ParseErrorKind::MissingValue, start));
    }

    let Some(value) = input.get(start..) else {
        return Err(ParseError::new(ParseErrorKind::InvalidUtf8, start));
    };
    let first = value.chars().next().expect("the value is nonempty");
    if first == '[' {
        let closing = matching_bracket(input, start)?;
        if closing == start + 1 {
            return Err(ParseError::new(ParseErrorKind::EmptyArbitraryValue, start + 1));
        }
        if closing + 1 != input.len() {
            return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, closing + 1));
        }
        let content = &input[start + 1..closing];
        if let Some((hint, separator)) = find_top_level_delimiter(content, ':') {
            if is_type_hint(hint) && separator + 1 < content.len() {
                return Ok(ValueAst::TypedArbitrary {
                    raw: &input[start..=closing],
                    hint,
                    content: &content[separator + 1..],
                });
            }
        }
        return Ok(ValueAst::Arbitrary { raw: &input[start..=closing], content });
    }

    if first == '(' {
        let closing = matching_parenthesis(input, start)?;
        if closing + 1 != input.len() {
            return Err(ParseError::new(ParseErrorKind::UnexpectedTrailingCharacters, closing + 1));
        }
        let content = &input[start + 1..closing];
        let (hint, name) = match content.split_once(':') {
            Some((hint, name)) if is_type_hint(hint) => (Some(hint), name),
            _ => (None, content),
        };
        if !valid_custom_property_name(name) {
            return Err(ParseError::new(ParseErrorKind::InvalidCustomProperty, start));
        }
        return Ok(ValueAst::CustomProperty { raw: &input[start..=closing], hint, name });
    }

    if value.contains(['[', ']']) {
        return Err(ParseError::new(ParseErrorKind::UnterminatedArbitraryValue, start));
    }
    Ok(ValueAst::Named(value))
}

fn valid_custom_property_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("--") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .chars()
            .all(|character| character.is_alphanumeric() || character == '-' || character == '_')
}

fn matching_parenthesis(input: &str, open: usize) -> Result<usize, ParseError> {
    let mut depth = 0_u32;
    let mut escaped = false;
    let mut quote = None;

    for (relative, character) in input[open..].char_indices() {
        let index = open + relative;
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' => depth = depth.saturating_add(1),
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(index);
                }
            }
            _ => {}
        }
    }

    Err(ParseError::new(ParseErrorKind::UnterminatedArbitraryValue, open))
}

// The apostrophe in an unquoted word should not hide structural delimiters.
fn embedded_apostrophe(input: &str, index: usize) -> bool {
    input[..index].chars().next_back().is_some_and(char::is_alphanumeric)
        && input[index + 1..].chars().next().is_some_and(char::is_alphanumeric)
}

fn matching_bracket(input: &str, open: usize) -> Result<usize, ParseError> {
    let mut depth = 0_u32;
    let mut parentheses = 0_u32;
    let mut escaped = false;
    let mut quote = None;

    for (relative, character) in input[open..].char_indices() {
        let index = open + relative;
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' if embedded_apostrophe(input, index) => {}
            '\'' | '"' => quote = Some(character),
            '[' if parentheses == 0 => depth = depth.saturating_add(1),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            ']' if parentheses == 0 => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(index);
                }
            }
            _ => {}
        }
    }

    Err(ParseError::new(ParseErrorKind::UnterminatedArbitraryValue, open))
}

// Each variant can introduce another nested CSS rule. Bound the chain before
// allocating the AST so every consumer can traverse and drop it safely.
const MAX_VARIANTS: usize = 32;

fn split_variants(input: &str) -> Result<Vec<&str>, ParseError> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut bracket_depth = 0_u32;
    let mut parentheses = 0_u32;
    let mut escaped = false;
    let mut quote = None;

    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' if embedded_apostrophe(input, index) => {}
            '\'' | '"' => quote = Some(character),
            '[' if parentheses == 0 => bracket_depth = bracket_depth.saturating_add(1),
            ']' if parentheses == 0 => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            ':' if bracket_depth == 0 && parentheses == 0 => {
                if pieces.len() == MAX_VARIANTS {
                    return Err(ParseError::new(ParseErrorKind::TooManyVariants, start));
                }
                pieces.push(&input[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    pieces.push(&input[start..]);
    Ok(pieces)
}

fn find_top_level_char(input: &str, target: char) -> Option<usize> {
    find_top_level(input, |character| character == target)
}

fn find_top_level_sequence(input: &str, target: &str) -> Option<usize> {
    let target_start = target.chars().next()?;
    let mut bracket_depth = 0_u32;
    let mut parentheses = 0_u32;
    let mut escaped = false;
    let mut quote = None;

    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' if embedded_apostrophe(input, index) => {}
            '\'' | '"' => quote = Some(character),
            '[' if parentheses == 0 => bracket_depth = bracket_depth.saturating_add(1),
            ']' if parentheses == 0 => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            character
                if character == target_start
                    && bracket_depth == 0
                    && parentheses == 0
                    && input[index..].starts_with(target) =>
            {
                return Some(index);
            }
            _ => {}
        }
    }
    None
}

fn find_top_level<F>(input: &str, mut predicate: F) -> Option<usize>
where
    F: FnMut(char) -> bool,
{
    let mut bracket_depth = 0_u32;
    let mut parentheses = 0_u32;
    let mut escaped = false;
    let mut quote = None;
    for (index, character) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' if embedded_apostrophe(input, index) => {}
            '\'' | '"' => quote = Some(character),
            '[' if parentheses == 0 => bracket_depth = bracket_depth.saturating_add(1),
            ']' if parentheses == 0 => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            character if bracket_depth == 0 && parentheses == 0 && predicate(character) => {
                return Some(index);
            }
            _ => {}
        }
    }
    None
}

fn find_top_level_delimiter(input: &str, delimiter: char) -> Option<(&str, usize)> {
    let index = find_top_level_char(input, delimiter)?;
    Some((&input[..index], index))
}

fn is_type_hint(value: &str) -> bool {
    matches!(
        value,
        "angle"
            | "color"
            | "image"
            | "length"
            | "number"
            | "percentage"
            | "position"
            | "ratio"
            | "url"
    )
}

/// An error returned by [`decode_arbitrary`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeErrorKind {
    /// The arbitrary value ended while a quote was open.
    UnterminatedQuote,
}

/// A non-panicking arbitrary-value decoding error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecodeError {
    kind: DecodeErrorKind,
    offset: usize,
}

impl DecodeError {
    /// Returns the error category.
    #[must_use]
    pub const fn kind(self) -> DecodeErrorKind {
        self.kind
    }

    /// Returns the byte offset at which decoding stopped.
    #[must_use]
    pub const fn offset(self) -> usize {
        self.offset
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "arbitrary value has an unterminated quote at byte {}", self.offset)
    }
}

impl std::error::Error for DecodeError {}

/// Decodes the shared underscore and escape rules for arbitrary CSS content.
///
/// Unescaped underscores become spaces outside quoted strings and URL functions. Escaped
/// underscores remain literal underscores. The function does not evaluate CSS or permit unsafe
/// fragments; semantic consumers remain responsible for safety validation.
pub fn decode_arbitrary(input: &str) -> Result<String, DecodeError> {
    let mut output = String::with_capacity(input.len());
    let mut quote = None;
    let mut escaped = false;
    let mut url_depth = None;
    let mut parentheses = 0_u32;

    for (index, character) in input.char_indices() {
        if escaped {
            if matches!(character, ';' | '{' | '}') {
                output.push('\\');
            }
            output.push(character);
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(quote_character) = quote {
            output.push(character);
            if character == quote_character {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' if embedded_apostrophe(input, index) => output.push(character),
            '\'' | '"' => {
                quote = Some(character);
                output.push(character);
            }
            '_' if url_depth.is_none() => output.push(' '),
            '(' => {
                let is_url = output
                    .trim_end_matches(|character: char| character.is_ascii_whitespace())
                    .rsplit(|character: char| !character.is_ascii_alphabetic())
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case("url"));
                parentheses = parentheses.saturating_add(1);
                if is_url && url_depth.is_none() {
                    url_depth = Some(parentheses);
                }
                output.push(character);
            }
            ')' => {
                if url_depth == Some(parentheses) {
                    url_depth = None;
                }
                parentheses = parentheses.saturating_sub(1);
                output.push(character);
            }
            _ => output.push(character),
        }
    }

    if escaped {
        output.push('\\');
    }
    if quote.is_some() {
        return Err(DecodeError { kind: DecodeErrorKind::UnterminatedQuote, offset: input.len() });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use windrust_span::{SourceId, Span};

    use super::{
        decode_arbitrary, parse, parse_bytes, parse_value_at, selector_subject_end, ParseErrorKind,
        ValueAst, VariantKind,
    };

    #[test]
    fn parses_embedded_apostrophe_without_hiding_modifiers() {
        assert!(parse("content-[don't]/2").is_ok());
        assert!(parse("bg-[url(john's.jpg)]/50").is_ok());
        assert!(parse("content-['inside ] brackets']").is_ok());
        assert_eq!(decode_arbitrary("don't_stop").unwrap(), "don't stop");
    }

    #[test]
    fn rejects_unescaped_structural_delimiters_in_names() {
        for raw in ["da[ta]:p-4", "da[ta]-[x]:p-4", "a[b]c", "a(b)c", "a[b]c-[x]"] {
            assert_eq!(
                parse(raw).unwrap_err().kind(),
                ParseErrorKind::UnexpectedTrailingCharacters,
                "{raw}"
            );
        }
        assert_eq!(
            parse("-[color:red]").unwrap_err().kind(),
            ParseErrorKind::InvalidArbitraryProperty
        );
        for raw in
            [r"a\[b\]c", r"da\[ta\]:p-4", "data-[state=open]:p-4", "[color:red]", "-mt-[2px]"]
        {
            assert!(parse(raw).is_ok(), "{raw}");
        }
    }

    #[test]
    fn parses_variants_values_modifiers_and_important() {
        let candidate = parse("!md:hover:bg-red-500/50").expect("candidate is valid");

        assert!(candidate.is_important());
        assert_eq!(candidate.variants().len(), 2);
        assert_eq!(candidate.variants()[0].raw(), "md");
        assert_eq!(candidate.variants()[1].raw(), "hover");
        assert_eq!(candidate.utility().family(), "bg");
        assert_eq!(candidate.utility().value().map(ValueAst::content), Some("red-500"));
        assert_eq!(candidate.utility().modifier().map(ValueAst::content), Some("50"));
    }

    #[test]
    fn parses_brackets_inside_functions_without_consuming_the_outer_delimiter() {
        for candidate in
            ["[&:is([data-x])]:p-2", "grid-cols-[repeat(2,[col]_1fr)]", "[&:is(foo]bar):hover]:p-2"]
        {
            assert!(parse(candidate).is_ok(), "{candidate}");
        }
    }

    #[test]
    fn parses_negative_and_arbitrary_values_structurally() {
        let candidate = parse("-grid-cols-[1fr_2fr]").expect("candidate is valid");
        let value = candidate.utility().value().expect("value is present");

        assert!(candidate.utility().is_negative());
        assert_eq!(candidate.utility().family(), "grid-cols");
        assert!(value.is_arbitrary());
        assert_eq!(value.raw(), "[1fr_2fr]");
        assert_eq!(value.content(), "1fr_2fr");
    }

    #[test]
    fn parses_custom_property_values_structurally() {
        let candidate = parse("bg-(--brand)").expect("custom property value is valid");
        let value = candidate.utility().value().expect("value is present");
        assert_eq!(
            value,
            ValueAst::CustomProperty { raw: "(--brand)", hint: None, name: "--brand" }
        );
        assert_eq!(value.content(), "--brand");
        assert!(value.is_arbitrary());

        let typed = parse("text-(length:--size)").expect("typed custom property is valid");
        let value = typed.utility().value().expect("value is present");
        assert_eq!(
            value,
            ValueAst::CustomProperty {
                raw: "(length:--size)",
                hint: Some("length"),
                name: "--size",
            }
        );
        assert_eq!(value.type_hint(), Some("length"));
        assert!(matches!(
            typed.to_owned_ast().utility.value.expect("owned value"),
            crate::ValueAstOwned::CustomProperty { raw, .. } if raw == "(length:--size)"
        ));

        let variant = parse("min-(length:--width):p-4").expect("variant value is valid");
        assert!(matches!(
            variant.variants()[0].kind(),
            VariantKind::Named {
                name: "min",
                value: Some(ValueAst::CustomProperty { name: "--width", .. }),
                modifier: None,
            }
        ));

        for invalid in ["bg-(brand)", "bg-(--brand", "bg-()", "bg-(length:brand)"] {
            assert!(parse(invalid).is_err(), "{invalid} must be rejected");
        }
    }

    #[test]
    fn parses_variant_modifiers_outside_arbitrary_values() {
        let named = parse("cq-md/main:p-4").expect("named container variant is valid");
        assert!(matches!(
            named.variants()[0].kind(),
            VariantKind::Named { name: "cq-md", value: None, modifier: Some("main") }
        ));

        let arbitrary = parse("cq-[30rem]/main:p-4").expect("arbitrary container variant is valid");
        assert!(matches!(
            arbitrary.variants()[0].kind(),
            VariantKind::Named {
                name: "cq",
                value: Some(ValueAst::Arbitrary { content: "30rem", .. }),
                modifier: Some("main"),
            }
        ));

        let labeled = parse("group-hover/sidebar:p-4").expect("labeled group variant is valid");
        assert!(matches!(
            labeled.variants()[0].kind(),
            VariantKind::Named { name: "group-hover", value: None, modifier: Some("sidebar") }
        ));
    }

    #[test]
    fn parses_arbitrary_variants_and_variant_values() {
        let arbitrary = parse("[&>*]:p-4").expect("candidate is valid");
        assert_eq!(arbitrary.variants()[0].kind(), VariantKind::Arbitrary { selector: "&>*" });

        let data = parse("data-[state=open]:opacity-100").expect("candidate is valid");
        assert_eq!(
            data.variants()[0].kind(),
            VariantKind::Named {
                name: "data",
                value: Some(ValueAst::Arbitrary { raw: "[state=open]", content: "state=open" }),
                modifier: None,
            }
        );
    }

    #[test]
    fn parses_transform_axis_families_and_translate_fractions() {
        for (candidate, family) in [
            ("translate-z-4", "translate-z"),
            ("rotate-x-45", "rotate-x"),
            ("rotate-y-45", "rotate-y"),
            ("rotate-z-45", "rotate-z"),
            ("scale-z-105", "scale-z"),
            ("skew-x-6", "skew-x"),
            ("skew-y-6", "skew-y"),
        ] {
            let parsed = parse(candidate).expect("transform candidate is valid");
            assert_eq!(parsed.utility().family(), family);
        }
        let fraction = parse("translate-x-1/2").expect("translate fraction is valid");
        assert_eq!(fraction.utility().value().and_then(ValueAst::fraction), Some(("1", "2")));
        assert!(parse("translate-z-1/2")
            .expect("translate-z fraction parses")
            .utility()
            .value()
            .is_some());
    }

    #[test]
    fn parses_vnext_structural_forms() {
        let trailing_important = parse("hover:bg-red-500/50!").expect("candidate is valid");
        assert!(trailing_important.is_important());
        assert_eq!(trailing_important.utility().modifier().map(ValueAst::content), Some("50"));

        let fraction = parse("w-1/2").expect("fraction is valid");
        assert_eq!(fraction.utility().value().and_then(ValueAst::fraction), Some(("1", "2")));

        let typed = parse("bg-[color:light-dark(#000,#fff)]").expect("typed value is valid");
        assert_eq!(typed.utility().value().and_then(ValueAst::type_hint), Some("color"));

        let property = parse("[content-visibility:auto]").expect("property is valid");
        let property = property.utility().arbitrary_property().expect("property is present");
        assert_eq!(property.property, "content-visibility");
        assert_eq!(property.value.content(), "auto");

        for raw in [
            "backdrop-blur",
            "backdrop-grayscale",
            "backdrop-invert",
            "backdrop-sepia",
            "drop-shadow",
            "text-shadow",
        ] {
            let compound = parse(raw).expect("bare compound utility is valid");
            assert_eq!(compound.utility().family(), raw);
            assert!(compound.utility().value().is_none());
        }

        let at_rule = parse("[@supports(display:grid)]:grid").expect("at-rule is valid");
        assert!(at_rule.variants()[0].is_arbitrary_at_rule());
        assert_eq!(parse("!hover:p-4").expect("candidate is valid").normalized(), "hover:p-4!");
    }

    #[test]
    fn arbitrary_decoder_preserves_urls_and_escaped_underscores() {
        assert_eq!(
            decode_arbitrary("calc(100%_-_2rem)").expect("decode succeeds"),
            "calc(100% - 2rem)"
        );
        assert_eq!(
            decode_arbitrary("url('/what_a_rush.png')").expect("decode succeeds"),
            "url('/what_a_rush.png')"
        );
        assert_eq!(decode_arbitrary("'hello\\_world'").expect("decode succeeds"), "'hello_world'");
        assert!(decode_arbitrary("'unterminated").is_err());
    }

    #[test]
    fn caps_only_top_level_variants() {
        let limit = "md:".repeat(super::MAX_VARIANTS);
        assert!(parse(&format!("{limit}content-['::::']")).is_ok());
        let error = parse(&format!("!{}p-4", "md:".repeat(100_000))).unwrap_err();
        assert_eq!(error.kind(), ParseErrorKind::TooManyVariants);
        assert_eq!(error.offset(), 1 + limit.len());
    }

    #[test]
    fn reports_offsets_in_the_original_candidate() {
        for (candidate, expected) in [
            ("md::p-4", 3),
            ("!md::p-4", 4),
            ("é:hover:[]:p-4", 10),
            ("hover:w-[]", 9),
            ("!hover:-w-[]", 11),
            ("!md:bg-red/[]", 12),
            ("md:bg-red/", 10),
            ("md:w-[", 5),
        ] {
            assert_eq!(parse(candidate).unwrap_err().offset(), expected, "{candidate}");
        }
    }

    #[test]
    fn important_markers_are_not_duplicated_or_nested_in_the_utility() {
        for candidate in ["!p-4", "p-4!", "content-['!']", "w-[calc(100%_-_1rem!)]"] {
            assert!(parse(candidate).is_ok(), "{candidate}");
        }

        for (candidate, offset) in [("hover:!!p-4", 6), ("!p-4!", 4)] {
            let error = parse(candidate).unwrap_err();
            assert_eq!(error.kind(), ParseErrorKind::UnexpectedTrailingCharacters, "{candidate}");
            assert_eq!(error.offset(), offset, "{candidate}");
        }
    }

    #[test]
    fn parse_diagnostics_report_absolute_bounded_bytes() {
        let error = parse("hover:w-[]").unwrap_err();
        assert_eq!(error.offset(), 9);

        for (span, expected) in [
            (Span::new(0, 10).expect("valid span"), 9),
            (Span::new(10, 20).expect("valid span"), 19),
            (Span::new(10, 15).expect("valid span"), 15),
            (Span::empty(10), 19),
        ] {
            let diagnostic = error.to_diagnostic(SourceId::new("src/app.html"), span);
            assert_eq!(diagnostic.span(), Some(Span::empty(expected)));
            assert!(diagnostic.message().ends_with(&format!("at byte {expected}")));
        }
    }

    #[test]
    fn parse_value_at_requires_a_utf8_boundary() {
        let error = parse_value_at("é", 1).unwrap_err();
        assert_eq!(error.kind(), ParseErrorKind::InvalidUtf8);
        assert_eq!(error.offset(), 1);
        assert_eq!(parse_value_at("é4", 2).unwrap().raw(), "4");
        assert_eq!(
            parse_value_at("é", usize::MAX).unwrap_err().kind(),
            ParseErrorKind::MissingValue
        );
    }

    #[test]
    fn fractions_retain_the_exact_source_without_the_prefix_or_important_marker() {
        for (candidate, expected) in [("w-1/2", "1/2"), ("md:-translate-x-03/10!", "03/10")] {
            let parsed = parse(candidate).unwrap();
            let value = parsed.utility().value().unwrap();
            assert_eq!(value.raw(), expected);
            assert_eq!(value.content(), expected);
            assert_eq!(value.fraction(), expected.split_once('/'));
        }
    }

    #[test]
    fn reports_missing_utility_and_adjacent_important_markers() {
        let missing = parse("md:").unwrap_err();
        assert_eq!(missing.kind(), ParseErrorKind::EmptyUtility);
        assert_eq!(missing.offset(), 3);

        for (candidate, offset) in [("!!p-4", 1), ("p-4!!", 4)] {
            let duplicate = parse(candidate).unwrap_err();
            assert_eq!(duplicate.kind(), ParseErrorKind::UnexpectedTrailingCharacters);
            assert_eq!(duplicate.offset(), offset);
        }
    }

    #[test]
    fn compound_families_precede_shorter_prefixes() {
        assert!(super::COMPOUND_UTILITY_FAMILIES.windows(2).all(|pair| pair[0] < pair[1]));
        for family in super::COMPOUND_UTILITY_FAMILIES {
            assert_eq!(parse(family).unwrap().utility().family(), *family);
        }
        let candidate = parse("text-underline-offset-4").unwrap();
        assert_eq!(candidate.utility().family(), "text-underline-offset");
        assert_eq!(candidate.utility().value().unwrap().raw(), "4");
    }

    #[test]
    fn escaped_colons_do_not_create_variants() {
        let candidate = parse(r"hover\:bg-red-500").expect("candidate is syntactically valid");

        assert!(candidate.variants().is_empty());
        assert_eq!(candidate.utility().family(), r"hover\:bg");
    }

    #[test]
    fn malformed_arbitrary_values_return_diagnostics_without_panicking() {
        let error = parse("w-[calc(100%-2rem)").expect_err("bracket is unclosed");

        assert_eq!(error.kind(), ParseErrorKind::UnterminatedArbitraryValue);
        let diagnostic = error.to_diagnostic(
            SourceId::new("src/app.html"),
            Span::new(4, 23).expect("valid candidate span"),
        );
        assert_eq!(diagnostic.code().as_str(), "syntax.unterminated-arbitrary-value");
        assert_eq!(diagnostic.source().map(SourceId::as_str), Some("src/app.html"));
        let absolute = 4 + u32::try_from(error.offset()).unwrap();
        assert_eq!(diagnostic.span(), Some(Span::empty(absolute)));
        assert!(diagnostic.message().ends_with(&format!("at byte {absolute}")));
    }

    #[test]
    fn arbitrary_bytes_are_rejected_as_typed_errors() {
        let error = parse_bytes(b"p-4\xff").expect_err("invalid UTF-8 must be rejected");

        assert_eq!(error.kind(), ParseErrorKind::InvalidUtf8);
        assert_eq!(error.offset(), 3);
    }

    #[test]
    fn selector_subject_end_skips_css_escape_terminators() {
        assert_eq!(selector_subject_end(".p-4"), 4);
        assert_eq!(selector_subject_end(r".\32 xl\:p-4 > *"), 12);
        assert_eq!(selector_subject_end(".x:not(.a .b) > *"), 13);
        assert_eq!(selector_subject_end(r#".x[data-value="["] > *"#), 18);
    }

    #[test]
    fn parsing_is_deterministic() {
        let first = parse("md:hover:p-4").expect("candidate is valid");
        let second = parse("md:hover:p-4").expect("candidate is valid");

        assert_eq!(first, second);
    }

    #[test]
    fn versioned_fixture_matrix_covers_at_least_250_candidates() {
        let mut fixtures = Vec::new();
        for index in 0..100 {
            fixtures.push(format!("p-{index}"));
            fixtures.push(format!("hover:p-{index}"));
        }
        for index in 0..25 {
            fixtures.push(format!("w-[calc(100%_-_{index}rem)]"));
            fixtures.push(format!("bg-red-500/{index}"));
        }
        for index in 0..10 {
            fixtures.push(format!("[@supports(display:grid)]:p-{index}"));
        }
        assert!(fixtures.len() >= 250);
        for fixture in fixtures {
            parse(&fixture).unwrap_or_else(|error| panic!("fixture `{fixture}` failed: {error}"));
        }
    }

    proptest! {
        #[test]
        fn arbitrary_utf8_candidate_errors_point_to_valid_offsets(candidate in any::<String>()) {
            if let Err(error) = parse(&candidate) {
                prop_assert!(candidate.is_char_boundary(error.offset()));
            }
        }

        #[test]
        fn arbitrary_bytes_never_panic(candidate in prop::collection::vec(any::<u8>(), 0..256)) {
            let _ = parse_bytes(&candidate);
        }
    }
}
