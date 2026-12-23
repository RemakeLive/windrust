//! Conservative static candidate extraction for template and class-helper source.
//!
//! This crate narrows the language-agnostic scanner to contexts where a candidate is statically
//! visible: static `class`/`className` attributes and framework template literals. The default
//! `script-extraction` feature uses a JavaScript parser to extract known class helper calls and
//! resolve Vue script-setup literals without evaluating user code. Disable default features for
//! template and text extraction without a JavaScript parser.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{collections::BTreeSet, error::Error, fmt, ops::Range, sync::OnceLock};

use regex::Regex;
use windrust_scanner::{decode_html_attribute, scan_checked, ExtractionMode};
use windrust_span::{validate_source_len, SourceSizeError, Span};

/// Framework syntax that can be statically extracted without evaluating application code.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Framework {
    /// Plain HTML-like markup.
    #[default]
    Html,
    /// Vue single-file component templates.
    Vue,
    /// Svelte component markup.
    Svelte,
    /// Astro component markup.
    Astro,
}

/// A statically visible candidate and its byte span in the original source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExtractedCandidate<'source> {
    raw: &'source str,
    span: Span,
    mode: ExtractionMode,
    html_attribute: bool,
}

/// An extraction mode that cannot be fulfilled by this language-agnostic crate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExtractionError {
    /// AST extraction must be performed by a host-language adapter such as the SWC extractor.
    AstRequiresHostExtractor,
    /// The source is larger than the 32-bit source-location model can represent.
    SourceTooLarge,
    /// Script extraction failed and the reported offset is relative to the complete source.
    #[cfg(feature = "script-extraction")]
    Script {
        /// The SWC error.
        error: windrust_swc::ExtractionError,
        /// Absolute byte offset in the complete source, when SWC supplied one.
        offset: Option<u32>,
    },
}

impl fmt::Display for ExtractionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AstRequiresHostExtractor => formatter.write_str(
                "AST extraction requires a host-language extractor; use windrust-swc or supply candidates directly",
            ),
            Self::SourceTooLarge => formatter.write_str(
                "source is too large for the compiler's 32-bit source-location model",
            ),
            #[cfg(feature = "script-extraction")]
            Self::Script { error, offset } => {
                if let Some(offset) = offset {
                    write!(formatter, "{} at byte {offset}", error.message())
                } else {
                    formatter.write_str(error.message())
                }
            }
        }
    }
}

impl Error for ExtractionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            #[cfg(feature = "script-extraction")]
            Self::Script { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl ExtractionError {
    /// Returns the absolute source byte offset for a localized error.
    #[must_use]
    pub const fn offset(&self) -> Option<u32> {
        match self {
            #[cfg(feature = "script-extraction")]
            Self::Script { offset, .. } => *offset,
            _ => None,
        }
    }
}

impl<'source> ExtractedCandidate<'source> {
    /// Creates an extracted candidate from source text and a validated span.
    #[must_use]
    const fn new(raw: &'source str, span: Span) -> Self {
        Self { raw, span, mode: ExtractionMode::Static, html_attribute: false }
    }

    /// Creates an extracted candidate with an explicit discovery mode.
    #[must_use]
    const fn with_mode(raw: &'source str, span: Span, mode: ExtractionMode) -> Self {
        Self { raw, span, mode, html_attribute: false }
    }

    const fn as_mode(mut self, mode: ExtractionMode) -> Self {
        self.mode = mode;
        self
    }

    /// Whether this candidate comes from a static HTML attribute and contains
    /// character references that must be decoded before resolving the class.
    #[must_use]
    pub const fn needs_html_attribute_decoding(self) -> bool {
        self.html_attribute
    }

    /// Returns the candidate text exactly as it appeared in the source.
    #[must_use]
    pub const fn raw(self) -> &'source str {
        self.raw
    }

    /// Returns the candidate's byte span in the source.
    #[must_use]
    pub const fn span(self) -> Span {
        self.span
    }

    /// Returns the extraction mode that produced this candidate.
    #[must_use]
    pub const fn mode(self) -> ExtractionMode {
        self.mode
    }
}

/// Extracts candidates using an explicit source-discovery mode.
pub fn extract_with_mode(
    source: &str,
    mode: ExtractionMode,
    framework: Framework,
) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    validate_source_len(source.len())
        .map_err(|_: SourceSizeError| ExtractionError::SourceTooLarge)?;
    match mode {
        ExtractionMode::Text => Ok(scan_checked(source)
            .map_err(|_: SourceSizeError| ExtractionError::SourceTooLarge)?
            .into_iter()
            .map(|token| ExtractedCandidate::with_mode(token.raw(), token.span(), mode))
            .collect()),
        ExtractionMode::Static => Ok(extract_for_framework(source, framework)?
            .into_iter()
            .map(|candidate| candidate.as_mode(mode))
            .collect()),
        ExtractionMode::Ast => Err(ExtractionError::AstRequiresHostExtractor),
        ExtractionMode::Hybrid => {
            let mut decoded = Vec::new();
            let mut candidates = extract_source(source, framework, false, Some(&mut decoded))?
                .into_iter()
                .map(|candidate| candidate.as_mode(mode))
                .collect::<Vec<_>>();
            let mut seen =
                candidates.iter().map(|candidate| candidate.span()).collect::<BTreeSet<_>>();
            normalize_ranges(&mut decoded);
            // Static decoding owns the source bytes of a complete encoded class.
            // Do not add raw entity fragments from the text pass as extra classes.
            for candidate in extract_with_mode(source, ExtractionMode::Text, framework)? {
                let index =
                    decoded.partition_point(|span| span.end <= candidate.span.start() as usize);
                if decoded.get(index).is_none_or(|span| span.start >= candidate.span.end() as usize)
                    && seen.insert(candidate.span())
                {
                    candidates.push(ExtractedCandidate::with_mode(
                        candidate.raw(),
                        candidate.span(),
                        mode,
                    ));
                }
            }
            candidates.sort_by_key(|candidate| (candidate.span().start(), candidate.span().end()));
            Ok(candidates)
        }
    }
}

/// Extracts candidates from static class attributes and, with `script-extraction`, known class
/// helper calls.
///
/// The result preserves scanner order and duplicate occurrences. Dynamic template strings and
/// unrelated string literals are intentionally ignored.
///
/// # Errors
///
/// Returns [`ExtractionError::SourceTooLarge`] when the source exceeds the representable size
/// limit, or a script error when an identified script cannot be parsed.
pub fn extract(source: &str) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    extract_source(source, Framework::Html, true, None)
}

/// Extracts candidates using the static class forms of a supported framework template.
///
/// This supplements [`extract`] with Vue `:class`/`v-bind:class` literals, Svelte `class:`
/// directives, and Astro `class:list` expressions. It deliberately does not evaluate bindings;
/// only source literals and directive names are returned. The `script-extraction` feature also
/// resolves class literals referenced from Vue's `<script setup>`.
///
/// # Errors
///
/// Returns [`ExtractionError::SourceTooLarge`] when the source exceeds the representable size
/// limit, or a script error when an identified script cannot be parsed.
pub fn extract_for_framework(
    source: &str,
    framework: Framework,
) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    extract_source(source, framework, false, None)
}

