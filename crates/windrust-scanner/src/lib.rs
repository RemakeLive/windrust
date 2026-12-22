//! A language-agnostic text scanner for possible utility class candidates.
//!
//! The scanner deliberately over-collects. It does not know themes, utilities, or host-language
//! syntax; those concerns belong to parsing and semantic resolution.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod html_attribute;

pub use html_attribute::{decode_html_attribute, DecodedHtmlAttribute};

use windrust_span::{validate_source_len, SourceSizeError, Span};

/// Source-discovery strategy used to produce candidate tokens.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum ExtractionMode {
    /// Language-agnostic text scanning.
    #[default]
    Text,
    /// Static template and literal extraction.
    Static,
    /// Host-language AST extraction.
    Ast,
    /// Deterministic union of static and text extraction.
    Hybrid,
}

impl ExtractionMode {
    /// Returns the stable wire-format name for this extraction mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Static => "static",
            Self::Ast => "ast",
            Self::Hybrid => "hybrid",
        }
    }

    /// Parses a stable extraction-mode name supplied by a host adapter.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "text" => Some(Self::Text),
            "static" => Some(Self::Static),
            "ast" => Some(Self::Ast),
            "hybrid" => Some(Self::Hybrid),
            _ => None,
        }
    }
}

/// A borrowed candidate token and its byte span in the scanned source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CandidateToken<'source> {
    raw: &'source str,
    span: Span,
}

impl<'source> CandidateToken<'source> {
    /// Creates a token from a source slice and an already validated span.
    #[must_use]
    const fn new(raw: &'source str, span: Span) -> Self {
        Self { raw, span }
    }

    /// Returns the candidate text exactly as it appeared in the source.
    #[must_use]
    pub const fn raw(self) -> &'source str {
        self.raw
    }

    /// Returns the candidate's byte span in the scanned source.
    #[must_use]
    pub const fn span(self) -> Span {
        self.span
    }
}

/// Scans source text for possible utility candidates.
///
/// Candidate discovery is linear in the number of source bytes. Bracketed arbitrary values may
/// contain whitespace and nested brackets; an unterminated bracket consumes the remainder of the
/// source and is left for the parser to diagnose. For a checked failure on an oversized source,
/// use [`scan_checked`]. This convenience function is lossy and returns no candidates for
/// oversized input. Use [`scan_checked`] at host and compiler boundaries.
#[must_use]
#[deprecated(note = "use scan_checked to detect oversized input")]
pub fn scan(source: &str) -> Vec<CandidateToken<'_>> {
    scan_checked(source).unwrap_or_default()
}

/// Scans source text and rejects input whose source locations cannot fit in [`Span`].
pub fn scan_checked(source: &str) -> Result<Vec<CandidateToken<'_>>, SourceSizeError> {
    validate_source_len(source.len())?;
    let mut tokens = Vec::new();
    let mut cursor = 0;

    while cursor < source.len() {
        let character = source[cursor..]
            .chars()
            .next()
            .expect("cursor always points at a valid UTF-8 boundary");
        if is_candidate_start(character) || source[cursor..].starts_with("*:") {
            let end = scan_candidate_end(source, cursor);
            let raw = &source[cursor..end];
            if raw.chars().any(char::is_alphanumeric)
                && !is_compact_boolean_property(source, cursor, end, raw)
            {
                let span = Span::new(
                    u32::try_from(cursor).expect("validated source length fits in a span"),
                    u32::try_from(end).expect("validated source length fits in a span"),
                )
                .expect("scanner end is never before scanner start");
                tokens.push(CandidateToken::new(raw, span));
            }
            cursor = end;
        } else {
            cursor += character.len_utf8();
        }
    }

    Ok(tokens)
}