fn extract_source<'source>(
    source: &'source str,
    framework: Framework,
    standalone_script: bool,
    mut decoded_regions: Option<&mut Vec<Range<usize>>>,
) -> Result<Vec<ExtractedCandidate<'source>>, ExtractionError> {
    validate_source_len(source.len())
        .map_err(|_: SourceSizeError| ExtractionError::SourceTooLarge)?;
    let template = template_regions(source, framework, standalone_script);
    let mut ranges = template.classes;
    for binding in &template.vue_bindings {
        ranges.extend(string_ranges(source.as_bytes(), binding.start, binding.end));
        #[cfg(feature = "script-extraction")]
        if let Some(expression) = source.get(binding.clone()).filter(|value| value.contains('{')) {
            ranges.extend(
                windrust_swc::vue_class_identifier_ranges(expression)
                    .into_iter()
                    .map(|range| binding.start + range.start..binding.start + range.end),
            );
        }
    }

    let mut candidates = Vec::new();
    let mut seen = BTreeSet::new();
    #[cfg(feature = "script-extraction")]
    {
        let bindings = template
            .vue_bindings
            .iter()
            .filter_map(|range| source.get(range.clone()).map(|binding| (range.start, binding)))
            .collect::<Vec<_>>();
        for script in &template.scripts {
            let Some(body) = source.get(script.body.clone()) else { continue };
            if script.setup {
                let setup = match script.tsx {
                    Some(tsx) => windrust_swc::extract_vue_setup_with_kind(
                        body,
                        bindings.iter().map(|(_, binding)| *binding),
                        if tsx {
                            windrust_swc::SourceKind::Tsx
                        } else {
                            windrust_swc::SourceKind::TypeScript
                        },
                    ),
                    None => windrust_swc::extract_vue_setup(
                        body,
                        bindings.iter().map(|(_, binding)| *binding),
                    ),
                }
                .map_err(|failure| {
                    let base = match failure.source {
                        windrust_swc::VueClassSource::Script => script.body.start,
                        windrust_swc::VueClassSource::Binding(index) => bindings[index].0,
                    };
                    script_error(failure.error, base)
                })?;
                collect_helpers(
                    source,
                    setup.helpers,
                    script.body.start,
                    &mut candidates,
                    &mut seen,
                );
                ranges.extend(
                    setup.ranges.into_iter().map(|range| {
                        script.body.start + range.start..script.body.start + range.end
                    }),
                );
            } else {
                let helpers = windrust_swc::extract_helper_candidates(body)
                    .map_err(|error| script_error(error, script.body.start))?;
                collect_helpers(source, helpers, script.body.start, &mut candidates, &mut seen);
            }
        }
        if template.scripts.is_empty() && standalone_script {
            match windrust_swc::extract_helper_candidates(source) {
                Ok(helpers) => collect_helpers(source, helpers, 0, &mut candidates, &mut seen),
                // A standalone fragment can be prose or markup rather than a program.
                // Keep resource/span failures for inputs not already recognized as markup;
                // identified script elements still report parse errors above.
                Err(error)
                    if !template.is_markup
                        && error.kind() != &windrust_swc::ExtractionErrorKind::Parse =>
                {
                    return Err(script_error(error, 0));
                }
                Err(_) => {}
            }
        }
    }

    normalize_ranges(&mut ranges);
    for (range, has_literal_dollar, html_attribute) in ranges
        .into_iter()
        .map(|range| (range, false, false))
        .chain(template.html_classes.into_iter().map(|range| (range, false, true)))
        .chain(template.literal_dollar_classes.into_iter().map(|range| (range, true, true)))
    {
        let Some(region) = source.get(range.clone()) else { continue };
        let decoded = html_attribute.then(|| decode_html_attribute(region));
        let scan = decoded.as_ref().map_or(region, |decoded| decoded.text());
        let normalized = scan != region;
        if normalized {
            if let Some(regions) = decoded_regions.as_mut() {
                regions.push(range.clone());
            }
        }
        let mut skipped = (has_literal_dollar || (html_attribute && scan.contains("${")))
            .then(|| interpolation_like_words(scan).peekable());
        for token in scan_checked(scan).map_err(|_| ExtractionError::SourceTooLarge)? {
            let start = token.span().start() as usize;
            let end = token.span().end() as usize;
            // A browser class word must be bounded by ASCII whitespace. The
            // broader scanner can otherwise emit fragments around decoded
            // punctuation or Unicode spaces which are not HTML delimiters.
            if normalized
                && ((start > 0 && !is_html_space(scan.as_bytes()[start - 1]))
                    || scan.as_bytes().get(end).is_some_and(|&byte| !is_html_space(byte))
                    || token.raw().bytes().any(is_html_space))
            {
                continue;
            }
            if let Some(skipped) = &mut skipped {
                while skipped.peek().is_some_and(|word| word.end <= start) {
                    skipped.next();
                }
                let mut fragment = false;
                while let Some(word) = skipped.peek().filter(|word| word.start < end) {
                    // A standalone bracketed class may contain literal dollar
                    // text, but it must cover the whole skipped class word.
                    if start > word.start || end < word.end {
                        fragment = true;
                        break;
                    }
                    skipped.next();
                }
                if fragment {
                    continue;
                }
            }
            if let Some(decoded) = decoded.as_ref().filter(|_| normalized) {
                let offsets = start..end;
                let Some(original) = decoded.source_range(offsets) else { continue };
                let Some(raw) = region.get(original.clone()) else { continue };
                let Some(local_span) = Span::new(original.start as u32, original.end as u32) else {
                    continue;
                };
                let Some(span) = translate_span(local_span, range.start) else { continue };
                // A bare legacy reference can depend on its following byte. Only
                // accept a mapped token if its independent source slice decodes
                // to the exact class seen in the complete attribute.
                if decode_html_attribute(raw).text() != token.raw() {
                    continue;
                }
                if seen.insert(span) {
                    let mut candidate = ExtractedCandidate::new(raw, span);
                    candidate.html_attribute = raw != token.raw();
                    candidates.push(candidate);
                }
            } else if let Some(span) = translate_span(token.span(), range.start) {
                if let Some(raw) = region.get(start..end).filter(|_| seen.insert(span)) {
                    candidates.push(ExtractedCandidate::new(raw, span));
                }
            }
        }
    }
    candidates.sort_by_key(|candidate| (candidate.span().start(), candidate.span().end()));
    Ok(candidates)
}

fn translate_span(span: Span, base: usize) -> Option<Span> {
    let base = u32::try_from(base).ok()?;
    Span::new(base.checked_add(span.start())?, base.checked_add(span.end())?)
}

#[cfg(feature = "script-extraction")]
fn script_error(error: windrust_swc::ExtractionError, base: usize) -> ExtractionError {
    let offset = error.offset().and_then(|offset| u32::try_from(base).ok()?.checked_add(offset));
    ExtractionError::Script { error, offset }
}

#[cfg(feature = "script-extraction")]
fn collect_helpers<'a>(
    source: &'a str,
    helpers: Vec<windrust_swc::ExtractedCandidate<'_>>,
    base: usize,
    candidates: &mut Vec<ExtractedCandidate<'a>>,
    seen: &mut BTreeSet<Span>,
) {
    for candidate in helpers {
        let Some(span) = translate_span(candidate.span(), base) else { continue };
        if seen.insert(span) {
            let start = usize::try_from(span.start()).unwrap_or(usize::MAX);
            let end = usize::try_from(span.end()).unwrap_or(usize::MAX);
            if let Some(raw) = source.get(start..end) {
                candidates.push(ExtractedCandidate::new(raw, span));
            }
        }
    }
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn interpolation_like_words(source: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let bytes = source.as_bytes();
    let mut cursor = 0;
    let mut markers = source.match_indices("${").map(|(offset, _)| offset);
    // After a delimiter scan reaches EOF, later attempts of that kind
    // cannot succeed. Cache that fact so recovery does not re-scan the tail.
    let mut missing_quote_closer = [false; 3];
    let mut missing_comment_closer = false;
    // HTML splits class tokens on ASCII whitespace only.
    let is_whitespace = |byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c);
    std::iter::from_fn(move || {
        let marker = markers.find(|&marker| marker >= cursor)?;
        let start = bytes[cursor..marker]
            .iter()
            .rposition(|&byte| is_whitespace(byte))
            .map_or(cursor, |space| cursor + space + 1);
        // Recover at the next unquoted marker rather than consuming an
        // unrelated class after an unmatched opener. A quoted marker is
        // data inside the current word, not a recovery boundary.
        let marker_end = braced_end(
            bytes,
            marker + 1,
            Some((&mut missing_quote_closer, &mut missing_comment_closer)),
        )
        .map_or(marker + 2, |end| end + 1);
        let end = skip_while(bytes, marker_end, |byte| !is_whitespace(byte));
        cursor = end;
        Some(start..end)
    })
}

fn normalize_ranges(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        if let Some(previous) = merged.last_mut() {
            if range.start <= previous.end {
                previous.end = previous.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    *ranges = merged;
}

#[derive(Default)]
struct TemplateRegions {
    classes: Vec<Range<usize>>,
    html_classes: Vec<Range<usize>>,
    literal_dollar_classes: Vec<Range<usize>>,
    vue_bindings: Vec<Range<usize>>,
    #[cfg(feature = "script-extraction")]
    scripts: Vec<ScriptRegion>,
    #[cfg(feature = "script-extraction")]
    is_markup: bool,
}

#[cfg(feature = "script-extraction")]
struct ScriptRegion {
    body: Range<usize>,
    setup: bool,
    tsx: Option<bool>,
}

fn template_regions(
    source: &str,
    framework: Framework,
    standalone_script: bool,
) -> TemplateRegions {
    let bytes = source.as_bytes();
    let mut regions = TemplateRegions::default();
    let mut elements = Vec::<&[u8]>::new();
    let mut cursor = if framework == Framework::Astro { astro_template_start(source) } else { 0 };
    while cursor < bytes.len() {
        if bytes[cursor..].starts_with(b"<!--") {
            #[cfg(feature = "script-extraction")]
            {
                regions.is_markup = true;
            }
            cursor = source[cursor + 4..].find("-->").map_or(bytes.len(), |end| cursor + 7 + end);
            continue;
        }
        if standalone_script && elements.is_empty() {
            if let Some(end) = js_comment_end(bytes, cursor) {
                cursor = end;
                continue;
            }
            // Apostrophes between text characters belong to prose. Quotes in a standalone
            // script hide tag lookalikes. Inside markup, attributes handle their own quotes.
            if matches!(bytes[cursor], b'\'' | b'"' | b'`')
                && !(bytes[cursor] == b'\''
                    && cursor > 0
                    && bytes[cursor - 1].is_ascii_alphanumeric())
            {
                cursor =
                    quoted_end(bytes, cursor + 1, bytes[cursor]).map_or(bytes.len(), |end| end + 1);
                continue;
            }
        }
        if bytes[cursor] != b'<' {
            cursor += 1;
            continue;
        }

        let closing = bytes.get(cursor + 1) == Some(&b'/');
        let start = cursor + if closing { 2 } else { 1 };
        let Some(first) = bytes.get(start) else { break };
        if !first.is_ascii_alphabetic() && !matches!(first, b'_' | b'$') {
            cursor += 1;
            continue;
        }
        let end = skip_while(bytes, start, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'-' | b':' | b'.')
        });
        let name = &bytes[start..end];
        #[cfg(feature = "script-extraction")]
        let is_script = name.eq_ignore_ascii_case(b"script");
        let (tag_end, self_closing, script) =
            read_attributes(source, end, closing, framework, &mut regions);
        #[cfg(not(feature = "script-extraction"))]
        let _ = script;
        #[cfg(feature = "script-extraction")]
        {
            regions.is_markup = true;
        }
        cursor = tag_end;
        if closing {
            if elements.last().is_some_and(|element| element.eq_ignore_ascii_case(name)) {
                elements.pop();
            }
        } else if !self_closing {
            if let Some(close) = raw_element_close(name, framework) {
                let closing = close.find_at(source, cursor);
                #[cfg(feature = "script-extraction")]
                if is_script
                    && script.executable
                    && (framework != Framework::Vue || script.supported_lang)
                {
                    let body_end = closing.as_ref().map_or(bytes.len(), regex::Match::start);
                    regions.scripts.push(ScriptRegion {
                        body: cursor..body_end,
                        setup: framework == Framework::Vue && script.setup,
                        tsx: script.tsx,
                    });
                }
                cursor = closing.map_or(bytes.len(), |closing| closing.end());
            } else if !is_void_element(name) {
                elements.push(name);
            }
        }
    }
    regions
}

fn astro_template_start(source: &str) -> usize {
    let mut lines = source.split_inclusive('\n');
    let Some(opening) = lines.next() else { return 0 };
    if opening.trim_start_matches('\u{feff}').trim() != "---" {
        return 0;
    }
    let mut end = opening.len();
    for line in lines {
        end += line.len();
        if line.trim() == "---" {
            return end;
        }
    }
    end
}

struct ScriptAttributes {
    executable: bool,
    supported_lang: bool,
    setup: bool,
    tsx: Option<bool>,
}

fn read_attributes(
    source: &str,
    start: usize,
    closing: bool,
    framework: Framework,
    regions: &mut TemplateRegions,
) -> (usize, bool, ScriptAttributes) {
    let bytes = source.as_bytes();
    let mut cursor = start;
    let mut script =
        ScriptAttributes { executable: true, supported_lang: true, setup: false, tsx: None };
    while cursor < bytes.len() {
        cursor = skip_while(bytes, cursor, |byte| byte.is_ascii_whitespace());
        match bytes.get(cursor) {
            Some(b'>') => return (cursor + 1, false, script),
            Some(b'/') if bytes.get(cursor + 1) == Some(&b'>') => {
                return (cursor + 2, true, script)
            }
            Some(b'{') => {
                cursor = braced_expression_end(bytes, cursor).map_or(bytes.len(), |end| end + 1);
                continue;
            }
            Some(b'<') | None => return (cursor, true, script),
            _ => {}
        }

        let end = attribute_name_end(bytes, cursor);
        if end == cursor {
            cursor += 1;
            continue;
        }
        let name = &bytes[cursor..end];
        script.setup |= name.eq_ignore_ascii_case(b"setup");
        let assignment = skip_while(bytes, end, |byte| byte.is_ascii_whitespace());
        let value_start = if bytes.get(assignment) == Some(&b'=') {
            skip_while(bytes, assignment + 1, |byte| byte.is_ascii_whitespace())
        } else {
            end
        };
        let (value, next) = if value_start == end {
            (AttributeValue::Other, end)
        } else {
            attribute_value(bytes, value_start)
        };
        if name.eq_ignore_ascii_case(b"type") || name.eq_ignore_ascii_case(b"lang") {
            let value = match &value {
                AttributeValue::Quoted(range) | AttributeValue::Unquoted(range) => {
                    &source[range.clone()]
                }
                _ => &source[value_start..next.min(source.len())],
            };
            if name.eq_ignore_ascii_case(b"type") {
                script.executable = is_javascript_type(value);
            } else {
                let value = value.trim();
                let jsx = ["jsx", "tsx"].iter().any(|lang| value.eq_ignore_ascii_case(lang));
                script.tsx = Some(jsx);
                script.supported_lang = value.is_empty()
                    || jsx
                    || ["js", "ts", "javascript", "typescript"]
                        .iter()
                        .any(|lang| value.eq_ignore_ascii_case(lang));
            }
        }
        if !closing {
            record_attribute(source, cursor..end, name, value, framework, regions);
        }
        cursor = next;
    }
    (cursor, true, script)
}