fn is_compact_boolean_property(source: &str, start: usize, end: usize, raw: &str) -> bool {
    let Some(key) = raw.strip_suffix(":!0").or_else(|| raw.strip_suffix(":!1")) else {
        return false;
    };
    let mut characters = key.chars();
    if !characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return false;
    }
    matches!(
        source[..start].chars().rev().find(|character| !character.is_whitespace()),
        Some('{' | ',')
    ) && matches!(
        source[end..].chars().find(|character| !character.is_whitespace()),
        Some('}' | ',')
    )
}

fn scan_candidate_end(source: &str, start: usize) -> usize {
    let mut cursor = start;
    let mut bracket_depth = 0_u32;
    let mut parentheses = 0_u32;
    let mut escaped = false;
    let mut quote = None;

    while cursor < source.len() {
        let character = source[cursor..]
            .chars()
            .next()
            .expect("cursor always points at a valid UTF-8 boundary");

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
                '[' if parentheses == 0 => bracket_depth = bracket_depth.saturating_add(1),
                '(' => parentheses = parentheses.saturating_add(1),
                ')' => parentheses = parentheses.saturating_sub(1),
                ']' if parentheses == 0 => bracket_depth = bracket_depth.saturating_sub(1),
                '\'' if embedded_apostrophe(source, cursor) => {}
                '\'' | '"' => quote = Some(character),
                _ => {}
            }
            cursor += character.len_utf8();
            continue;
        }

        match character {
            '[' => {
                bracket_depth = 1;
                cursor += character.len_utf8();
            }
            character if is_candidate_continue(character) => cursor += character.len_utf8(),
            _ => break,
        }
    }

    cursor
}

// Treat an apostrophe inside a word as content for candidate boundaries; the
// CSS/value validator still decides whether the complete candidate is valid.
fn embedded_apostrophe(input: &str, index: usize) -> bool {
    input[..index].chars().next_back().is_some_and(char::is_alphanumeric)
        && input[index + 1..].chars().next().is_some_and(char::is_alphanumeric)
}

fn is_candidate_start(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '!' | '-' | '_' | '[' | '@')
}