fn is_javascript_type(value: &str) -> bool {
    let value = value.split(';').next().unwrap_or_default().trim();
    value.is_empty()
        || [
            "module",
            "text/javascript",
            "application/javascript",
            "text/ecmascript",
            "application/ecmascript",
            "application/x-javascript",
            "text/jscript",
            "text/livescript",
        ]
        .iter()
        .any(|expected| value.eq_ignore_ascii_case(expected))
        || value.get(..17).is_some_and(|prefix| prefix.eq_ignore_ascii_case("text/javascript1."))
            && matches!(value.as_bytes().get(17..), Some([b'0'..=b'5']))
}

enum AttributeValue {
    Quoted(Range<usize>),
    Unquoted(Range<usize>),
    Expression(Range<usize>),
    Other,
}

fn attribute_value(bytes: &[u8], cursor: usize) -> (AttributeValue, usize) {
    match bytes.get(cursor).copied() {
        Some(quote @ (b'\'' | b'"')) => {
            let end = bytes[cursor + 1..]
                .iter()
                .position(|byte| *byte == quote)
                .map_or(bytes.len(), |index| cursor + 1 + index);
            (AttributeValue::Quoted(cursor + 1..end), end.saturating_add(1))
        }
        Some(b'{') => match braced_expression_end(bytes, cursor) {
            Some(end) => (AttributeValue::Expression(cursor + 1..end), end + 1),
            None => (AttributeValue::Other, bytes.len()),
        },
        _ => {
            let end = skip_while(bytes, cursor, |byte| {
                !byte.is_ascii_whitespace() && !matches!(byte, b'<' | b'>')
            });
            let value = &bytes[cursor..end];
            if value.is_empty()
                || value.iter().any(|byte| matches!(byte, b'\'' | b'"' | b'`' | b'='))
            {
                (AttributeValue::Other, end)
            } else {
                (AttributeValue::Unquoted(cursor..end), end)
            }
        }
    }
}

fn record_attribute(
    source: &str,
    range: Range<usize>,
    name: &[u8],
    value: AttributeValue,
    framework: Framework,
    regions: &mut TemplateRegions,
) {
    if framework == Framework::Svelte && name.starts_with(b"class:") && name.len() > 6 {
        regions.classes.push(range.start + 6..range.end);
    }
    match value {
        AttributeValue::Quoted(contents) => {
            if framework == Framework::Vue
                && (name.eq_ignore_ascii_case(b":class")
                    || name.eq_ignore_ascii_case(b"v-bind:class"))
            {
                regions.vue_bindings.push(contents);
            } else if is_static_class_attribute(name) {
                let Some(value) = source.get(contents.clone()) else { return };
                if !value.contains("${") {
                    regions.html_classes.push(contents);
                } else if matches!(framework, Framework::Html | Framework::Astro) {
                    regions.literal_dollar_classes.push(contents);
                }
            }
        }
        AttributeValue::Unquoted(contents) if is_static_class_attribute(name) => {
            if source.get(contents.clone()).is_some_and(|value| !value.contains("${")) {
                regions.html_classes.push(contents);
            }
        }
        AttributeValue::Expression(contents)
            if framework == Framework::Astro && name.eq_ignore_ascii_case(b"class:list") =>
        {
            regions.classes.extend(string_ranges(source.as_bytes(), contents.start, contents.end));
        }
        AttributeValue::Expression(contents)
            if framework != Framework::Vue && is_static_class_attribute(name) =>
        {
            if let Some(range) = direct_static_string(source.as_bytes(), contents) {
                regions.classes.push(range);
            }
        }
        _ => {}
    }
}

fn direct_static_string(bytes: &[u8], contents: Range<usize>) -> Option<Range<usize>> {
    let start = skip_while(bytes, contents.start, |byte| byte.is_ascii_whitespace());
    if start >= contents.end {
        return None;
    }
    let quote = *bytes.get(start)?;
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return None;
    }
    let end = quoted_end(bytes, start + 1, quote)?;
    if end >= contents.end
        || skip_while(bytes, end + 1, |byte| byte.is_ascii_whitespace()) < contents.end
    {
        return None;
    }
    let value = &bytes[start + 1..end];
    (!value.contains(&b'\\') && !value.windows(2).any(|pair| pair == b"${"))
        .then_some(start + 1..end)
}

fn is_static_class_attribute(name: &[u8]) -> bool {
    [b"class".as_slice(), b"className", b"class:list", b"classList"]
        .iter()
        .any(|expected| name.eq_ignore_ascii_case(expected))
}

fn skip_while(bytes: &[u8], mut cursor: usize, predicate: impl Fn(u8) -> bool) -> usize {
    while bytes.get(cursor).is_some_and(|&byte| predicate(byte)) {
        cursor += 1;
    }
    cursor
}

fn attribute_name_end(bytes: &[u8], mut cursor: usize) -> usize {
    let mut brackets = 0_u32;
    while let Some(&byte) = bytes.get(cursor) {
        if brackets == 0
            && (byte.is_ascii_whitespace()
                || matches!(byte, b'=' | b'<' | b'>' | b'{' | b'}' | b'\'' | b'"')
                || (byte == b'/' && bytes.get(cursor + 1) == Some(&b'>')))
        {
            break;
        }
        match byte {
            b'[' => brackets += 1,
            b']' if brackets > 0 => brackets -= 1,
            quote @ (b'\'' | b'"') if brackets > 0 => {
                cursor = quoted_end(bytes, cursor + 1, quote).map_or(bytes.len(), |end| end + 1);
                continue;
            }
            _ => {}
        }
        cursor += 1;
    }
    cursor
}

fn is_void_element(name: &[u8]) -> bool {
    [
        b"area".as_slice(),
        b"base",
        b"br",
        b"col",
        b"embed",
        b"hr",
        b"img",
        b"input",
        b"link",
        b"meta",
        b"param",
        b"source",
        b"track",
        b"wbr",
    ]
    .iter()
    .any(|element| element.eq_ignore_ascii_case(name))
}

fn raw_element_close(name: &[u8], framework: Framework) -> Option<&'static Regex> {
    static SCRIPT: OnceLock<Regex> = OnceLock::new();
    static STYLE: OnceLock<Regex> = OnceLock::new();
    static TEXTAREA: OnceLock<Regex> = OnceLock::new();
    static TITLE: OnceLock<Regex> = OnceLock::new();
    static XMP: OnceLock<Regex> = OnceLock::new();
    static IFRAME: OnceLock<Regex> = OnceLock::new();
    static NOEMBED: OnceLock<Regex> = OnceLock::new();
    static NOFRAMES: OnceLock<Regex> = OnceLock::new();

    let (tag, cache) = [
        ("script", &SCRIPT),
        ("style", &STYLE),
        ("textarea", &TEXTAREA),
        ("title", &TITLE),
        ("xmp", &XMP),
        ("iframe", &IFRAME),
        ("noembed", &NOEMBED),
        ("noframes", &NOFRAMES),
    ]
    .into_iter()
    .find(|(tag, _)| name.eq_ignore_ascii_case(tag.as_bytes()))?;
    if framework != Framework::Html && !matches!(tag, "script" | "style") && name != tag.as_bytes()
    {
        // Framework templates can resolve PascalCase names such as <Title> as components.
        return None;
    }
    Some(cache.get_or_init(|| {
        // An appropriate HTML end tag can have attributes or a stray slash.
        // Match the tag-name boundary and do not stop at a quoted '>'.
        Regex::new(&format!(r#"(?i-u:</{tag})(?:>|[\t\n\x0c\r /](?:[^>"']|"[^"]*"|'[^']*')*>)"#))
            .expect("known raw element names")
    }))
}

fn js_comment_end(bytes: &[u8], start: usize) -> Option<usize> {
    match bytes.get(start..start + 2) {
        Some(b"//") => Some(skip_while(bytes, start + 2, |byte| !matches!(byte, b'\n' | b'\r'))),
        Some(b"/*") => Some(
            bytes[start + 2..]
                .windows(2)
                .position(|pair| pair == b"*/")
                .map_or(bytes.len(), |end| start + 4 + end),
        ),
        _ => None,
    }
}

fn braced_expression_end(bytes: &[u8], open: usize) -> Option<usize> {
    braced_end(bytes, open, None)
}

fn braced_end(
    bytes: &[u8],
    open: usize,
    mut recovery: Option<(&mut [bool; 3], &mut bool)>,
) -> Option<usize> {
    let mut depth = 1_u32;
    let mut cursor = open + 1;
    while let Some(&byte) = bytes.get(cursor) {
        let block_comment = bytes.get(cursor..cursor + 2) == Some(b"/*");
        if block_comment && recovery.as_ref().is_some_and(|(_, missing)| **missing) {
            return None;
        }
        if let Some(end) = js_comment_end(bytes, cursor) {
            if block_comment && end == bytes.len() {
                if let Some((_, missing)) = &mut recovery {
                    **missing = true;
                }
            }
            cursor = end;
            continue;
        }
        match byte {
            quote @ (b'\'' | b'"' | b'`') => {
                if let Some((missing, _)) = &mut recovery {
                    let index = match quote {
                        b'\'' => 0,
                        b'"' => 1,
                        _ => 2,
                    };
                    if missing[index] {
                        return None;
                    }
                    let end = quoted_end(bytes, cursor + 1, quote);
                    missing[index] = end.is_none();
                    cursor = end?;
                } else {
                    cursor = quoted_end(bytes, cursor + 1, quote)?;
                }
            }
            b'$' if recovery.is_some() && bytes.get(cursor + 1) == Some(&b'{') => {
                return None;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(cursor);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn string_ranges(bytes: &[u8], start: usize, end: usize) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let quote = bytes[cursor];
        if !matches!(quote, b'\'' | b'"' | b'`') {
            cursor += 1;
            continue;
        }
        let content_start = cursor + 1;
        let content_end = quoted_end(&bytes[..end], content_start, quote).unwrap_or(end);
        if quote != b'`' || !bytes[content_start..content_end].windows(2).any(|pair| pair == b"${")
        {
            ranges.push(content_start..content_end);
        }
        cursor = content_end.saturating_add(1);
    }
    ranges
}

fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut cursor = start;
    let mut escaped = false;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == quote {
            return Some(cursor);
        }
        cursor += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use windrust_scanner::ExtractionMode;

    use super::{extract, extract_for_framework, extract_with_mode, Framework};

    fn raws(source: &str) -> Vec<&str> {
        extract(source)
            .expect("fixture fits")
            .into_iter()
            .map(|candidate| candidate.raw())
            .collect()
    }

    #[test]
    fn raw_and_rcdata_elements_skip_tag_lookalikes_and_recover_end_tags() {
        let source = r#"<textarea><span class="p-99"></textareax><b class="m-99"></textarea invalid="a>b">
            <title><div class="gap-99"></title/><script></ScRiPt junk><style></style  junk>
            <iframe><i class="z-99"></iframe><div class="p-4">"#;
        assert_eq!(raws(source), ["p-4"]);
        let component = r#"<Title><div class="grid"></div></Title>"#;
        let candidates = extract_for_framework(component, Framework::Vue).unwrap();
        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["grid"]
        );
    }

    #[test]
    fn template_contents_contribute_candidates_like_unwrapped_markup() {
        let inner = r#"<section class="flex p-4"><span class="bg-indigo-600 text-white">Scoped</span></section>"#;
        let expected = extract_for_framework(inner, Framework::Html)
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.raw().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(expected, ["flex", "p-4", "bg-indigo-600", "text-white"]);

        for (source, expected) in [
            (format!(r#"<template shadowrootmode="open">{inner}</template>"#), expected.clone()),
            (format!(r#"<template>{inner}</template>"#), expected.clone()),
            (
                format!(
                    r#"<main class="grid"><template shadowrootmode="open">{inner}</template></main>"#
                ),
                ["grid", "flex", "p-4", "bg-indigo-600", "text-white"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            ),
        ] {
            let raws = extract_for_framework(&source, Framework::Html)
                .unwrap()
                .into_iter()
                .map(|candidate| candidate.raw().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(raws, expected, "{source}");
        }
    }

    #[test]
    fn legacy_style_content_does_not_leak_candidates_around_shadow_templates() {
        let source = r##"<style>.legacy::after{content:"<div class=\"m-99\">";}.p-99{margin:0}</style><template shadowrootmode="open"><div class="p-4"></div></template>"##;
        let candidates = extract_for_framework(source, Framework::Html).unwrap();
        assert_eq!(candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(), ["p-4"]);
    }

    #[test]
    fn entity_encoded_classes_inside_shadow_templates_keep_decoding_provenance() {
        let source = r#"<template shadowrootmode="open"><div class="p&#45;4"></div></template>"#;
        let candidates = extract_for_framework(source, Framework::Html).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].raw(), "p&#45;4");
        assert!(candidates[0].needs_html_attribute_decoding());
    }

    #[test]
    fn extracts_unquoted_classes_and_direct_braced_literals_only() {
        for framework in [Framework::Html, Framework::Vue, Framework::Svelte, Framework::Astro] {
            let source = r#"<div class=p-4 id=hidden><div class=p-6></div>"#;
            let candidates = extract_for_framework(source, framework).unwrap();
            assert_eq!(
                candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
                ["p-4", "p-6"]
            );
        }
        let source = r#"<main className={ "flex p-4" }><div class={`grid`} /><div className={pick("hidden")} /></main>"#;
        assert_eq!(raws(source), ["flex", "p-4", "grid"]);
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_skips_unknown_script_languages_but_keeps_template_classes() {
        for attributes in
            ["setup lang=coffee", "lang='coffee' type='module'", "type='module' lang='coffee'"]
        {
            let source = format!(
                r#"<script {attributes}>alert 'not JS' -></script><template><div class="p-4"></div></template>"#
            );
            let candidates = extract_for_framework(&source, Framework::Vue).unwrap();
            assert_eq!(
                candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
                ["p-4"]
            );
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_static_template_class_object_keys_do_not_require_script_setup() {
        let source = r#"<div :class="[ { active, hidden: !flag }, use({ ignored: flag }) ]" />"#;
        let candidates = extract_for_framework(source, Framework::Vue).unwrap();
        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["active", "hidden"]
        );
    }

    #[test]
    fn class_attributes_decode_references_without_losing_source_provenance() {
        let source =
            r#"<div class="p&#45;4&Tab;hover&colon;bg-red-500 grid &fjlig;"><div class=m&#45;2>"#;
        let samples = ["p&#45;4", "hover&colon;bg-red-500", "grid", "&fjlig;", "m&#45;2"];
        for mode in [ExtractionMode::Static, ExtractionMode::Hybrid] {
            let candidates = extract_with_mode(source, mode, Framework::Html).unwrap();
            let decoded = candidates
                .iter()
                .filter(|candidate| samples.contains(&candidate.raw()))
                .map(|candidate| {
                    let span = candidate.span();
                    assert_eq!(
                        &source[span.start() as usize..span.end() as usize],
                        candidate.raw()
                    );
                    (candidate.raw(), candidate.needs_html_attribute_decoding())
                })
                .collect::<Vec<_>>();
            assert!(candidates
                .iter()
                .all(|candidate| !matches!(candidate.raw(), "colon" | "45" | "Tab")));
            assert_eq!(
                decoded,
                [
                    ("p&#45;4", true),
                    ("hover&colon;bg-red-500", true),
                    ("grid", false),
                    ("&fjlig;", true),
                    ("m&#45;2", true)
                ]
            );
        }
    }

    #[test]
    fn encoded_unicode_spaces_do_not_become_ascii_class_delimiters() {
        let source = r#"<div class="p-4&nbsp;flex m-2&#x2003;grid mt-4&#x0b;hidden p-8&copy;block w-2&Tab;h-3 content-[&quot;A&nbsp;B&quot;]">"#;
        for mode in [ExtractionMode::Static, ExtractionMode::Hybrid] {
            let candidates = extract_with_mode(source, mode, Framework::Html).unwrap();
            let candidates = candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>();
            for invalid in ["p-4", "flex", "m-2", "grid", "mt-4", "hidden", "p-8", "block", "nbsp"]
            {
                assert!(!candidates.contains(&invalid), "{candidates:?}");
            }
            assert!(candidates.contains(&"w-2"), "{candidates:?}");
            assert!(candidates.contains(&"h-3"), "{candidates:?}");
            assert!(candidates.contains(&"content-[&quot;A&nbsp;B&quot;]"), "{candidates:?}");
        }
    }

    #[test]
    fn ignores_non_javascript_script_elements() {
        let source = r#"<script type=application/json>{"s":"<div class='hidden'>"}</script><div class="block">"#;
        let candidates = extract_for_framework(source, Framework::Html).unwrap();
        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["block"]
        );
    }

    #[test]
    fn extracts_only_static_class_attributes() {
        let source =
            r#"<div class="flex p-4" title="text-red-500"></div> const value = "bg-blue-500";"#;
        let candidates = raws(source);

        assert_eq!(candidates, vec!["flex", "p-4"]);
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn extracts_known_helper_literals_without_evaluating_code() {
        let source = r#"
            const classes = clsx("p-4", active && "bg-red-500", `text-${tone}`);
            const variant = cva("rounded", { variants: { size: { sm: "w-4" } } });
            const unrelated = "text-blue-500";
        "#;
        let candidates = raws(source);

        assert_eq!(candidates, vec!["p-4", "bg-red-500", "rounded", "w-4"]);
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn text_extraction_ignores_unrelated_helper_arguments() {
        let source = r#"
            clsx(translate("p-4"), () => "p-8", active && "p-2", twMerge("p-6"));
        "#;

        assert_eq!(raws(source), vec!["p-2", "p-6"]);
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn text_extraction_respects_shadowing_in_markup_script_blocks() {
        let source = r#"
            <main class="grid">
                <script>
                    function render({ cn }) { return cn("p-4"); }
                    { const { clsx } = helpers; clsx("p-8"); }
                    cn("p-6");
                </script>
            </main>
        "#;

        assert_eq!(raws(source), vec!["grid", "p-6"]);
    }

    #[test]
    fn finds_static_classes_after_braced_attributes_and_on_underscore_components() {
        let source = r#"
            <button onClick={() => /* } too soon */ go({ message: "}" })} class="p-4"></button>
            <_Button className="p-6" />
        "#;

        assert_eq!(raws(source), vec!["p-4", "p-6"]);
    }

    #[test]
    fn ignores_class_suffix_attributes_and_preserves_the_exact_name() {
        let source = r#"<div data-class="p-4" other-class="p-6" ns:class="p-8" class="p-10">"#;

        assert_eq!(raws(source), vec!["p-10"]);
    }

    #[test]
    fn prose_apostrophes_do_not_hide_following_comments() {
        let source = r#"
            <p>Don't</p>
            // clsx("p-4") <div class="p-6">
            /* <div class="p-8"> */
            <!-- <div class="p-10"> -->
            <div class="p-12"></div>
        "#;

        assert_eq!(raws(source), vec!["p-12"]);
    }

    #[test]
    fn static_markup_keeps_classes_after_top_level_prose_quotes() {
        let source = r#"He said "hello <div class="p-4"></div>" and it's fine."#;
        for framework in [Framework::Html, Framework::Vue, Framework::Svelte, Framework::Astro] {
            let candidates =
                extract_with_mode(source, ExtractionMode::Static, framework).expect("valid markup");
            assert_eq!(candidates.iter().map(|item| item.raw()).collect::<Vec<_>>(), ["p-4"]);
        }
    }

    #[test]
    fn standalone_script_strings_do_not_contribute_tag_attributes() {
        let source =
            r#"const fake = '<div class="p-4"></div>'; const real = <div className="p-6" />;"#;
        assert_eq!(raws(source), ["p-6"]);
    }

    #[test]
    fn astro_frontmatter_strings_do_not_contribute_tag_attributes() {
        let source = "---\nconst fake = '<div class=\"p-4\"></div>';\n---\nHe said \"hello <div class=\"p-6\"></div>";
        let candidates = extract_for_framework(source, Framework::Astro).expect("valid Astro");
        assert_eq!(candidates.iter().map(|item| item.raw()).collect::<Vec<_>>(), ["p-6"]);
    }

    #[test]
    fn ignores_framework_directives_in_scripts_and_other_attribute_values() {
        let source = r#"
            <script>
                const markup = "<div :class=\"'p-4'\" class:rounded={ok} class:list={['p-6']} />";
                const helper = "clsx('p-8')";
            </script>
            <div data-label=":class='p-10' class:italic class:list={'p-12'}" class="grid"></div>
        "#;

        for framework in [Framework::Vue, Framework::Svelte, Framework::Astro] {
            let candidates = extract_for_framework(source, framework).expect("valid source");
            assert_eq!(candidates.iter().map(|item| item.raw()).collect::<Vec<_>>(), vec!["grid"]);
        }
    }

    #[test]
    fn extracts_full_svelte_arbitrary_directive_names() {
        let source = r#"<div class:w-[calc(100%-2rem)]={wide} class:w-1/2={half}></div>"#;
        let candidates = extract_for_framework(source, Framework::Svelte).expect("valid source");

        assert_eq!(
            candidates.iter().map(|item| item.raw()).collect::<Vec<_>>(),
            vec!["w-[calc(100%-2rem)]", "w-1/2"]
        );
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn preserves_known_helpers_in_standalone_jsx() {
        assert_eq!(raws(r#"const view = <div className={clsx("p-4")} />;"#), vec!["p-4"]);
    }

    #[test]
    fn preserves_exact_source_spans() {
        let source = r#"<div className='hover:bg-red-500/50'></div>"#;
        let candidate = extract(source)
            .expect("fixture fits")
            .into_iter()
            .next()
            .expect("candidate is present");

        let start = usize::try_from(candidate.span().start()).expect("span fits");
        let end = usize::try_from(candidate.span().end()).expect("span fits");
        assert_eq!(&source[start..end], candidate.raw());
    }

    #[test]
    fn plain_prose_is_not_required_to_parse_as_script() {
        for source in [r#"plain text "quoted" p-4"#, "hello < world and p-4"] {
            assert!(extract(source).unwrap().is_empty(), "{source}");
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn malformed_identified_script_still_reports_an_error() {
        let source = "<div class='p-4'></div><script>const broken = ;</script>";
        assert!(matches!(extract(source), Err(super::ExtractionError::Script { .. })));
    }

    #[test]
    fn keeps_static_html_and_astro_classes_around_interpolation_like_text() {
        let source = r#"<div class="p-4 ${pick({ width: 'p-8' }) + b} grid
            hover:p-${size} flex content-['${literal}']"></div>"#;
        assert_eq!(raws(source), ["p-4", "grid", "flex", "content-['${literal}']"]);
        for framework in [Framework::Html, Framework::Astro] {
            let classes = extract_for_framework(source, framework).unwrap();
            assert_eq!(
                classes.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
                ["p-4", "grid", "flex", "content-['${literal}']"]
            );
            for candidate in classes {
                let span = candidate.span();
                assert_eq!(&source[span.start() as usize..span.end() as usize], candidate.raw());
            }
        }
    }

    #[test]
    fn markers_inside_quoted_arguments_do_not_expose_classes() {
        for source in [
            r#"<div class="flex ${pick('${x}', 'hidden')} grid">"#,
            r#"<div class="flex ${pick(`content-['${x}']`)} grid">"#,
        ] {
            assert_eq!(raws(source), ["flex", "grid"], "{source}");
            let candidates = extract_for_framework(source, Framework::Astro).unwrap();
            assert_eq!(
                candidates.iter().map(|item| item.raw()).collect::<Vec<_>>(),
                ["flex", "grid"]
            );
        }
    }

    #[test]
    fn malformed_literal_marker_recovers_at_next_marker() {
        for source in [
            r#"<div class="flex ${unmatched grid ${p-6 + p-8} p-4" />"#,
            r#"<div class="flex ${'unmatched grid ${p-6 + p-8} p-4" />"#,
            r#"<div class="flex ${/*unmatched grid ${p-6 + p-8} p-4" />"#,
        ] {
            assert_eq!(raws(source), ["flex", "grid", "p-4"], "{source}");
        }
    }

    #[test]
    fn ignores_dynamic_template_attributes() {
        let source = r#"<div className={`p-${size} text-red-500`}></div>"#;

        assert!(extract(source).expect("fixture fits").is_empty());
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn ignores_class_like_text_inside_comments() {
        let source = r#"
            // clsx("p-4")
            /* <div class="flex"></div> */
            const classes = clsx("p-8");
        "#;

        assert_eq!(raws(source), vec!["p-8"]);
    }

    #[cfg(not(feature = "script-extraction"))]
    #[test]
    fn template_literals_are_available_without_script_extraction() {
        let source = r#"
            <script setup>
                const classes = 'p-4';
                clsx('p-8');
            </script>
            <template><div :class="[classes, 'flex']" class="grid" /></template>
        "#;
        let candidates = extract_for_framework(source, Framework::Vue).expect("valid template");
        let classes = candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>();

        assert_eq!(classes, ["flex", "grid"]);
    }

    #[test]
    fn extracts_vue_bound_class_literals() {
        let source = r#"<button :class="{ 'text-red-500': active, 'font-bold': strong }" />"#;

        assert_eq!(
            extract_for_framework(source, Framework::Vue)
                .expect("fixture fits")
                .into_iter()
                .map(|candidate| candidate.raw())
                .collect::<Vec<_>>(),
            vec!["text-red-500", "font-bold"]
        );
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn resolves_vue_script_setup_constants_and_simple_helper_returns() {
        let source = r#"
<script lang="ts" setup>
const UNUSED = 'hidden';
const CONSTANT = 'text-[var(--color-danger)]' as const;
const tabClass = (active: boolean) => active ? 'bg-[var(--color-accent)]' : 'bg-transparent';
function padding(active: boolean) {
  const unrelated = 'opacity-0';
  if (active) { return 'p-4'; }
  return `p-2`;
}
</script>
<template>
  <button :class="[tabClass(true), CONSTANT, padding(true)]" />
  <!-- <button :class="UNUSED" /> -->
  <div v-bind:class="{ 'grid': true }" />
</template>
"#;
        let candidates = extract_for_framework(source, Framework::Vue).expect("valid source");
        let classes = candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>();
        assert_eq!(
            classes,
            [
                "text-[var(--color-danger)]",
                "bg-[var(--color-accent)]",
                "bg-transparent",
                "p-4",
                "p-2",
                "grid"
            ]
        );
        for candidate in candidates {
            let span = candidate.span();
            assert_eq!(&source[span.start() as usize..span.end() as usize], candidate.raw());
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_setup_combines_helpers_and_referenced_reactive_values() {
        let source = r#"<script setup>
import { reactive as make, computed } from 'vue';
import cn from '@/utils';
const state = make({ selected: 'p-4', unused: 'hidden' });
const choice = computed({ get: () => 'grid', set: () => 'block' });
const helper = cn('flex');
</script><template><div :class="[state.selected, choice, choice]" /></template>"#;
        let candidates = extract_for_framework(source, Framework::Vue).expect("valid Vue");
        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["p-4", "grid", "flex"]
        );
        for candidate in candidates {
            let span = candidate.span();
            assert_eq!(&source[span.start() as usize..span.end() as usize], candidate.raw());
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_setup_respects_declared_jsx_and_tsx_source_kinds() {
        let attributes = (0..65).map(|index| format!(" prop{index}=\"x\"")).collect::<String>();
        for lang in ["", "lang=tsx", "LANG='TSX'", "lang=\"jsx\""] {
            for binding in ["", r#"<div :class="styles" />"#] {
                let source = format!(
                    "<script setup {lang}>const view = <div{attributes} />; \
                     const styles = ref('flex'); cn('p-4');</script><template>{binding}</template>"
                );
                let candidates = extract_for_framework(&source, Framework::Vue).unwrap();
                let classes =
                    candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>();
                assert!(classes.contains(&"p-4"), "{lang}: {classes:?}");
                assert_eq!(classes.contains(&"flex"), !binding.is_empty());
            }
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_setup_falls_back_to_typescript_for_angle_assertions() {
        for lang in ["", "lang=ts"] {
            let source =
                format!("<script setup {lang}>const value = <string>input; cn('p-4');</script>");
            let candidates = extract_for_framework(&source, Framework::Vue).unwrap();
            assert!(candidates.iter().any(|candidate| candidate.raw() == "p-4"), "{lang}");
        }
        let source = "<script setup lang=tsx>const value = <string>input; cn('p-4');</script>";
        let error = extract_for_framework(source, Framework::Vue).unwrap_err();
        let super::ExtractionError::Script { error, .. } = error else {
            panic!("expected script parse error");
        };
        assert_eq!(*error.kind(), windrust_swc::ExtractionErrorKind::Parse);
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn vue_setup_without_lang_accepts_jsx() {
        for lang in ["", "lang=ts"] {
            let source = format!(
                r#"<script setup {lang}>const view = <span />; const styles = ref('flex');
                cn('p-4');</script><template><div :class="styles" /></template>"#
            );
            let candidates = extract_for_framework(&source, Framework::Vue).unwrap();
            let classes = candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>();
            assert!(classes.contains(&"p-4"), "{classes:?}");
            assert!(classes.contains(&"flex"), "{classes:?}");
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn reports_invalid_vue_script_and_binding_at_source_offsets() {
        for source in [
            r#"<script setup>const CLASS = </script><div :class="['p-4', CLASS]" />"#,
            r#"<script setup>const CLASS = 'p-4';</script><div :class="CLASS +" />"#,
        ] {
            let error = extract_for_framework(source, Framework::Vue).expect_err("parse fails");
            let super::ExtractionError::Script { error, offset: Some(offset) } = error else {
                panic!("unexpected error: {error}");
            };
            assert_eq!(*error.kind(), windrust_swc::ExtractionErrorKind::Parse);
            assert!(source.is_char_boundary(offset as usize));
            assert!(offset >= 14);
        }
    }

    #[cfg(feature = "script-extraction")]
    #[test]
    fn leaves_vue_computed_runtime_values_out_of_static_candidates() {
        let source = r#"<script setup>
const dynamic = `p-${size}`;
let mutable = 'font-bold';
const value = 'grid';
</script>
<template><div :class="[dynamic, mutable, formatter(value)]" /></template>"#;
        let classes = extract_for_framework(source, Framework::Vue).expect("valid source");
        assert_eq!(classes.iter().map(|class| class.raw()).collect::<Vec<_>>(), ["font-bold"]);
    }

    #[test]
    fn html_class_attributes_treat_prose_and_backslashes_as_html() {
        let source =
            r#"See https://example.net /* notes */ <div title="trail\" CLASS="p-4"></div>"#;
        let classes = extract_for_framework(source, Framework::Html).expect("valid HTML");
        assert_eq!(classes.iter().map(|class| class.raw()).collect::<Vec<_>>(), ["p-4"]);

        let mixed_case = r#"<div CLASS="p-4" />"#;
        assert_eq!(raws(mixed_case), ["p-4"]);
        for framework in [Framework::Html, Framework::Vue, Framework::Svelte, Framework::Astro] {
            let candidates =
                extract_for_framework(mixed_case, framework).expect("valid mixed-case markup");
            assert_eq!(candidates.iter().map(|class| class.raw()).collect::<Vec<_>>(), ["p-4"]);
        }
    }

    #[test]
    fn extracts_svelte_class_directives() {
        let source = r#"<div class:flex={wide} class:md:hover:bg-blue-500={active}></div>"#;

        assert_eq!(
            extract_for_framework(source, Framework::Svelte)
                .expect("fixture fits")
                .into_iter()
                .map(|candidate| candidate.raw())
                .collect::<Vec<_>>(),
            vec!["flex", "md:hover:bg-blue-500"]
        );
    }

    #[test]
    fn extracts_astro_class_list_literals() {
        let source = r#"<div class:list={['p-4', active && 'text-red-500']}></div>"#;

        assert_eq!(
            extract_for_framework(source, Framework::Astro)
                .expect("fixture fits")
                .into_iter()
                .map(|candidate| candidate.raw())
                .collect::<Vec<_>>(),
            vec!["p-4", "text-red-500"]
        );
    }

    #[test]
    fn ignores_framework_syntax_inside_comments() {
        let source = r#"<!-- :class="'p-4'" --> <div class:list={['flex']}></div>"#;

        assert_eq!(
            extract_for_framework(source, Framework::Vue)
                .expect("fixture fits")
                .into_iter()
                .map(|candidate| candidate.raw())
                .collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn hybrid_extraction_marks_every_origin_as_hybrid() {
        let candidates = extract_with_mode(
            r#"<div class="p-4"> const value = "text-red-500";"#,
            ExtractionMode::Hybrid,
            Framework::Html,
        )
        .expect("hybrid extraction is supported");
        assert!(!candidates.is_empty());
        assert!(candidates.iter().all(|candidate| candidate.mode() == ExtractionMode::Hybrid));
    }

    #[test]
    fn ast_mode_requires_a_host_language_extractor() {
        let error = extract_with_mode("<div class=\"flex\">", ExtractionMode::Ast, Framework::Html)
            .expect_err("the generic extractor cannot provide AST semantics");

        assert_eq!(error, super::ExtractionError::AstRequiresHostExtractor);
    }

    #[test]
    fn ignores_class_attribute_lookalikes_in_script_text() {
        let source = r#"const className = "flex"; const title = "p-4";"#;

        assert!(extract(source).expect("fixture fits").is_empty());
    }

    #[test]
    fn avoids_obvious_shadowed_text_helper_bindings() {
        let source = r#"function cn(value) { return value; } cn("flex");"#;

        assert!(extract(source).expect("fixture fits").is_empty());
    }

    proptest! {
        #[test]
        fn malformed_input_never_panics_and_preserves_valid_spans(source in any::<String>()) {
            for framework in [Framework::Html, Framework::Vue, Framework::Svelte, Framework::Astro] {
                let first = extract_for_framework(&source, framework);
                let second = extract_for_framework(&source, framework);
                prop_assert_eq!(first.clone(), second);
                if let Ok(candidates) = first {
                    for candidate in candidates {
                        let start = usize::try_from(candidate.span().start()).expect("span fits");
                        let end = usize::try_from(candidate.span().end()).expect("span fits");
                        prop_assert!(end <= source.len());
                        prop_assert!(source.is_char_boundary(start));
                        prop_assert!(source.is_char_boundary(end));
                        prop_assert_eq!(&source[start..end], candidate.raw());
                    }
                }
            }
        }
    }
}