fn is_candidate_continue(character: char) -> bool {
    character.is_alphanumeric()
        || matches!(
            character,
            '!' | '_' | '-' | ':' | '/' | '.' | '%' | '#' | '=' | '~' | '+' | '*' | '(' | ')' | '@'
        )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{scan_checked, ExtractionMode};

    #[test]
    fn preserves_unsupported_star_variants_and_following_candidates() {
        let raw: Vec<_> = scan_checked("*:p-4 hover:p-2 *")
            .unwrap()
            .into_iter()
            .map(|token| token.raw())
            .collect();
        assert_eq!(raw, ["*:p-4", "hover:p-2"]);
    }

    #[test]
    fn embedded_apostrophes_do_not_swallow_the_rest_of_the_source() {
        for input in ["content-[don't]", "bg-[url(john's.jpg)]", "content-['inside ] brackets']"] {
            let source = format!("{input} p-4");
            let raw: Vec<_> =
                scan_checked(&source).unwrap().into_iter().map(|token| token.raw()).collect();
            assert_eq!(raw, [input, "p-4"]);
        }
    }

    #[test]
    fn extraction_modes_have_stable_wire_names() {
        assert_eq!(ExtractionMode::Text.as_str(), "text");
        assert_eq!(ExtractionMode::parse("hybrid"), Some(ExtractionMode::Hybrid));
        assert_eq!(ExtractionMode::parse("unknown"), None);
    }

    fn contains(source: &str, expected: &str) -> bool {
        scan_checked(source).expect("source fits").iter().any(|token| token.raw() == expected)
    }

    #[test]
    fn finds_candidates_in_html_jsx_and_template_like_source() {
        let source = r#"
            <div class="flex gap-4 p-4">{items.map(item => <span className={`text-${item}`} />)}</div>
            <Button className="md:grid hover:bg-red-500/50" />
        "#;

        assert!(contains(source, "flex"));
        assert!(contains(source, "gap-4"));
        assert!(contains(source, "p-4"));
        assert!(contains(source, "md:grid"));
        assert!(contains(source, "hover:bg-red-500/50"));
    }

    #[test]
    fn finds_compact_container_variants_at_candidate_start() {
        assert!(contains(r#"class="@md/main:flex cq-md/main:flex"#, "@md/main:flex"));
        assert!(contains(r#"class="@md/main:flex cq-md/main:flex"#, "cq-md/main:flex"));
    }

    #[test]
    fn preserves_unicode_and_arbitrary_value_whitespace() {
        let source = "class=\"text-élan w-[calc(100% - 2rem)]\"";
        let tokens = scan_checked(source).expect("source fits");

        assert!(contains(source, "text-élan"));
        assert!(contains(source, "w-[calc(100% - 2rem)]"));
        assert_eq!(
            tokens.iter().find(|token| token.raw() == "text-élan").map(|token| token.span().len()),
            Some(10)
        );
    }

    #[test]
    fn escaped_delimiters_stay_inside_one_candidate() {
        assert!(contains(r#"class="hover\:bg-red-500""#, r"hover\:bg-red-500"));
    }

    #[test]
    fn brackets_inside_a_function_do_not_end_the_arbitrary_value() {
        for candidate in
            ["w-[foo(bar]baz)]", "[&:is([data-x])]:p-2", "grid-cols-[repeat(2,[col]_1fr)]"]
        {
            let source = format!("{candidate} p-4");
            let tokens = scan_checked(&source).expect("source fits");
            assert_eq!(
                tokens.iter().map(|token| token.raw()).collect::<Vec<_>>(),
                [candidate, "p-4"]
            );
        }
    }

    #[test]
    fn malformed_brackets_are_collected_without_panicking() {
        let tokens = scan_checked("class=\"w-[calc(100% - 2rem) p-4\"").expect("source fits");

        assert!(tokens.iter().any(|token| token.raw().starts_with("w-[")));
    }

    #[test]
    fn ignores_only_compact_boolean_object_properties() {
        let source = "{ loaded:!0,\n ok:!1, _ready2:!0 } flex";
        let tokens = scan_checked(source).unwrap();
        assert_eq!(tokens.iter().map(|token| token.raw()).collect::<Vec<_>>(), ["flex"]);
        for source in [
            "loaded:!0",
            r#"class="loaded:!0""#,
            "{loaded:!0 other}",
            "{2xl:!0}",
            "{foo-bar:!0}",
            "{foo:bar:!0}",
            "{loaded:!2}",
        ] {
            assert!(
                scan_checked(source).unwrap().iter().any(|token| token.raw().contains(":!")),
                "{source}"
            );
        }
    }

    #[test]
    fn reaches_arbitrary_properties_selectors_and_at_rules() {
        let source =
            "[mask-type:luminance] [&>*]:p-4 [@supports(display:grid)]:grid hover:bg-red-500/50!";
        for candidate in [
            "[mask-type:luminance]",
            "[&>*]:p-4",
            "[@supports(display:grid)]:grid",
            "hover:bg-red-500/50!",
        ] {
            assert!(contains(source, candidate), "scanner missed `{candidate}`");
        }
    }

    #[test]
    fn long_input_is_scanned_linearly() {
        let source = format!("class=\"{}\"", "p-4 ".repeat(10_000));
        let tokens = scan_checked(&source).expect("source fits");

        assert_eq!(tokens.iter().filter(|token| token.raw() == "p-4").count(), 10_000);
    }

    proptest! {
        #[test]
        fn arbitrary_utf8_tokens_match_ordered_source_spans(source in any::<String>()) {
            let mut previous_end = 0;
            for token in scan_checked(&source).unwrap() {
                let span = token.span();
                prop_assert!(span.start() >= previous_end);
                prop_assert_eq!(
                    source.get(span.start() as usize..span.end() as usize),
                    Some(token.raw()),
                );
                prop_assert!(!token.raw().is_empty());
                previous_end = span.end();
            }
        }
    }
}
