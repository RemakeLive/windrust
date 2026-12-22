//! CSS stylesheet parsing and selector-aware `@apply` transformation.
//!
//! This crate owns stylesheet syntax and serialization. Utility meaning remains in
//! [`windrust_compiler::Compiler`]; this layer only finds CSS scopes, replaces explicit
//! directives, and preserves unrelated authored rules.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{error::Error, fmt};

use cssparser::{Parser, ParserInput, Token};
use windrust_compiler::{
    composable_custom_property_reset_rule_with_contain, composable_custom_property_reset_style,
    ApplyCandidate, Compiler, CompositionInput,
};
use windrust_css_ir::{CssDeclaration, CssDocument, CssRule, CssSerializationMode};
use windrust_diagnostics::{Diagnostic, DiagnosticCode};
use windrust_span::{validate_source_len, SourceId, Span};

/// Source content supplied to the stylesheet transformer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StylesheetInput {
    source: SourceId,
    content: String,
    path: Option<String>,
    references: Vec<ReferenceStylesheet>,
}

/// A stylesheet whose custom-class definitions are available for composition without
/// emitting its rules — the resolved content of a `@reference` directive. Host adapters
/// resolve paths to contents; the core never touches the filesystem.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceStylesheet {
    /// Source identity used by diagnostics.
    pub source: SourceId,
    /// Stylesheet text.
    pub content: String,
}

impl StylesheetInput {
    /// Creates stylesheet input without optional path metadata.
    #[must_use]
    pub fn new(source: SourceId, content: impl Into<String>) -> Self {
        Self { source, content: content.into(), path: None, references: Vec::new() }
    }

    /// Adds resolved reference stylesheets whose custom classes compose without emission.
    #[must_use]
    pub fn with_references(mut self, references: Vec<ReferenceStylesheet>) -> Self {
        self.references = references;
        self
    }

    /// Adds optional path metadata for host adapters.
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Returns the source identity.
    #[must_use]
    pub fn source(&self) -> &SourceId {
        &self.source
    }

    /// Returns the stylesheet content.
    #[must_use]
    pub fn content(&self) -> &str {
        &self.content
    }

    /// Returns optional path metadata.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}

/// A source-discovery directive declared by an authored stylesheet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceDirective {
    /// Scan a file or directory path relative to the stylesheet.
    Path(String),
    /// Scan inline text supplied by the directive.
    Inline(String),
}

/// Build-time directives declared at stylesheet top level.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BuildDirectives {
    /// Declarative plugin configuration paths relative to the stylesheet.
    pub plugins: Vec<String>,
    /// Explicit source-discovery directives.
    pub sources: Vec<SourceDirective>,
    /// Composition-only reference paths relative to the stylesheet (`@reference`).
    pub references: Vec<String>,
}

/// An invalid `@plugin` or `@source` directive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildDirectiveError {
    message: String,
    offset: usize,
}

impl BuildDirectiveError {
    fn new(message: impl Into<String>, offset: usize) -> Self {
        Self { message: message.into(), offset }
    }

    /// Returns the byte offset of the invalid directive.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
}

impl fmt::Display for BuildDirectiveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl Error for BuildDirectiveError {}

/// Extracts top-level `@plugin` and `@source` build directives without evaluating them.
///
/// Supported forms are `@plugin "path";`, `@source "path";`, and
/// `@source inline("text");`. Paths are resolved by the host adapter; this parser never reads the
/// filesystem or executes plugin code.
pub fn extract_build_directives(input: &str) -> Result<BuildDirectives, BuildDirectiveError> {
    // A single leading byte order mark is stripped before tokenization per the CSS
    // specification; a U+FEFF anywhere else is ordinary ident text.
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut directives = BuildDirectives::default();
    for (offset, statement) in root_statements(input) {
        let trimmed_start = leading_css_trivia_end(statement);
        let trimmed = &statement[trimmed_start..];
        let directive_offset = offset.saturating_add(trimmed_start);
        if let Some(body) = directive_body(trimmed, "@plugin") {
            directives.plugins.push(parse_string_argument(body, directive_offset, "@plugin")?);
        } else if let Some(body) = directive_body(trimmed, "@reference") {
            directives.references.push(parse_string_argument(
                body,
                directive_offset,
                "@reference",
            )?);
        } else if let Some(body) = directive_body(trimmed, "@source") {
            directives.sources.push(parse_source_argument(body, directive_offset)?);
        }
    }
    Ok(directives)
}

fn directive_body<'a>(statement: &'a str, keyword: &str) -> Option<&'a str> {
    let body = statement.strip_prefix(keyword)?;
    // An unescaped at-keyword ends before a non-name character, including a quote
    // or the slash starting a comment. Non-ASCII code points (even NBSP) extend
    // the name; a backslash may escape another name character.
    let continues_name = body.chars().next().is_some_and(|character| {
        character.is_ascii_alphanumeric()
            || matches!(character, '-' | '_' | '\\' | '\0')
            || !character.is_ascii()
    });
    (!continues_name).then_some(body)
}

fn parse_source_argument(
    body: &str,
    offset: usize,
) -> Result<SourceDirective, BuildDirectiveError> {
    let mut input = ParserInput::new(body);
    let mut parser = Parser::new(&mut input);
    match parser.next() {
        Ok(Token::Function(name)) if &**name == "inline" => {
            let value = parser
                .parse_nested_block(|parser| {
                    let value = parser.expect_string_cloned()?;
                    // Consume trailing trivia before capturing the position of the closing
                    // delimiter (or EOF). expect_exhausted() alone does not advance.
                    parser.expect_exhausted()?;
                    let _ = parser.next();
                    Ok::<_, cssparser::ParseError<'_, ()>>((value, parser.position()))
                })
                .ok()
                // cssparser accepts EOF as an implicit closing paren; build directives do not.
                .filter(|(_, end)| parser.position() != *end && parser.expect_exhausted().is_ok())
                .map(|(value, _)| value)
                .ok_or_else(|| {
                    BuildDirectiveError::new(
                        "@source inline() requires exactly one quoted string",
                        offset,
                    )
                })?;
            if value.is_empty() {
                return Err(BuildDirectiveError::new(
                    "@source inline() requires a non-empty value",
                    offset,
                ));
            }
            Ok(SourceDirective::Inline(value.to_string()))
        }
        Ok(Token::Ident(name) | Token::Function(name)) if &**name == "not" => {
            Err(BuildDirectiveError::new(
                "@source negation is not supported by the deterministic extractor",
                offset,
            ))
        }
        _ => parse_string_argument(body, offset, "@source").map(SourceDirective::Path),
    }
}

fn parse_string_argument(
    body: &str,
    offset: usize,
    directive: &str,
) -> Result<String, BuildDirectiveError> {
    let mut input = ParserInput::new(body);
    let mut parser = Parser::new(&mut input);
    let value = parser
        .expect_string_cloned()
        .ok()
        .filter(|_| parser.expect_exhausted().is_ok())
        .ok_or_else(|| {
            BuildDirectiveError::new(
                format!("{directive} requires exactly one quoted string"),
                offset,
            )
        })?;
    if value.is_empty() {
        return Err(BuildDirectiveError::new(
            format!("{directive} requires a non-empty value"),
            offset,
        ));
    }
    Ok(value.to_string())
}

fn root_statements(input: &str) -> Vec<(usize, &str)> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut braces = 0_u32;
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    let mut comment = false;
    let mut cursor = 0;
    while cursor < input.len() {
        let character = input[cursor..].chars().next().expect("cursor is a UTF-8 boundary");
        let width = character.len_utf8();
        if comment {
            if input[cursor..].starts_with("*/") {
                comment = false;
                cursor += 2;
            } else {
                cursor += width;
            }
            continue;
        }
        if escaped {
            escaped = false;
            cursor += width;
            continue;
        }
        if character == '\\' {
            escaped = true;
            cursor += width;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            cursor += width;
            continue;
        }
        if input[cursor..].starts_with("/*") {
            comment = true;
            cursor += 2;
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '(' => parentheses = parentheses.saturating_add(1),
            ')' => parentheses = parentheses.saturating_sub(1),
            '[' => brackets = brackets.saturating_add(1),
            ']' => brackets = brackets.saturating_sub(1),
            '{' => braces = braces.saturating_add(1),
            '}' => {
                braces = braces.saturating_sub(1);
                if braces == 0 {
                    start = cursor + width;
                }
            }
            ';' if braces == 0 && parentheses == 0 && brackets == 0 => {
                result.push((start, &input[start..cursor]));
                start = cursor + width;
            }
            _ => {}
        }
        cursor += width;
    }
    if start < input.len() {
        result.push((start, &input[start..]));
    }
    result
}

/// Result of transforming one stylesheet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StylesheetOutput {
    css: String,
    diagnostics: Vec<Diagnostic>,
    uses_composable_reset: bool,
    build_directives: BuildDirectives,
}

impl StylesheetOutput {
    /// Creates a stylesheet result.
    #[must_use]
    pub fn new(css: String, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            css,
            diagnostics,
            uses_composable_reset: false,
            build_directives: BuildDirectives::default(),
        }
    }

    /// Records whether the output includes a composable custom-property reset.
    #[must_use]
    pub const fn with_composable_reset(mut self, uses_composable_reset: bool) -> Self {
        self.uses_composable_reset = uses_composable_reset;
        self
    }

    /// Returns whether the output includes a composable custom-property reset.
    #[must_use]
    pub const fn uses_composable_reset(&self) -> bool {
        self.uses_composable_reset
    }

    /// Returns transformed CSS.
    #[must_use]
    pub fn css(&self) -> &str {
        &self.css
    }

    /// Returns structured diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Returns build-time plugin and source directives declared by the stylesheet.
    #[must_use]
    pub const fn build_directives(&self) -> &BuildDirectives {
        &self.build_directives
    }

    /// Records extracted build-time directives.
    #[must_use]
    pub fn with_build_directives(mut self, build_directives: BuildDirectives) -> Self {
        self.build_directives = build_directives;
        self
    }

    /// Consumes the result and returns its CSS and diagnostics.
    #[must_use]
    pub fn into_parts(self) -> (String, Vec<Diagnostic>) {
        (self.css, self.diagnostics)
    }
}

/// Finds `@keyframes` blocks in serialized CSS, returning (name, full block text) pairs.
///
/// The input is compiler-serialized output, so the scanner still tracks strings, escapes, and
/// comments defensively, but keyframes are only recognized at brace depth zero.
fn extract_keyframes_blocks(css: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut depth = 0_u32;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut comment = false;
    let bytes = css.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if comment {
            if bytes[cursor..].starts_with(b"*/") {
                comment = false;
                cursor += 2;
            } else {
                cursor += 1;
            }
            continue;
        }
        if escaped {
            escaped = false;
            cursor += 1;
            continue;
        }
        if byte == b'\\' {
            escaped = true;
            cursor += 1;
            continue;
        }
        if let Some(active) = quote {
            if byte == active {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        if bytes[cursor..].starts_with(b"/*") {
            comment = true;
            cursor += 2;
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
            cursor += 1;
            continue;
        }
        if byte == b'{' {
            depth += 1;
            cursor += 1;
            continue;
        }
        if byte == b'}' {
            depth = depth.saturating_sub(1);
            cursor += 1;
            continue;
        }
        if depth == 0 && byte == b'@' {
            let after = cursor
                + 1
                + bytes[cursor + 1..]
                    .iter()
                    .take_while(|next| {
                        next.is_ascii_alphanumeric()
                            || **next == b'-'
                            || **next == b'_'
                            || **next >= 0x80
                    })
                    .count();
            if !is_keyframes_name(&css[cursor + 1..after]) {
                cursor = after;
                continue;
            }
            let Some((name, consumed)) = keyframes_animation_name(&css[after..]) else {
                cursor = after;
                continue;
            };
            let mut inner_depth = 0_u32;
            let mut end_cursor = after + consumed;
            let mut inner_quote: Option<u8> = None;
            let mut inner_escaped = false;
            while end_cursor < bytes.len() {
                let current = bytes[end_cursor];
                if inner_escaped {
                    inner_escaped = false;
                } else if current == b'\\' {
                    inner_escaped = true;
                } else if let Some(active) = inner_quote {
                    if current == active {
                        inner_quote = None;
                    }
                } else if current == b'"' || current == b'\'' {
                    inner_quote = Some(current);
                } else if bytes[end_cursor..].starts_with(b"/*") {
                    let rest = &css[end_cursor + 2..];
                    end_cursor =
                        rest.find("*/").map_or(bytes.len(), |offset| end_cursor + 4 + offset);
                    continue;
                } else if current == b'{' {
                    inner_depth += 1;
                } else if current == b'}' {
                    inner_depth = inner_depth.saturating_sub(1);
                    if inner_depth == 0 {
                        end_cursor += 1;
                        break;
                    }
                }
                end_cursor += 1;
            }
            blocks.push((name, css[cursor..end_cursor].to_owned()));
            cursor = end_cursor;
            continue;
        }
        cursor += 1;
    }
    blocks
}

fn keyframes_animation_name(rest: &str) -> Option<(String, usize)> {
    let mut input = ParserInput::new(rest);
    let mut parser = Parser::new(&mut input);
    let name = parser.expect_ident_or_string().ok()?.to_string();
    Some((name, parser.position().byte_index()))
}

/// Collects the last top-level keyframes definition for each rule kind and name.
fn collect_keyframes(serialized: &str, keyframes: &mut Vec<(String, String)>) {
    for (name, text) in extract_keyframes_blocks(serialized) {
        if let Some((_, existing_text)) = keyframes.iter_mut().find(|(existing, existing_text)| {
            existing == &name
                && keyframes_rule_name(existing_text)
                    .eq_ignore_ascii_case(keyframes_rule_name(&text))
        }) {
            *existing_text = text;
        } else {
            keyframes.push((name, text));
        }
    }
}

fn keyframes_rule_name(block: &str) -> &str {
    block
        .trim_start_matches('@')
        .split([' ', '\t', '\n', '\r', '\u{000c}', '/', '('])
        .next()
        .unwrap_or_default()
}

/// Reports whether serialized CSS already contains this kind of keyframes with this name.
fn defines_keyframes(css: &str, name: &str, text: &str) -> bool {
    extract_keyframes_blocks(css).iter().any(|(existing, existing_text)| {
        existing == name
            && keyframes_rule_name(existing_text).eq_ignore_ascii_case(keyframes_rule_name(text))
    })
}

/// Returns the authored `@apply` candidate at a UTF-8 byte offset in a CSS style rule.
///
/// This inspects source spans without expanding utilities or rewriting CSS. It returns
/// `None` for comments, strings, invalid directives, and offsets outside candidates.
#[must_use]
pub fn apply_candidate_at_offset(input: &str, offset: u32) -> Option<ApplyCandidate> {
    let target = usize::try_from(offset).ok()?;
    if target >= input.len() || !input.contains("@apply") {
        return None;
    }

    // The BOM is not part of the first prelude. Start after it without shifting
    // the caller's byte offset or the spans returned by the stylesheet parser.
    let bom_len = if input.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let (mut start, mut end, mut in_style_rule) = (bom_len, input.len(), false);
    while start <= target && target < end {
        let item_end = match next_boundary(input, start, end).ok()? {
            Boundary::Semicolon { end: item_end } => item_end,
            Boundary::End => return None,
            Boundary::Block { open, close } => {
                if target <= open {
                    return None;
                }
                if target >= close {
                    start = close + 1;
                    continue;
                }
                let prelude = trim_leading_css_trivia(&input[start..open]).trim_end();
                let at_rule = prelude.starts_with('@');
                if in_style_rule
                    || prelude.is_empty()
                    || (at_rule
                        && (is_declaration_at_rule(prelude) || is_keyframes_at_rule(prelude)))
                {
                    return None;
                }
                in_style_rule = !at_rule;
                start = open + 1;
                end = close;
                continue;
            }
        };

        if target < item_end {
            if !in_style_rule {
                return None;
            }
            return parse_apply_candidates(&input[start..item_end], start)
                .ok()?
                .candidates
                .into_iter()
                .find(|candidate| candidate.span().contains(offset));
        }
        start = item_end;
    }
    None
}

/// Transforms explicit `@apply` directives using the active compiler configuration.
///
/// The parser is token-aware and tracks balanced CSS blocks, strings, comments, functions, and
/// arbitrary values. It never evaluates imports, URLs, or script-like content.
#[must_use]
pub fn transform_stylesheet(compiler: &mut Compiler, input: StylesheetInput) -> StylesheetOutput {
    let scope = compiler.config().scope().map(str::to_owned);
    let source = input.source;
    // A leading byte order mark is removed before tokenization per the CSS specification,
    // but removing bytes would shift every diagnostic offset against the original text host
    // adapters format. The mark is three UTF-8 bytes, so it becomes three ASCII spaces:
    // whitespace trivia of identical length, keeping every offset exact. It is restored in
    // the output so byte-preserving round trips are unaffected. A U+FEFF anywhere else is
    // ordinary ident text.
    let had_bom = input.content.starts_with('\u{feff}');
    let content = if had_bom {
        format!("   {}", &input.content['\u{feff}'.len_utf8()..])
    } else {
        input.content
    };
    let references = input.references;
    let mode = compiler.config().serialization_mode();
    let mut diagnostics = Vec::new();

    if let Err(error) = validate_source_len(content.len()) {
        diagnostics.push(
            Diagnostic::error(
                DiagnosticCode::new("stylesheet.source-too-large"),
                error.to_string(),
            )
            .with_source(source)
            .with_help("split the stylesheet into smaller source units"),
        );
        if had_bom {
            return StylesheetOutput::new(format!("\u{feff}{}", &content[3..]), diagnostics);
        }
        return StylesheetOutput::new(content, diagnostics);
    }

    let may_have_build_directives =
        content.as_bytes().windows("@plugin".len()).any(|window| window == b"@plugin")
            || content.as_bytes().windows("@source".len()).any(|window| window == b"@source")
            || content.as_bytes().windows("@reference".len()).any(|window| window == b"@reference");
    let build_directives = if may_have_build_directives {
        match extract_build_directives(&content) {
            Ok(directives) => directives,
            Err(error) => {
                diagnostics.push(stylesheet_diagnostic(
                    "stylesheet.invalid-build-directive",
                    error.to_string(),
                    source.clone(),
                    span_for_offset(&content, error.offset()),
                    Some("use @plugin or @source with exactly one quoted string"),
                ));
                if had_bom {
                    return StylesheetOutput::new(
                        format!("\u{feff}{}", &content[3..]),
                        diagnostics,
                    );
                }
                return StylesheetOutput::new(content, diagnostics);
            }
        }
    } else {
        BuildDirectives::default()
    };
    let has_build_directives = !build_directives.plugins.is_empty()
        || !build_directives.sources.is_empty()
        || !build_directives.references.is_empty();

    if let Err(error) = validate_css_tokens(&content) {
        diagnostics.push(stylesheet_diagnostic(
            "stylesheet.invalid-syntax",
            error.to_string(),
            source.clone(),
            span_for_offset(&content, error.offset()),
            Some("fix the CSS syntax before using @apply"),
        ));
        if had_bom {
            return StylesheetOutput::new(format!("\u{feff}{}", &content[3..]), diagnostics);
        }
        return StylesheetOutput::new(content, diagnostics);
    }

    // Reference stylesheets compose without emission: parse each registration-only with a
    // per-file transformer, threading the accumulated registry and remaining budget through
    // in order so later references can compose against earlier ones. Their rules are dropped.
    let mut inherited_classes = std::collections::BTreeMap::new();
    let mut remaining_budget = MAX_CUSTOM_CLASS_EXPANSION_ITEMS;
    let mut reference_keyframes: Vec<(String, String)> = Vec::new();
    for reference in &references {
        // Same byte-length-preserving byte-order-mark handling as the main input.
        let reference_content;
        let reference_text = if reference.content.starts_with('\u{feff}') {
            reference_content = format!("   {}", &reference.content['\u{feff}'.len_utf8()..]);
            &reference_content
        } else {
            &reference.content
        };
        let mut reference_transformer = Transformer {
            compiler,
            source: reference.source.clone(),
            content: reference_text,
            diagnostics: Vec::new(),
            custom_classes: inherited_classes,
            conditional_depth: 0,
            style_rule_depth: 0,
            expansion_budget: remaining_budget,
            uses_filter_custom_properties: false,
            uses_transform_custom_properties: false,
            uses_ring_custom_properties: false,
            uses_mask_custom_properties: false,
            uses_contain_custom_properties: false,
            uses_reverse_custom_properties: false,
            variant_authored_loss: false,
        };
        if validate_css_tokens(reference_text).is_ok() {
            match parse_nodes(&mut reference_transformer, 0, reference_text.len(), ScopeKind::Root)
            {
                Ok(mut nodes) => {
                    place_conditional_keyframe_fallbacks(&mut nodes);
                    // The reference's own rules are never emitted, so any keyframes its
                    // classes depend on would be lost when those classes compose into the
                    // main stylesheet. Capture them here; they are re-emitted below unless
                    // the main output already defines the same name.
                    let serialized = serialize_nodes(
                        &nodes,
                        mode,
                        0,
                        &mut CssSerializationContext {
                            mode,
                            scope: scope.clone(),
                            authored_keyframes: authored_keyframes(&nodes),
                            keyframes_depth: 0,
                            style_depth: 0,
                        },
                    );
                    collect_keyframes(&serialized, &mut reference_keyframes);
                }
                Err(error) => {
                    diagnostics.push(stylesheet_diagnostic(
                        "stylesheet.invalid-syntax",
                        error.to_string(),
                        reference_transformer.source.clone(),
                        span_for_offset(reference_text, error.offset()),
                        Some("fix the referenced stylesheet syntax"),
                    ));
                }
            }
        } else {
            diagnostics.push(
                Diagnostic::error(
                    DiagnosticCode::new("stylesheet.invalid-syntax"),
                    "referenced stylesheet contains invalid CSS syntax".to_owned(),
                )
                .with_source(reference.source.clone()),
            );
        }
        diagnostics.extend(reference_transformer.diagnostics);
        remaining_budget = reference_transformer.expansion_budget;
        inherited_classes = reference_transformer.custom_classes;
    }

    // Keep the common no-apply path free of AST construction and preserve authored formatting exactly.
    if !content.as_bytes().windows("@apply".len()).any(|window| window == b"@apply")
        && !has_build_directives
        && scope.is_none()
    {
        if had_bom {
            return StylesheetOutput::new(format!("\u{feff}{}", &content[3..]), diagnostics)
                .with_build_directives(build_directives);
        }
        return StylesheetOutput::new(content, diagnostics).with_build_directives(build_directives);
    }

    let mut transformer = Transformer {
        compiler,
        source,
        content: &content,
        diagnostics,
        custom_classes: inherited_classes,
        conditional_depth: 0,
        style_rule_depth: 0,
        expansion_budget: remaining_budget,
        uses_filter_custom_properties: false,
        uses_transform_custom_properties: false,
        uses_ring_custom_properties: false,
        uses_mask_custom_properties: false,
        uses_contain_custom_properties: false,
        uses_reverse_custom_properties: false,
        variant_authored_loss: false,
    };
    let mut document = match parse_nodes(&mut transformer, 0, content.len(), ScopeKind::Root) {
        Ok(nodes) => nodes,
        Err(error) => {
            transformer.diagnostics.push(stylesheet_diagnostic(
                "stylesheet.invalid-syntax",
                error.to_string(),
                transformer.source.clone(),
                span_for_offset(transformer.content, error.offset()),
                Some("fix the CSS syntax before using @apply"),
            ));
            let diagnostics = std::mem::take(&mut transformer.diagnostics);
            drop(transformer);
            if had_bom {
                return StylesheetOutput::new(format!("\u{feff}{}", &content[3..]), diagnostics);
            }
            return StylesheetOutput::new(content, diagnostics);
        }
    };
    place_conditional_keyframe_fallbacks(&mut document);
    let mut css = serialize_nodes(
        &document,
        mode,
        0,
        &mut CssSerializationContext {
            mode,
            scope: scope.clone(),
            authored_keyframes: authored_keyframes(&document),
            keyframes_depth: 0,
            style_depth: 0,
        },
    );
    if transformer.uses_filter_custom_properties
        || transformer.uses_transform_custom_properties
        || transformer.uses_ring_custom_properties
        || transformer.uses_mask_custom_properties
        || transformer.uses_contain_custom_properties
        || transformer.uses_reverse_custom_properties
    {
        let layerless = transformer.compiler.config().layerless_reset();
        let reset = if layerless {
            composable_custom_property_reset_style
        } else {
            composable_custom_property_reset_rule_with_contain
        };
        let reset_rule = reset(
            transformer.uses_filter_custom_properties,
            transformer.uses_transform_custom_properties,
            transformer.uses_ring_custom_properties,
            transformer.uses_mask_custom_properties,
            transformer.uses_reverse_custom_properties,
            transformer.uses_contain_custom_properties,
        );
        transformer
            .diagnostics
            .extend(transformer.compiler.browser_support_diagnostics(&reset_rule));
        let mut reset_document = CssDocument::new();
        reset_document.push(reset_rule);
        let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
        if let Some(scope) = &scope {
            reset_document = reset_document.scoped(scope);
        }
        let reset = reset_document.to_css(mode);
        if layerless {
            // Keep leading statements (including imports and namespaces) before the first rule.
            let prefix_len = document
                .iter()
                .take_while(|node| matches!(node, Node::Statement(_)))
                .filter_map(|node| match node {
                    Node::Statement(raw) => Some(canonical_statement(raw, mode, 0)),
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .map(|text| text.len() + separator.len())
                .sum::<usize>();
            css.insert_str(prefix_len.min(css.len()), &format!("{reset}{separator}"));
        } else {
            let (charset_prefix, stylesheet_body) = css.split_at(leading_charset_prefix_len(&css));
            css = format!("{charset_prefix}@layer utilitycss-reset;{separator}{stylesheet_body}{separator}{reset}");
        }
    }
    if had_bom {
        css = if let Some(rest) = css.strip_prefix("   ") {
            format!("\u{feff}{rest}")
        } else {
            format!("\u{feff}{css}")
        };
    }
    for (name, keyframes_text) in reference_keyframes {
        if !defines_keyframes(&css, &name, &keyframes_text) {
            let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
            css.push_str(separator);
            css.push_str(&keyframes_text);
        }
    }
    StylesheetOutput::new(css, transformer.diagnostics)
        .with_composable_reset(
            transformer.uses_filter_custom_properties
                || transformer.uses_transform_custom_properties
                || transformer.uses_ring_custom_properties
                || transformer.uses_mask_custom_properties
                || transformer.uses_contain_custom_properties
                || transformer.uses_reverse_custom_properties,
        )
        .with_build_directives(build_directives)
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

/// Upper bound on declaration items inlined through custom-class composition in one stylesheet.
/// Without it, chained or repeated references could amplify small input into unbounded output.
const MAX_CUSTOM_CLASS_EXPANSION_ITEMS: usize = 4096;

/// A registered custom class: its eligible body items plus any generated rules its own
/// composition produced (variant or keyframe output keyed on the class's original selector).
#[derive(Clone)]
struct CustomClassDefinition {
    items: Vec<BodyItem>,
    /// Number of declarations the class's own expansion produced, including generated-rule
    /// declarations: the re-composition cost charged against the expansion budget per reference.
    expansion_size: usize,
    /// True when part of the class's styles came from authored statements routed through
    /// variant-prefixed expansion: those declarations are keyed on this class's selector and
    /// cannot re-compose, so applying the class further would silently drop them.
    lossy: bool,
}

struct Transformer<'a> {
    compiler: &'a mut Compiler,
    source: SourceId,
    content: &'a str,
    diagnostics: Vec<Diagnostic>,
    custom_classes: std::collections::BTreeMap<String, CustomClassDefinition>,
    conditional_depth: usize,
    style_rule_depth: usize,
    expansion_budget: usize,
    uses_filter_custom_properties: bool,
    uses_transform_custom_properties: bool,
    uses_ring_custom_properties: bool,
    uses_mask_custom_properties: bool,
    uses_contain_custom_properties: bool,
    uses_reverse_custom_properties: bool,
    /// Set when variant-prefixed custom expansion routes authored statements into generated
    /// rules: those declarations cannot re-compose further, making the resulting class lossy.
    variant_authored_loss: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScopeKind {
    Root,
    DeclarationBlock { allow_apply: bool, nested_style: bool },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Node {
    Statement(String),
    Block { prelude: String, body: Body, generated: Vec<CssRule> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Body {
    Nodes(Vec<Node>),
    Items(Vec<BodyItem>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum BodyItem {
    Statement(String),
    Nested(Node),
    Apply { declarations: Vec<CssDeclaration>, candidates: Vec<ApplyCandidate>, important: bool },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParseFailure {
    offset: usize,
    message: String,
}

impl ParseFailure {
    fn new(offset: usize, message: impl Into<String>) -> Self {
        Self { offset, message: message.into() }
    }

    fn offset(&self) -> usize {
        self.offset
    }
}

impl fmt::Display for ParseFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

fn parse_nodes(
    transformer: &mut Transformer<'_>,
    start: usize,
    end: usize,
    scope: ScopeKind,
) -> Result<Vec<Node>, ParseFailure> {
    let mut nodes = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let boundary = next_boundary(transformer.content, cursor, end)?;
        match boundary {
            Boundary::Semicolon { end: item_end } => {
                let raw = &transformer.content[cursor..item_end];
                if is_apply_statement(raw) {
                    transformer.diagnostics.push(stylesheet_diagnostic(
                        "apply.invalid-context",
                        "@apply is only supported directly inside a CSS style rule",
                        transformer.source.clone(),
                        span_for_range(cursor, item_end),
                        Some("move @apply into a non-nested style rule"),
                    ));
                }
                let raw = if matches!(scope, ScopeKind::Root) && is_build_directive_statement(raw) {
                    &raw[..leading_css_trivia_end(raw)]
                } else {
                    raw
                };
                nodes.push(Node::Statement(raw.to_owned()));
                cursor = item_end;
            }
            Boundary::Block { open, close } => {
                let (leading, prelude) = split_block_prelude(&transformer.content[cursor..open]);
                if prelude.is_empty() {
                    return Err(ParseFailure::new(
                        open,
                        "CSS block is missing a selector or at-rule",
                    ));
                }
                if !leading.trim().is_empty() {
                    nodes.push(Node::Statement(leading));
                }
                let (body, generated) = if prelude.starts_with('@') {
                    if is_declaration_at_rule(&prelude) {
                        (
                            Body::Items(parse_items(
                                transformer,
                                open + 1,
                                close,
                                ScopeKind::DeclarationBlock {
                                    allow_apply: false,
                                    nested_style: false,
                                },
                            )?),
                            Vec::new(),
                        )
                    } else {
                        {
                            let conditional = is_conditional_at_rule(&prelude);
                            if conditional {
                                transformer.conditional_depth += 1;
                            }
                            let parsed = parse_nodes(
                                transformer,
                                open + 1,
                                close,
                                if is_keyframes_at_rule(&prelude) {
                                    ScopeKind::DeclarationBlock {
                                        allow_apply: false,
                                        nested_style: true,
                                    }
                                } else {
                                    ScopeKind::Root
                                },
                            );
                            if conditional {
                                transformer.conditional_depth -= 1;
                            }
                            (Body::Nodes(parsed?), Vec::new())
                        }
                    }
                } else {
                    transformer.style_rule_depth += 1;
                    let previous_loss =
                        std::mem::replace(&mut transformer.variant_authored_loss, false);
                    let transformed = transform_style_body(
                        transformer,
                        &prelude,
                        open + 1,
                        close,
                        matches!(scope, ScopeKind::Root),
                    );
                    let rule_loss = transformer.variant_authored_loss;
                    transformer.variant_authored_loss = previous_loss;
                    transformer.style_rule_depth -= 1;
                    let (body, generated) = transformed?;
                    if transformer.conditional_depth == 0 && transformer.style_rule_depth == 0 {
                        if let Some(name) = simple_class_name(&prelude) {
                            if let Some((items, has_declarations)) = eligible_custom_items(&body) {
                                if has_declarations || !generated.is_empty() {
                                    let expansion_size = items
                                        .iter()
                                        .map(|item| match item {
                                            BodyItem::Statement(_) => 1,
                                            BodyItem::Apply { declarations, .. } => {
                                                declarations.len()
                                            }
                                            BodyItem::Nested(_) => 0,
                                        })
                                        .sum::<usize>()
                                        + count_rule_declarations(&generated);
                                    transformer.custom_classes.insert(
                                        name,
                                        CustomClassDefinition {
                                            items: items.to_vec(),
                                            expansion_size,
                                            lossy: rule_loss,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    (body, generated)
                };
                nodes.push(Node::Block { prelude, body, generated });
                cursor = close + 1;
            }
            Boundary::End => {
                if cursor < end {
                    let raw = &transformer.content[cursor..end];
                    if is_apply_statement(raw) {
                        transformer.diagnostics.push(stylesheet_diagnostic(
                            "apply.invalid-context",
                            "@apply is only supported directly inside a CSS style rule",
                            transformer.source.clone(),
                            span_for_range(cursor, end),
                            Some("move @apply into a non-nested style rule and terminate it with `;`"),
                        ));
                    }
                    nodes.push(Node::Statement(raw.to_owned()));
                }
                cursor = end;
            }
        }
    }
    Ok(nodes)
}

fn parse_items(
    transformer: &mut Transformer<'_>,
    start: usize,
    end: usize,
    scope: ScopeKind,
) -> Result<Vec<BodyItem>, ParseFailure> {
    let mut items = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let boundary = next_boundary(transformer.content, cursor, end)?;
        match boundary {
            Boundary::Semicolon { end: item_end } => {
                let raw = &transformer.content[cursor..item_end];
                items.push(transform_statement(transformer, raw, cursor, scope));
                cursor = item_end;
            }
            Boundary::Block { open, close } => {
                let (leading, prelude) = split_block_prelude(&transformer.content[cursor..open]);
                if prelude.is_empty() {
                    return Err(ParseFailure::new(open, "nested CSS block is missing a prelude"));
                }
                if !leading.trim().is_empty() {
                    items.push(BodyItem::Statement(leading));
                }
                // Nested style composition requires selector expansion across the nesting tree.
                // Parse and preserve the block, but keep explicit @apply diagnostics strict.
                let nested_body = if prelude.starts_with('@') && !is_declaration_at_rule(&prelude) {
                    Body::Nodes(parse_nodes(transformer, open + 1, close, ScopeKind::Root)?)
                } else {
                    Body::Items(parse_items(
                        transformer,
                        open + 1,
                        close,
                        ScopeKind::DeclarationBlock { allow_apply: false, nested_style: true },
                    )?)
                };
                items.push(BodyItem::Nested(Node::Block {
                    prelude,
                    body: nested_body,
                    generated: Vec::new(),
                }));
                cursor = close + 1;
            }
            Boundary::End => {
                if cursor < end {
                    let raw = &transformer.content[cursor..end];
                    if !raw.trim().is_empty() {
                        items.push(transform_statement(transformer, raw, cursor, scope));
                    }
                }
                cursor = end;
            }
        }
    }
    Ok(items)
}

fn is_build_directive_statement(raw: &str) -> bool {
    let trimmed = trim_leading_css_trivia(raw);
    directive_body(trimmed, "@plugin").is_some()
        || directive_body(trimmed, "@source").is_some()
        || directive_body(trimmed, "@reference").is_some()
}

fn transform_statement(
    transformer: &mut Transformer<'_>,
    raw: &str,
    offset: usize,
    scope: ScopeKind,
) -> BodyItem {
    if matches!(scope, ScopeKind::Root) && is_build_directive_statement(raw) {
        return BodyItem::Statement(raw[..leading_css_trivia_end(raw)].to_owned());
    }
    if !is_apply_statement(raw) {
        return BodyItem::Statement(raw.to_owned());
    }

    let can_apply =
        matches!(scope, ScopeKind::DeclarationBlock { allow_apply: true, nested_style: false });
    if !can_apply {
        let code = if matches!(scope, ScopeKind::DeclarationBlock { nested_style: true, .. }) {
            "apply.unsupported"
        } else {
            "apply.invalid-context"
        };
        transformer.diagnostics.push(stylesheet_diagnostic(
            code,
            "@apply is only supported directly inside a CSS style rule",
            transformer.source.clone(),
            span_for_range(offset, offset.saturating_add(raw.len())),
            Some("move @apply into a non-nested style rule"),
        ));
        return BodyItem::Statement(raw.to_owned());
    }

    let parsed = match parse_apply_candidates(raw, offset) {
        Ok(parsed) => parsed,
        Err(error) => {
            transformer.diagnostics.push(stylesheet_diagnostic(
                "apply.invalid-syntax",
                error.to_string(),
                transformer.source.clone(),
                span_for_offset(transformer.content, error.offset()),
                Some("separate utility candidates with whitespace and balance arbitrary values"),
            ));
            return BodyItem::Statement(raw.to_owned());
        }
    };
    if parsed.candidates.is_empty() {
        transformer.diagnostics.push(stylesheet_diagnostic(
            "apply.invalid-syntax",
            "@apply requires at least one utility candidate",
            transformer.source.clone(),
            span_for_range(offset, offset.saturating_add(raw.len())),
            Some("add one or more registered utility candidates"),
        ));
        return BodyItem::Statement(raw.to_owned());
    }

    // The containing selector is supplied by the style-node transform below. The parser first
    // stores directives as statements; this branch is replaced by transform_style_body.
    BodyItem::Statement(raw.to_owned())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedApply {
    candidates: Vec<ApplyCandidate>,
    important: bool,
}

fn parse_apply_candidates(raw: &str, offset: usize) -> Result<ParsedApply, ParseFailure> {
    let Some(keyword_start) = find_apply_keyword(raw) else {
        return Err(ParseFailure::new(offset, "invalid @apply directive"));
    };
    let content_start = keyword_start + "@apply".len();
    let content_end = raw.strip_suffix(';').map_or(raw.len(), str::len);
    let body = &raw[content_start..content_end];
    let mut tokens = split_apply_tokens(body, offset + content_start)?;
    let important =
        tokens.last().is_some_and(|candidate| candidate.raw().eq_ignore_ascii_case("!important"));
    if important {
        tokens.pop();
    }
    if tokens.iter().any(|candidate| candidate.raw().eq_ignore_ascii_case("!important")) {
        return Err(ParseFailure::new(
            offset + content_start,
            "`!important` is only supported at the end of an @apply directive",
        ));
    }
    Ok(ParsedApply { candidates: tokens, important })
}

fn split_apply_tokens(body: &str, offset: usize) -> Result<Vec<ApplyCandidate>, ParseFailure> {
    let mut candidates = Vec::new();
    let mut cursor = 0;
    while cursor < body.len() {
        cursor = skip_trivia(body, cursor)?;
        if cursor >= body.len() {
            break;
        }
        let start = cursor;
        let mut square = 0_u32;
        let mut parentheses = 0_u32;
        let mut quote = None;
        let mut escaped = false;
        while cursor < body.len() {
            let character =
                body[cursor..].chars().next().expect("cursor is always a UTF-8 boundary");
            let width = character.len_utf8();
            if escaped {
                escaped = false;
                cursor += width;
                continue;
            }
            if character == '\\' {
                escaped = true;
                cursor += width;
                continue;
            }
            if let Some(quote_character) = quote {
                if character == quote_character {
                    quote = None;
                }
                cursor += width;
                continue;
            }
            if character == '\'' || character == '"' {
                quote = Some(character);
                cursor += width;
                continue;
            }
            if body[cursor..].starts_with("/*") {
                if square == 0 && parentheses == 0 {
                    break;
                }
                let Some(end) = body[cursor + 2..].find("*/") else {
                    return Err(ParseFailure::new(offset + cursor, "unterminated CSS comment"));
                };
                cursor += end + 4;
                continue;
            }
            match character {
                '[' => square = square.saturating_add(1),
                ']' => {
                    if square == 0 {
                        return Err(ParseFailure::new(offset + cursor, "unmatched `]` in @apply"));
                    }
                    square -= 1;
                }
                '(' => parentheses = parentheses.saturating_add(1),
                ')' => {
                    if parentheses == 0 {
                        return Err(ParseFailure::new(offset + cursor, "unmatched `)` in @apply"));
                    }
                    parentheses -= 1;
                }
                character if character.is_whitespace() && square == 0 && parentheses == 0 => break,
                _ => {}
            }
            cursor += width;
        }
        if quote.is_some() || square != 0 || parentheses != 0 {
            return Err(ParseFailure::new(offset + start, "unbalanced value in @apply"));
        }
        if start == cursor {
            return Err(ParseFailure::new(offset + cursor, "empty @apply candidate"));
        }
        let raw = &body[start..cursor];
        let start_u32 = u32::try_from(offset + start)
            .map_err(|_| ParseFailure::new(offset + start, "stylesheet source is too large"))?;
        let end_u32 = u32::try_from(offset + cursor)
            .map_err(|_| ParseFailure::new(offset + cursor, "stylesheet source is too large"))?;
        let span = Span::new(start_u32, end_u32)
            .ok_or_else(|| ParseFailure::new(offset + start, "invalid @apply source span"))?;
        candidates.push(ApplyCandidate::new(raw, span));
    }
    Ok(candidates)
}

fn skip_trivia(input: &str, mut cursor: usize) -> Result<usize, ParseFailure> {
    loop {
        while cursor < input.len()
            && input[cursor..].chars().next().is_some_and(char::is_whitespace)
        {
            cursor += input[cursor..].chars().next().map_or(1, char::len_utf8);
        }
        if !input[cursor..].starts_with("/*") {
            return Ok(cursor);
        }
        let Some(end) = input[cursor + 2..].find("*/") else {
            return Err(ParseFailure::new(cursor, "unterminated CSS comment"));
        };
        cursor += end + 4;
    }
}

fn find_apply_keyword(raw: &str) -> Option<usize> {
    let trimmed_start = leading_css_trivia_end(raw);
    directive_body(&raw[trimmed_start..], "@apply").map(|_| trimmed_start)
}

fn trim_leading_css_trivia(input: &str) -> &str {
    &input[leading_css_trivia_end(input)..]
}

fn leading_css_trivia_end(input: &str) -> usize {
    let mut cursor = 0;
    loop {
        while cursor < input.len() {
            let character = input[cursor..].chars().next().expect("cursor is a UTF-8 boundary");
            if !character.is_whitespace() {
                break;
            }
            cursor += character.len_utf8();
        }
        if !input[cursor..].starts_with("/*") {
            return cursor;
        }
        let Some(end) = input[cursor + 2..].find("*/") else {
            return cursor;
        };
        cursor += end + 4;
    }
}

fn split_block_prelude(raw: &str) -> (String, String) {
    let leading_end = leading_css_trivia_end(raw);
    (raw[..leading_end].to_owned(), raw[leading_end..].trim().to_owned())
}

fn is_apply_statement(raw: &str) -> bool {
    find_apply_keyword(raw).is_some()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Boundary {
    Semicolon { end: usize },
    Block { open: usize, close: usize },
    End,
}

fn next_boundary(input: &str, start: usize, end: usize) -> Result<Boundary, ParseFailure> {
    let mut cursor = start;
    let mut parentheses = 0_u32;
    let mut square = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    while cursor < end {
        let character = input[cursor..].chars().next().expect("cursor is always a UTF-8 boundary");
        let width = character.len_utf8();
        if escaped {
            escaped = false;
            cursor += width;
            continue;
        }
        if character == '\\' {
            escaped = true;
            cursor += width;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            cursor += width;
            continue;
        }
        if input[cursor..].starts_with("/*") {
            let Some(comment_end) = input[cursor + 2..end].find("*/") else {
                return Err(ParseFailure::new(cursor, "unterminated CSS comment"));
            };
            cursor += comment_end + 4;
            continue;
        }
        if character == '\'' || character == '"' {
            quote = Some(character);
            cursor += width;
            continue;
        }
        match character {
            '(' => parentheses = parentheses.saturating_add(1),
            ')' if parentheses > 0 => parentheses -= 1,
            ']' if square == 0 => {
                return Err(ParseFailure::new(cursor, "unmatched `]` in CSS"));
            }
            ']' => square -= 1,
            '[' => square = square.saturating_add(1),
            ';' if parentheses == 0 && square == 0 => {
                return Ok(Boundary::Semicolon { end: cursor + width });
            }
            '{' if parentheses == 0 && square == 0 => {
                let close = matching_brace(input, cursor, end)?;
                return Ok(Boundary::Block { open: cursor, close });
            }
            '}' if parentheses == 0 && square == 0 => return Ok(Boundary::End),
            _ => {}
        }
        cursor += width;
    }
    if quote.is_some() {
        return Err(ParseFailure::new(start, "unterminated CSS string"));
    }
    if parentheses != 0 || square != 0 {
        return Err(ParseFailure::new(start, "unbalanced CSS function or bracket"));
    }
    Ok(Boundary::End)
}

// Check the whole block during the first iterative scan, before descending into
// any body. This bounds the parse, transform, serialization and drop stacks alike.
const MAX_BLOCK_DEPTH: u32 = 32;

fn matching_brace(input: &str, open: usize, end: usize) -> Result<usize, ParseFailure> {
    let mut cursor = open + 1;
    let mut depth = 1_u32;
    let mut parentheses = 0_u32;
    let mut square = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    while cursor < end {
        let character = input[cursor..].chars().next().expect("cursor is always a UTF-8 boundary");
        let width = character.len_utf8();
        if escaped {
            escaped = false;
            cursor += width;
            continue;
        }
        if character == '\\' {
            escaped = true;
            cursor += width;
            continue;
        }
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            cursor += width;
            continue;
        }
        if input[cursor..].starts_with("/*") {
            let Some(comment_end) = input[cursor + 2..end].find("*/") else {
                return Err(ParseFailure::new(cursor, "unterminated CSS comment"));
            };
            cursor += comment_end + 4;
            continue;
        }
        if character == '\'' || character == '"' {
            quote = Some(character);
            cursor += width;
            continue;
        }
        match character {
            '(' => parentheses = parentheses.saturating_add(1),
            ')' if parentheses > 0 => parentheses -= 1,
            '[' => square = square.saturating_add(1),
            ']' if square > 0 => square -= 1,
            '{' if parentheses == 0 && square == 0 => {
                if depth >= MAX_BLOCK_DEPTH {
                    return Err(ParseFailure::new(cursor, "CSS block nesting limit exceeded"));
                }
                depth += 1;
            }
            '}' if parentheses == 0 && square == 0 => {
                depth -= 1;
                if depth == 0 {
                    return Ok(cursor);
                }
            }
            _ => {}
        }
        cursor += width;
    }
    Err(ParseFailure::new(open, "unterminated CSS block"))
}

fn is_declaration_at_rule(prelude: &str) -> bool {
    let name = prelude
        .trim_start_matches('@')
        .split(|character: char| character.is_whitespace() || character == '(')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(name.as_str(), "font-face" | "page" | "property" | "counter-style" | "viewport")
}

fn is_keyframes_at_rule(prelude: &str) -> bool {
    is_keyframes_name(keyframes_rule_name(prelude))
}

fn is_keyframes_name(name: &str) -> bool {
    ["keyframes", "-webkit-keyframes", "-moz-keyframes"]
        .iter()
        .any(|expected| name.eq_ignore_ascii_case(expected))
}

fn validate_css_tokens(content: &str) -> Result<(), ParseFailure> {
    let mut input = ParserInput::new(content);
    let mut parser = Parser::new(&mut input);
    validate_block(&mut parser, 0)
}

// cssparser's expect_no_error_token recurses without a depth budget and
// accepts EOF as an implicit close. Require explicit closing delimiters.
fn validate_block(parser: &mut Parser<'_, '_>, depth: u32) -> Result<(), ParseFailure> {
    loop {
        let start = parser.position().byte_index();
        match parser.next_including_whitespace_and_comments() {
            Ok(
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock,
            ) => {
                if depth >= MAX_BLOCK_DEPTH {
                    return Err(ParseFailure::new(start, "CSS block nesting limit exceeded"));
                }
                let end = parser
                    .parse_nested_block(|nested| {
                        validate_block(nested, depth + 1)
                            .map_err(|error| nested.new_custom_error(error))?;
                        Ok(nested.position())
                    })
                    .map_err(|error| match error.kind {
                        cssparser::ParseErrorKind::Custom(failure) => failure,
                        cssparser::ParseErrorKind::Basic(_) => {
                            ParseFailure::new(start, "invalid CSS block")
                        }
                    })?;
                if parser.position() == end {
                    return Err(ParseFailure::new(start, "unterminated CSS block"));
                }
            }
            Ok(token) if token.is_parse_error() => {
                return Err(ParseFailure::new(start, "invalid CSS token"))
            }
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
    }
}

fn transform_style_body(
    transformer: &mut Transformer<'_>,
    selector: &str,
    body_start: usize,
    body_end: usize,
    allow_apply: bool,
) -> Result<(Body, Vec<CssRule>), ParseFailure> {
    let cleaned_selector;
    let selector = if selector.contains("/*") {
        cleaned_selector = css_without_comments(selector);
        cleaned_selector.trim()
    } else {
        selector
    };
    let mut items = Vec::new();
    let mut generated = Vec::new();
    let mut cursor = body_start;
    while cursor < body_end {
        let boundary = next_boundary(transformer.content, cursor, body_end)?;
        match boundary {
            Boundary::Semicolon { end: item_end } => {
                let raw = &transformer.content[cursor..item_end];
                if is_apply_statement(raw) && allow_apply {
                    let leading_end = leading_css_trivia_end(raw);
                    let leading = &raw[..leading_end];
                    let parsed = parse_apply_candidates(raw, cursor)?;
                    if parsed.candidates.is_empty() {
                        transformer.diagnostics.push(stylesheet_diagnostic(
                            "apply.invalid-syntax",
                            "@apply requires at least one utility candidate",
                            transformer.source.clone(),
                            span_for_range(cursor, item_end),
                            Some("add one or more registered utility candidates"),
                        ));
                        items.push(BodyItem::Statement(raw.to_owned()));
                    } else {
                        if !leading.trim().is_empty() {
                            items.push(BodyItem::Statement(leading.to_owned()));
                        }
                        let has_custom = parsed.candidates.iter().any(|candidate| {
                            transformer
                                .custom_classes
                                .contains_key(custom_class_base(candidate.raw()))
                        });
                        if has_custom && parsed.important {
                            transformer.diagnostics.push(stylesheet_diagnostic(
                                "apply.unsupported-important-custom",
                                "@apply with `!important` cannot include custom classes",
                                transformer.source.clone(),
                                span_for_range(cursor, item_end),
                                Some("remove `!important` or replace the custom class with utilities"),
                            ));
                            items.push(BodyItem::Statement(raw.to_owned()));
                        } else if has_custom {
                            expand_candidates_with_customs(
                                transformer,
                                selector,
                                &parsed.candidates,
                                (false, false),
                                (cursor, item_end),
                                &mut items,
                                &mut generated,
                            );
                        } else {
                            let (declarations, rules) = compose_apply_batch(
                                transformer,
                                selector,
                                &parsed.candidates,
                                parsed.important,
                            );
                            generated.extend(rules);
                            items.push(BodyItem::Apply {
                                declarations,
                                candidates: parsed.candidates.clone(),
                                important: parsed.important,
                            });
                        }
                    }
                } else if is_apply_statement(raw) {
                    transformer.diagnostics.push(stylesheet_diagnostic(
                        if allow_apply { "apply.invalid-context" } else { "apply.unsupported" },
                        "@apply is only supported directly inside a non-nested style rule",
                        transformer.source.clone(),
                        span_for_range(cursor, item_end),
                        Some("move @apply into a supported style rule"),
                    ));
                    items.push(BodyItem::Statement(raw.to_owned()));
                } else {
                    items.push(BodyItem::Statement(raw.to_owned()));
                }
                cursor = item_end;
            }
            Boundary::Block { open, close } => {
                let (leading, prelude) = split_block_prelude(&transformer.content[cursor..open]);
                if prelude.is_empty() {
                    return Err(ParseFailure::new(open, "nested CSS block is missing a prelude"));
                }
                if !leading.trim().is_empty() {
                    items.push(BodyItem::Statement(leading));
                }
                let nested = if prelude.starts_with('@') && !is_declaration_at_rule(&prelude) {
                    Node::Block {
                        prelude,
                        body: Body::Nodes(parse_nodes(
                            transformer,
                            open + 1,
                            close,
                            ScopeKind::DeclarationBlock { allow_apply: false, nested_style: true },
                        )?),
                        generated: Vec::new(),
                    }
                } else {
                    let (body, generated) =
                        transform_style_body(transformer, selector, open + 1, close, false)?;
                    Node::Block { prelude, body, generated }
                };
                items.push(BodyItem::Nested(nested));
                cursor = close + 1;
            }
            Boundary::End => {
                if cursor < body_end && !transformer.content[cursor..body_end].trim().is_empty() {
                    let raw = &transformer.content[cursor..body_end];
                    if is_apply_statement(raw) {
                        transformer.diagnostics.push(stylesheet_diagnostic(
                            "apply.invalid-syntax",
                            "@apply must end with a semicolon",
                            transformer.source.clone(),
                            span_for_range(cursor, body_end),
                            Some("terminate the @apply directive with `;`"),
                        ));
                    }
                    items.push(BodyItem::Statement(raw.to_owned()));
                }
                cursor = body_end;
            }
        }
    }
    Ok((Body::Items(items), generated))
}

fn compose_apply_batch(
    transformer: &mut Transformer<'_>,
    selector: &str,
    candidates: &[ApplyCandidate],
    important: bool,
) -> (Vec<CssDeclaration>, Vec<CssRule>) {
    let output = transformer.compiler.compose(CompositionInput {
        source: &transformer.source,
        selector,
        candidates,
    });
    transformer.uses_filter_custom_properties |= output.uses_filter_custom_properties;
    transformer.uses_transform_custom_properties |= output.uses_transform_custom_properties;
    transformer.uses_ring_custom_properties |= output.uses_ring_custom_properties;
    transformer.uses_mask_custom_properties |= output.uses_mask_custom_properties;
    transformer.uses_contain_custom_properties |= output.uses_contain_custom_properties;
    transformer.uses_reverse_custom_properties |= output.uses_reverse_custom_properties;
    transformer.diagnostics.extend(output.diagnostics);
    let mut declarations = Vec::new();
    let mut generated = Vec::new();
    for rule in output.rules {
        let is_keyframes =
            rule.at_rule_name().is_some_and(|name| name.eq_ignore_ascii_case("keyframes"));
        let rule = if important && !is_keyframes { rule.with_important(true) } else { rule };
        if rule.selector() == Some(selector) {
            if let Some(rule_declarations) = rule.declarations() {
                declarations.extend(rule_declarations.iter().cloned());
            }
        } else {
            generated.push(rule);
        }
    }
    (declarations, generated)
}

/// Splits a composition candidate into its base name, ignoring variant prefixes.
fn custom_class_base(raw: &str) -> &str {
    split_variant_segments(raw).last().copied().unwrap_or(raw)
}

fn variant_prefixes(raw: &str) -> Vec<&str> {
    let segments = split_variant_segments(raw);
    let count = segments.len().saturating_sub(1);
    segments.into_iter().take(count).collect()
}

/// Splits a candidate at top-level colons, ignoring separators inside brackets or strings.
fn split_variant_segments(raw: &str) -> Vec<&str> {
    let bytes = raw.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'[' | b'(' => depth = depth.saturating_add(1),
            b']' | b')' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => {
                segments.push(&raw[start..index]);
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    segments.push(&raw[start..]);
    segments
}

/// Converts a raw custom-class statement into a typed declaration when possible.
fn statement_as_declaration(raw: &str) -> Option<CssDeclaration> {
    let cleaned = css_without_comments(raw);
    let trimmed = cleaned.trim().trim_end_matches(';').trim();
    let (property, value) = trimmed.split_once(':')?;
    let property = property.trim();
    if !valid_declaration_property(property) {
        return None;
    }
    let mut value = value.trim().to_owned();
    let mut important = false;
    let lowered = value.to_ascii_lowercase();
    for suffix in ["!important", "! important"] {
        if lowered.ends_with(suffix) {
            value = value[..value.len() - suffix.len()].trim_end().to_owned();
            important = true;
            break;
        }
    }
    if value.is_empty() {
        return None;
    }
    Some(CssDeclaration::new(property, value).with_important(important))
}

fn valid_declaration_property(property: &str) -> bool {
    fn identifier_character(character: char) -> bool {
        character.is_ascii_alphabetic()
            || character == '_'
            || (!character.is_ascii() && !character.is_control())
    }

    let custom = property.starts_with("--");
    let property =
        property.strip_prefix("--").or_else(|| property.strip_prefix('-')).unwrap_or(property);
    let mut chars = property.chars().peekable();
    let mut first = true;
    while let Some(character) = chars.next() {
        if character == '\\' {
            let Some(next) = chars.next() else { return false };
            if next.is_control() {
                return false;
            }
            if next.is_ascii_hexdigit() {
                for _ in 0..5 {
                    if !chars.peek().is_some_and(char::is_ascii_hexdigit) {
                        break;
                    }
                    chars.next();
                }
                if chars.peek().is_some_and(char::is_ascii_whitespace) {
                    chars.next();
                }
            }
        } else if !(identifier_character(character)
            || ((!first || custom) && (character.is_ascii_digit() || character == '-')))
        {
            return false;
        }
        first = false;
    }
    !first
}

/// Expands a variant-prefixed custom class through the compiler's variant machinery so
/// chained variants and mixed directives compose exactly like utility candidates.
#[allow(clippy::too_many_arguments)]
/// Counts declarations inside rules, descending into at-rule children. Keyframes at-rules are
/// excluded: re-composition never re-emits them, so they must not inflate the expansion cost.
fn count_rule_declarations(rules: &[CssRule]) -> usize {
    rules
        .iter()
        .filter(|rule| !rule.at_rule_name().is_some_and(is_keyframes_name))
        .map(|rule| {
            rule.declarations().map_or(0, <[_]>::len)
                + rule.children().map_or(0, count_rule_declarations)
        })
        .sum()
}

/// Whether a raw statement carries declaration content: comments and stray semicolons do not
/// count. Shared by eligibility, composability, and variant expansion so they agree exactly.
fn is_meaningful_statement(raw: &str) -> bool {
    !css_without_comments(raw).trim().trim_end_matches(';').trim().is_empty()
}

/// Whether a custom class body holds anything re-composable: a real authored declaration or
/// an apply item. Comment-only statements do not count, so a class registered only for its
/// generated rules cannot evade the transitive-generated diagnostic through trivia.
fn has_composable_content(items: &[BodyItem]) -> bool {
    items.iter().any(|item| match item {
        BodyItem::Apply { .. } => true,
        BodyItem::Statement(raw) => is_meaningful_statement(raw),
        BodyItem::Nested(_) => false,
    })
}

/// Expands apply candidates against `selector`, composing utility batches through the compiler
/// and recursively re-composing custom-class references from their original candidates.
/// Re-composition is correct by construction: variant, arbitrary-variant, and keyframe output
/// is regenerated against the applying selector instead of textually rewritten.
fn expand_candidates_with_customs(
    transformer: &mut Transformer<'_>,
    selector: &str,
    candidates: &[ApplyCandidate],
    // `(important, recomposing)`: recomposing is true while re-composing a custom class's
    // stored candidates — keyframes are dropped (already emitted by the definition) and the
    // custom lookup is skipped (resolution was frozen at the class's definition point).
    mode: (bool, bool),
    span: (usize, usize),
    items: &mut Vec<BodyItem>,
    generated: &mut Vec<CssRule>,
) {
    let (important, recomposing) = mode;
    let (cursor, item_end) = span;
    let mut batch: Vec<ApplyCandidate> = Vec::new();
    for candidate in candidates {
        // Candidates stored inside a class body were already resolved against the custom
        // classes visible at that class's definition point: custom references never survive
        // into stored items because they are expanded inline there. Re-running the lookup
        // during re-composition would let a homonymous class defined *after* the recipe
        // hijack a utility the recipe already resolved.
        let definition = if recomposing {
            None
        } else {
            transformer.custom_classes.get(custom_class_base(candidate.raw())).cloned()
        };
        if definition.is_none() {
            batch.push(candidate.clone());
            continue;
        }
        if let Some(definition) = definition {
            if !batch.is_empty() {
                let (declarations, rules) =
                    compose_apply_batch(transformer, selector, &batch, important);
                push_rules_dropping_keyframes(generated, rules, recomposing);
                items.push(BodyItem::Apply { declarations, candidates: batch.clone(), important });
                batch.clear();
            }
            let candidate_count = definition
                .items
                .iter()
                .map(|item| match item {
                    BodyItem::Apply { candidates, .. } => candidates.len(),
                    _ => 0,
                })
                .sum::<usize>();
            // Charge at least one per re-composed candidate as well as per emitted
            // declaration: recompilation itself costs compiler work even when a group
            // produces no declarations.
            let cost = definition.expansion_size.max(candidate_count).max(1);
            if cost > transformer.expansion_budget {
                transformer.diagnostics.push(stylesheet_diagnostic(
                    "apply.expansion-limit",
                    "custom class composition exceeded the expansion limit",
                    transformer.source.clone(),
                    span_for_range(cursor, item_end),
                    Some("reduce chained or repeated custom class references"),
                ));
            } else {
                transformer.expansion_budget -= cost;
                if definition.lossy {
                    transformer.diagnostics.push(stylesheet_diagnostic(
                        "apply.unsupported-transitive-generated",
                        format!(
                            "custom class `{raw}` has styles from variant-applied authored declarations that cannot re-compose",
                            raw = candidate.raw()
                        ),
                        transformer.source.clone(),
                        span_for_range(cursor, item_end),
                        Some("apply the original class or inline the utilities instead"),
                    ));
                    continue;
                }
                if variant_prefixes(candidate.raw()).is_empty() {
                    if !has_composable_content(&definition.items) {
                        // The class was registered only because its expansion produced
                        // generated rules (for example it is itself the result of a
                        // variant-prefixed application): nothing re-composable survives in
                        // its body, so applying it further would silently drop its styles.
                        transformer.diagnostics.push(stylesheet_diagnostic(
                            "apply.unsupported-transitive-generated",
                            format!(
                                "custom class `{raw}` has no composable declarations: its styles come from generated rules that cannot re-target",
                                raw = candidate.raw()
                            ),
                            transformer.source.clone(),
                            span_for_range(cursor, item_end),
                            Some("apply the original class or inline the utilities instead"),
                        ));
                        continue;
                    }
                    for item in &definition.items {
                        match item {
                            BodyItem::Statement(_) => items.push(item.clone()),
                            BodyItem::Nested(_) => {}
                            BodyItem::Apply {
                                candidates: group,
                                important: group_important,
                                ..
                            } => {
                                expand_candidates_with_customs(
                                    transformer,
                                    selector,
                                    group,
                                    (*group_important, true),
                                    span,
                                    items,
                                    generated,
                                );
                            }
                        }
                    }
                } else {
                    expand_variant_custom(
                        transformer,
                        selector,
                        candidate.raw(),
                        &definition.items,
                        span,
                        items,
                        generated,
                    );
                }
            }
        }
    }
    if !batch.is_empty() {
        let (declarations, rules) = compose_apply_batch(transformer, selector, &batch, important);
        push_rules_dropping_keyframes(generated, rules, recomposing);
        items.push(BodyItem::Apply { declarations, candidates: batch, important });
    }
}

/// Appends composed rules, optionally dropping keyframes at-rules: keyframes are keyed on the
/// animation name rather than the class subject, and the defining class's own expansion in the
/// same stylesheet already emitted them, so re-composed copies only duplicate output and can
/// override an author redefinition that appeared between definition and use.
fn push_rules_dropping_keyframes(
    generated: &mut Vec<CssRule>,
    rules: Vec<CssRule>,
    drop_keyframes: bool,
) {
    for rule in rules {
        if drop_keyframes {
            if let Some(rule) = drop_keyframes_rule(rule) {
                generated.push(rule);
            }
        } else {
            generated.push(rule);
        }
    }
}

/// Drops keyframes at-rules at any depth: they are keyed on the animation name, and the
/// defining class's own expansion already emitted them in the same stylesheet, so copies
/// only duplicate output. At-rule children are rebuilt without their keyframes descendants,
/// mirroring the keyframes exclusion in expansion-size accounting.
fn drop_keyframes_rule(rule: CssRule) -> Option<CssRule> {
    if rule.at_rule_name().is_some_and(is_keyframes_name) {
        return None;
    }
    Some(rule.filter_map_children(drop_keyframes_rule))
}

fn expand_variant_custom(
    transformer: &mut Transformer<'_>,
    selector: &str,
    raw: &str,
    custom_items: &[BodyItem],
    span: (usize, usize),
    items: &mut Vec<BodyItem>,
    generated: &mut Vec<CssRule>,
) {
    let (cursor, item_end) = span;
    if !has_composable_content(custom_items) {
        transformer.diagnostics.push(stylesheet_diagnostic(
            "apply.unsupported-transitive-generated",
            format!(
                "custom class `{raw}` has no composable declarations: its styles come from generated rules that cannot re-target"
            ),
            transformer.source.clone(),
            span_for_range(cursor, item_end),
            Some("apply the original class or inline the utilities instead"),
        ));
        return;
    }
    // Apply groups re-compose correctly under variant prefixes: each stored candidate is
    // prefixed with the outer variants and recompiled against the target selector, so a
    // composite class (`focus:btn` where `btn` itself uses `hover:`) composes with chained
    // variant semantics instead of being rejected.
    let parsed = match windrust_syntax::parse(raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            transformer.diagnostics.push(stylesheet_diagnostic(
                "apply.invalid-syntax",
                format!("invalid @apply candidate `{raw}`: {error}"),
                transformer.source.clone(),
                span_for_range(cursor, item_end),
                None,
            ));
            return;
        }
    };
    let emit_authored = |declarations: Vec<CssDeclaration>,
                         generated: &mut Vec<CssRule>,
                         transformer: &mut Transformer<'_>| {
        if declarations.is_empty() {
            return;
        }
        match transformer.compiler.compose_authored_declarations(
            &parsed,
            selector,
            declarations,
            transformer.source.clone(),
            span_for_range(cursor, item_end),
        ) {
            Ok(rule) => generated.push(rule),
            Err(error) => transformer.diagnostics.push(error),
        }
    };
    let prefixes = variant_prefixes(raw);
    let prefix = prefixes.join(":");
    let mut declarations = Vec::new();
    let mut skipped_statements = false;
    for item in custom_items {
        match item {
            BodyItem::Apply { candidates, important, .. } => {
                emit_authored(std::mem::take(&mut declarations), generated, transformer);
                let prefixed = candidates
                    .iter()
                    .map(|candidate| {
                        ApplyCandidate::new(
                            format!("{prefix}:{}", candidate.raw()),
                            candidate.span(),
                        )
                    })
                    .collect::<Vec<_>>();
                expand_candidates_with_customs(
                    transformer,
                    selector,
                    &prefixed,
                    (*important, true),
                    span,
                    items,
                    generated,
                );
            }
            BodyItem::Statement(statement) => {
                if !is_meaningful_statement(statement) {
                    continue;
                }
                transformer.variant_authored_loss = true;
                match statement_as_declaration(statement) {
                    Some(declaration) => declarations.push(declaration),
                    None => skipped_statements = true,
                }
            }
            BodyItem::Nested(_) => skipped_statements = true,
        }
    }
    if skipped_statements {
        transformer.diagnostics.push(stylesheet_diagnostic(
            "apply.unsupported-custom-declaration",
            format!("custom class `{raw}` contains statements that cannot compose with variants"),
            transformer.source.clone(),
            span_for_range(cursor, item_end),
            Some("use plain declarations inside composable custom classes"),
        ));
    }
    emit_authored(declarations, generated, transformer);
}

fn css_without_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    let mut quote = None;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if let Some(quote_byte) = quote {
            output.push(byte);
            if byte == b'\\' {
                if let Some(next) = bytes.get(cursor + 1) {
                    output.push(*next);
                }
                cursor += 2;
                continue;
            }
            if byte == quote_byte {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        match byte {
            b'\'' | b'"' => {
                quote = Some(byte);
                output.push(byte);
                cursor += 1;
            }
            b'/' if bytes.get(cursor + 1) == Some(&b'*') => {
                let Some(end) = text.get(cursor + 2..).and_then(|rest| rest.find("*/")) else {
                    output.push(b' ');
                    break;
                };
                // CSS comments are token separators: dropping them entirely would merge
                // adjacent tokens (`dark/**/i` must not become `darki`).
                output.push(b' ');
                cursor += end + 4;
            }
            _ => {
                output.push(byte);
                cursor += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn simple_class_name(selector: &str) -> Option<String> {
    let cleaned = css_without_comments(selector);
    let name = cleaned.trim().strip_prefix('.')?;
    let valid = !name.is_empty()
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte >= 0x80 || matches!(byte, b'-' | b'_')
        });
    valid.then(|| name.to_owned())
}

fn eligible_custom_items(body: &Body) -> Option<(&[BodyItem], bool)> {
    let Body::Items(items) = body else {
        return None;
    };
    let mut has_declarations = false;
    for item in items {
        match item {
            BodyItem::Nested(_) => return None,
            BodyItem::Apply { declarations, .. } => {
                has_declarations |= !declarations.is_empty();
            }
            BodyItem::Statement(raw) => {
                has_declarations |= is_meaningful_statement(raw);
            }
        }
    }
    Some((items.as_slice(), has_declarations))
}

fn is_conditional_at_rule(prelude: &str) -> bool {
    let name = prelude
        .trim_start_matches('@')
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '-')
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "media"
            | "supports"
            | "container"
            | "scope"
            | "document"
            | "-moz-document"
            | "when"
            | "else"
            | "starting-style"
    )
}

fn serialize_nodes(
    nodes: &[Node],
    mode: CssSerializationMode,
    indent: usize,
    context: &mut CssSerializationContext,
) -> String {
    let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
    nodes
        .iter()
        .map(|node| serialize_node(node, mode, indent, context))
        .filter(|node| !node.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

// Generated animations are fallbacks. Inspect all top-level definitions before
// serialization so their position relative to @apply does not affect precedence.
fn authored_keyframes(nodes: &[Node]) -> std::collections::BTreeSet<String> {
    nodes
        .iter()
        .filter_map(|node| {
            let Node::Block { prelude, .. } = node else { return None };
            let prelude = prelude.trim_start().strip_prefix('@')?;
            let rule = keyframes_rule_name(prelude);
            if !rule.eq_ignore_ascii_case("keyframes") {
                return None;
            }
            keyframes_animation_name(&prelude[rule.len()..]).map(|(name, _)| name)
        })
        .collect()
}

// A conditional definition must win when its condition matches, but omitting the
// fallback altogether would leave users outside that condition without an animation.
// Place affected global fallbacks before the first block, after leading directives.
fn place_conditional_keyframe_fallbacks(
    document: &mut [Node],
) -> std::collections::BTreeSet<String> {
    let local_names = authored_keyframes(document);
    let mut nested_names = std::collections::BTreeSet::new();
    let mut first_block = None;
    for (index, node) in document.iter_mut().enumerate() {
        let Node::Block { prelude, body, .. } = node else { continue };
        first_block.get_or_insert(index);
        let name = keyframes_rule_name(prelude);
        if (name.eq_ignore_ascii_case("media") || name.eq_ignore_ascii_case("supports"))
            && prelude.starts_with('@')
        {
            if let Body::Nodes(children) = body {
                let mut names = place_conditional_keyframe_fallbacks(children);
                if names.len() > nested_names.len() {
                    std::mem::swap(&mut nested_names, &mut names);
                }
                nested_names.extend(names);
            }
        }
    }
    if !nested_names.is_empty() || !local_names.is_empty() {
        let mut fallbacks = std::collections::BTreeMap::new();
        for node in document.iter_mut() {
            let Node::Block { generated, .. } = node else { continue };
            for rule in generated.extract_if(.., |rule| {
                rule.at_rule_name() == Some("keyframes")
                    && rule.prelude().is_some_and(|name| {
                        local_names.contains(name) || nested_names.contains(name)
                    })
            }) {
                if let Some(name) = rule.prelude().filter(|name| !local_names.contains(*name)) {
                    fallbacks.entry(name.to_owned()).or_insert(rule);
                }
            }
        }
        if let Some(Node::Block { generated, .. }) =
            first_block.and_then(|index| document.get_mut(index))
        {
            generated.extend(fallbacks.into_values());
        }
    }
    nested_names.extend(local_names);
    nested_names
}

struct CssSerializationContext {
    authored_keyframes: std::collections::BTreeSet<String>,
    mode: CssSerializationMode,
    scope: Option<String>,
    keyframes_depth: u32,
    style_depth: u32,
}

fn serialize_node(
    node: &Node,
    mode: CssSerializationMode,
    indent: usize,
    context: &mut CssSerializationContext,
) -> String {
    match node {
        Node::Statement(raw) => canonical_statement(raw, mode, indent),
        Node::Block { prelude, body, generated } => {
            let at_rule = prelude.trim_start().starts_with('@');
            let keyframes = at_rule && is_keyframes_at_rule(prelude.trim_start());
            if keyframes {
                context.keyframes_depth += 1;
            }
            if !at_rule && context.scope.is_some() {
                context.style_depth += 1;
            }
            let body_css = match body {
                Body::Nodes(nodes) => serialize_nodes(nodes, mode, indent + 2, context),
                Body::Items(items) => serialize_items(items, mode, indent + 2, context),
            };
            if keyframes {
                context.keyframes_depth -= 1;
            }
            if !at_rule && context.scope.is_some() {
                context.style_depth -= 1;
            }
            let scoped_prelude = if prelude.trim_start().starts_with('@')
                || context.scope.is_none()
                || context.keyframes_depth > 0
                || context.style_depth > 0
            {
                prelude.trim().to_owned()
            } else {
                windrust_css_ir::scope_selector_list(
                    context.scope.as_deref().unwrap_or_default(),
                    prelude.trim(),
                )
            };
            let prefix = if mode == CssSerializationMode::Pretty {
                format!("{}{}", indentation(indent), scoped_prelude)
            } else {
                scoped_prelude
            };
            let mut output = if mode == CssSerializationMode::Pretty {
                if body_css.is_empty() {
                    format!("{prefix} {{}}")
                } else {
                    format!("{prefix} {{\n{body_css}\n{}}}", indentation(indent))
                }
            } else {
                format!("{prefix}{{{body_css}}}")
            };
            if !generated.is_empty() {
                let render_group = |varianted: bool| {
                    let mut rules = generated
                        .iter()
                        .filter(|rule| rule.has_variant_context() == varianted)
                        .filter(|rule| {
                            !(rule.at_rule_name() == Some("keyframes")
                                && rule
                                    .prelude()
                                    .is_some_and(|name| context.authored_keyframes.contains(name)))
                        })
                        .collect::<Vec<_>>();
                    rules.sort_by(|left, right| left.compare_variant_order(right));
                    CssDocument::serialize_rules_in_order(
                        rules,
                        context.mode,
                        context.scope.as_deref(),
                    )
                };
                let unvarianted_css = render_group(false);
                if !unvarianted_css.is_empty() {
                    if mode == CssSerializationMode::Pretty {
                        output = format!("{}\n{output}", indent_block(&unvarianted_css, indent));
                    } else {
                        output = format!("{unvarianted_css}{output}");
                    }
                }
                let varianted_css = render_group(true);
                if !varianted_css.is_empty() {
                    if mode == CssSerializationMode::Pretty {
                        output.push('\n');
                        output.push_str(&indent_block(&varianted_css, indent));
                    } else {
                        output.push_str(&varianted_css);
                    }
                }
            }
            output
        }
    }
}

fn serialize_items(
    items: &[BodyItem],
    mode: CssSerializationMode,
    indent: usize,
    context: &mut CssSerializationContext,
) -> String {
    let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
    items
        .iter()
        .map(|item| match item {
            BodyItem::Statement(raw) => canonical_statement(raw, mode, indent),
            BodyItem::Nested(node) => serialize_node(node, mode, indent, context),
            BodyItem::Apply { declarations, .. } => declarations
                .iter()
                .map(|declaration| serialize_declaration(declaration, mode, indent))
                .collect::<Vec<_>>()
                .join(separator),
        })
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

fn canonical_statement(raw: &str, mode: CssSerializationMode, indent: usize) -> String {
    let leading_end = leading_css_trivia_end(raw);
    let leading = raw[..leading_end].trim();
    let trimmed = raw[leading_end..].trim();
    if leading.is_empty() && trimmed.is_empty() {
        return String::new();
    }
    if trimmed.is_empty() {
        return if mode == CssSerializationMode::Pretty {
            indent_block(leading, indent)
        } else {
            leading.to_owned()
        };
    }
    let without_semicolon = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end();
    let statement = if without_semicolon.starts_with('@') {
        format!("{without_semicolon};")
    } else if let Some(colon) = find_top_level_colon(without_semicolon) {
        let property = without_semicolon[..colon].trim();
        let value = without_semicolon[colon + 1..].trim();
        if property.is_empty() {
            format!("{without_semicolon};")
        } else {
            format!("{property}:{value};")
        }
    } else {
        format!("{without_semicolon};")
    };
    let result = if leading.is_empty() {
        statement
    } else if mode == CssSerializationMode::Pretty {
        format!(
            "{}\n{}{}",
            indent_block(leading, indent),
            indentation(indent),
            pretty_statement(&statement)
        )
    } else {
        format!("{leading}{statement}")
    };
    if mode == CssSerializationMode::Pretty {
        if leading.is_empty() {
            format!("{}{}", indentation(indent), pretty_statement(&result))
        } else {
            result
        }
    } else {
        result
    }
}

fn pretty_statement(statement: &str) -> String {
    if let Some(colon) = find_top_level_colon(statement) {
        format!("{}: {}", &statement[..colon], statement[colon + 1..].trim_start())
    } else {
        statement.to_owned()
    }
}

fn serialize_declaration(
    declaration: &CssDeclaration,
    mode: CssSerializationMode,
    indent: usize,
) -> String {
    let important = if declaration.is_important() { " !important" } else { "" };
    if mode == CssSerializationMode::Pretty {
        format!(
            "{}{}: {}{};",
            indentation(indent),
            declaration.property(),
            declaration.value(),
            important
        )
    } else {
        format!("{}:{}{};", declaration.property(), declaration.value(), important.trim())
    }
}

fn find_top_level_colon(input: &str) -> Option<usize> {
    let mut cursor = 0;
    let mut parentheses = 0_u32;
    let mut square = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    while cursor < input.len() {
        let character = input[cursor..].chars().next()?;
        let width = character.len_utf8();
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
        } else if character == '\'' || character == '"' {
            quote = Some(character);
        } else {
            match character {
                '(' => parentheses = parentheses.saturating_add(1),
                ')' if parentheses > 0 => parentheses -= 1,
                '[' => square = square.saturating_add(1),
                ']' if square > 0 => square -= 1,
                ':' if parentheses == 0 && square == 0 => return Some(cursor),
                _ => {}
            }
        }
        cursor += width;
    }
    None
}

fn indentation(width: usize) -> String {
    " ".repeat(width)
}

fn indent_block(input: &str, indent: usize) -> String {
    let prefix = indentation(indent);
    input.lines().map(|line| format!("{prefix}{line}")).collect::<Vec<_>>().join("\n")
}

fn stylesheet_diagnostic(
    code: &'static str,
    message: impl Into<String>,
    source: SourceId,
    span: Span,
    help: Option<&str>,
) -> Diagnostic {
    let diagnostic =
        Diagnostic::error(DiagnosticCode::new(code), message).with_source(source).with_span(span);
    help.map_or(diagnostic.clone(), |help| diagnostic.with_help(help))
}

fn span_for_range(start: usize, end: usize) -> Span {
    let Some(start) = u32::try_from(start).ok() else {
        return Span::empty(0);
    };
    let Some(end) = u32::try_from(end).ok() else {
        return Span::empty(start);
    };
    Span::new(start, end).unwrap_or_else(|| Span::empty(start))
}

fn span_for_offset(content: &str, offset: usize) -> Span {
    let offset = offset.min(content.len());
    span_for_range(offset, offset.saturating_add(1).min(content.len()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn scopes_plain_stylesheets_without_apply() {
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_scope("[data-plugin-scope=\"a\"]"));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("styles.css"), ".button { color: red; }"),
        );
        assert!(output.css().contains("[data-plugin-scope=\"a\"] .button"), "{}", output.css());
    }

    #[test]
    fn scoping_preserves_authored_keyframe_offsets_for_all_supported_prefixes() {
        for name in ["keyframes", "-webkit-keyframes", "-moz-keyframes", "-MOZ-Keyframes"] {
            let mut compiler = Compiler::new(CompilerConfig::new().with_scope(".host"));
            let css = format!(
                "@{name} fade {{ 0% {{ opacity: 0; }} to {{ opacity: 1; }} }} .item {{ color: red; }}"
            );
            let output = transform_stylesheet(
                &mut compiler,
                StylesheetInput::new(SourceId::new("styles.css"), css),
            );
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            assert!(output.css().contains(".host .item"), "{}", output.css());
            assert_eq!(output.css().matches(".host").count(), 1, "{}", output.css());
        }
    }

    #[test]
    fn does_not_double_scope_nested_style_rules() {
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_scope("[data-plugin-scope=\"a\"]"));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(
                SourceId::new("styles.css"),
                ".parent { color: red; .child { color: blue; } }",
            ),
        );
        let css = output.css().replace(['\n', ' '], "");
        assert!(css.matches("[data-plugin-scope=").count() == 1, "{}", output.css());
        assert!(output.css().contains(".child"), "{}", output.css());
    }

    #[test]
    fn scopes_apply_authored_selectors_under_the_configured_scope() {
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_scope("[data-plugin-scope=\"a\"]"));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("styles.css"), ".button { @apply flex; }"),
        );
        assert!(output.css().contains("[data-plugin-scope=\"a\"] .button"), "{}", output.css());
    }

    use proptest::prelude::*;
    use windrust_compiler::{BrowserTarget, Compiler, CompilerConfig};
    use windrust_span::{SourceId, Span};

    use super::{extract_build_directives, transform_stylesheet, SourceDirective, StylesheetInput};

    fn transform(css: &str) -> super::StylesheetOutput {
        let mut compiler = Compiler::new(CompilerConfig::new());
        transform_stylesheet(&mut compiler, StylesheetInput::new(SourceId::new("styles.css"), css))
    }

    fn transform_with_references(css: &str, references: &[&str]) -> super::StylesheetOutput {
        let mut compiler = Compiler::new(CompilerConfig::new());
        let references = references
            .iter()
            .enumerate()
            .map(|(index, content)| super::ReferenceStylesheet {
                source: SourceId::new(format!("reference-{index}.css")),
                content: (*content).to_owned(),
            })
            .collect();
        transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("styles.css"), css).with_references(references),
        )
    }

    #[test]
    fn reference_classes_compose_without_emission() {
        let output = transform_with_references(
            ".x { @apply btn; }",
            &[".btn { @apply flex hover:bg-red-500; }"],
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x{display:flex;}"), "{css}");
        assert!(css.contains(".x:hover"), "{css}");
        // the reference's own rules are not emitted
        assert!(!css.contains(".btn"), "{css}");
    }

    #[test]
    fn later_references_compose_against_earlier_ones() {
        let output = transform_with_references(
            ".x { @apply btn-primary; }",
            &[".btn { @apply flex; }", ".btn-primary { @apply btn bg-blue-500; }"],
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains("display:flex"), "{css}");
        assert!(!css.contains(".btn"), "{css}");
    }

    #[test]
    fn reference_composition_reemits_keyframes_the_reference_would_have_defined() {
        let output = transform_with_references(
            ".x { @apply spinner; }",
            &[".spinner { @apply animate-spin; }"],
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains("@keyframes spin"), "{css}");
    }

    #[test]
    fn keyframes_matching_is_exact_case_insensitive_and_vendor_aware() {
        use windrust_css_ir::{CssDeclaration, CssRule, OrderKey};

        let css = "@KEYFRAMES a{to{opacity:1}}@-WEBKIT-KEYFRAMES b{to{opacity:1}}\
                   @-moz-keyframes c{to{opacity:1}}@notkeyframes d{to{opacity:1}}";
        let blocks = super::extract_keyframes_blocks(css);
        assert_eq!(
            blocks.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        let style =
            CssRule::style(OrderKey::default(), ".x", vec![CssDeclaration::new("color", "red")]);
        for name in ["KEYFRAMES", "-WEBKIT-keyframes", "-Moz-Keyframes"] {
            let rule = CssRule::at_rule(OrderKey::default(), name, "x", vec![style.clone()]);
            assert_eq!(super::count_rule_declarations(std::slice::from_ref(&rule)), 0);
            assert!(super::drop_keyframes_rule(rule).is_none());
        }
        let rule = CssRule::at_rule(OrderKey::default(), "notkeyframes", "x", vec![style]);
        assert_eq!(super::count_rule_declarations(std::slice::from_ref(&rule)), 1);
        assert!(super::drop_keyframes_rule(rule).is_some());
    }

    #[test]
    fn references_preserve_uppercase_and_vendor_keyframes() {
        let output = transform_with_references(
            ".x { @apply spinner; }",
            &[".spinner { @apply animate-spin; } @KEYFRAMES spin { to { opacity: 1; } } \
               @-WEBKIT-keyframes spin { to { opacity: 0; } } \
               @-moz-keyframes spin { to { opacity: 0; } }"],
        );
        let css = output.css().to_ascii_lowercase();
        assert!(css.contains("@keyframes spin"), "{css}");
        assert!(css.contains("@-webkit-keyframes spin"), "{css}");
        assert!(css.contains("@-moz-keyframes spin"), "{css}");
    }

    #[test]
    fn reference_keyframes_preserve_comments_quotes_and_following_rules() {
        let reference = r#"
            .marker { content: "/*"; }
            .spinner { @apply animate-spin; }
            @KEYFRAMES first { /* } */ to { content: "/*"; opacity: 0.1; } }
            @-moz-keyframes second { /* } */ to { opacity: 0.2; } }
            @-webkit-keyframes third { /* } */ to { opacity: 0.3; } }
            @keyframes fourth { to { opacity: 0.4; } }
        "#;
        let output = transform_with_references(".x { @apply spinner; }", &[reference]);
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        let blocks = super::extract_keyframes_blocks(output.css());
        for (name, opacity) in
            [("first", "0.1"), ("second", "0.2"), ("third", "0.3"), ("fourth", "0.4")]
        {
            let (_, block) = blocks.iter().find(|(found, _)| found == name).unwrap();
            assert!(block.contains(opacity), "{name}: {block}");
            assert!(block.ends_with('}'), "{name}: {block}");
        }

        let serialized = r#".marker{content:"/*"}@KEYFRAMES first{/* } */to{content:"/*";opacity:1}}@keyframes later{to{opacity:0}}"#;
        let blocks = super::extract_keyframes_blocks(serialized);
        assert_eq!(
            blocks.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            ["first", "later"]
        );
        assert!(blocks[0].1.ends_with("opacity:1}}"), "{}", blocks[0].1);
    }

    #[test]
    fn authored_keyframes_with_comments_and_quoted_names_override_references() {
        let reference =
            ".spinner { @apply animate-spin; } @keyframes spin { to { transform: rotate(90deg); } }";
        for prelude in [
            " /* c */ spin",
            "/*c*/spin",
            r#" /* c */ "spin""#,
            r#"/*c*/'spin'"#,
            r#" /* c */ "sp\69 n""#,
        ] {
            let source =
                format!(".x {{ @apply spinner animate-spin; }} @keyframes{prelude} {{ to {{ opacity: 0.9; }} }}");
            let output = transform_with_references(&source, &[reference]);
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            let css = output.css();
            assert!(css.contains("opacity:0.9"), "{prelude}: {css}");
            assert!(!css.contains("rotate(90deg)"), "{prelude}: {css}");
            assert!(!css.contains("rotate(360deg)"), "{prelude}: {css}");
            assert_eq!(
                super::extract_keyframes_blocks(css)
                    .iter()
                    .filter(|(name, _)| name == "spin")
                    .count(),
                1,
                "{prelude}: {css}"
            );
        }

        let output = transform_with_references(
            ".x { @apply spinner; } @keyframes spin { to { opacity: 0.9; } }",
            &[
                r#".spinner { @apply animate-spin; } @keyframes/*c*/"spin" { to { transform: rotate(90deg); } }"#,
            ],
        );
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert!(output.css().contains("opacity:0.9"), "{}", output.css());
        assert!(!output.css().contains("rotate(90deg)"), "{}", output.css());
        assert!(!output.css().contains("rotate(360deg)"), "{}", output.css());
    }

    #[test]
    fn reference_keyframes_are_not_duplicated_when_main_output_defines_them() {
        let output = transform_with_references(
            ".x { @apply animate-spin spinner; }",
            &[".spinner { @apply animate-spin; }"],
        );

        let css = output.css();
        let occurrences = css.matches("@keyframes spin").count();
        assert_eq!(occurrences, 1, "{css}");
    }

    #[test]
    fn reference_keyframes_are_not_duplicated_across_references() {
        let output = transform_with_references(
            ".x { @apply a b; }",
            &[".a { @apply animate-spin; }", ".b { @apply animate-spin; }"],
        );

        let css = output.css();
        let occurrences = css.matches("@keyframes spin").count();
        assert_eq!(occurrences, 1, "{css}");
    }

    #[test]
    fn reference_keyframes_scanning_never_panics_on_non_ascii_content() {
        let output = transform_with_references(
            ".x { @apply spinner; }",
            &[".spinner { @apply animate-spin; content: \"café\"; }"],
        );

        assert!(output.css().contains("@keyframes spin"), "{}", output.css());
    }

    #[test]
    fn authored_keyframes_redefinitions_in_references_win_over_generated_ones() {
        let output = transform_with_references(
            ".x { @apply spinner; }",
            &[
                ".spinner { @apply animate-spin; }\n@keyframes spin { to { transform: rotate(90deg); } }",
            ],
        );

        let css = output.css();
        assert!(css.contains("rotate(90deg)"), "{css}");
        assert!(!css.contains("rotate(360deg)"), "{css}");
    }

    #[test]
    fn unicode_keyframes_names_never_collide_with_ascii_prefixes() {
        let output = transform_with_references(
            ".x { @apply spinner; }",
            &[
                ".spinner { @apply animate-spin; }\n@keyframes spin出 { to { transform: rotate(90deg); } }",
            ],
        );

        let css = output.css();
        // the Unicode-named animation must not replace the generated spin keyframes
        assert!(css.contains("rotate(360deg)"), "{css}");
        assert!(css.contains("@keyframes spin出"), "{css}");
    }

    #[test]
    fn bom_prefixed_reference_classes_register_and_compose() {
        let output =
            transform_with_references(".x { @apply btn; }", &["\u{feff}.btn { @apply flex; }"]);

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x{display:flex;}"), "{}", output.css());
    }

    #[test]
    fn bom_input_diagnostic_offsets_match_the_original_text() {
        // the byte-order mark must not shift spans: `xx` starts at byte 27 in the original
        // BOM-prefixed text, and host adapters apply spans to that original text.
        let output = transform("\u{feff}.a { color: red; }\n.b { @apply missing-class; }");

        let diagnostic = output
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code().as_str().contains("unknown"))
            .expect("unknown-class diagnostic");
        let span = diagnostic.span().expect("span");
        let original = "\u{feff}.a { color: red; }\n.b { @apply missing-class; }";
        assert_eq!(&original[span.start() as usize..span.end() as usize], "missing-class");
    }

    #[test]
    fn reference_classes_do_not_leak_into_unrelated_output() {
        let output = transform_with_references(".x { color: red; }", &[".btn { @apply flex; }"]);

        assert!(!output.css().contains(".btn"), "{}", output.css());
    }

    #[test]
    fn mid_stylesheet_byte_order_mark_is_ident_text_not_trivia() {
        // A U+FEFF after the document start is ordinary identifier text: the selector
        // `\u{feff}.flex` is NOT the `.flex` utility and must never shadow it.
        let output =
            transform(".a { color: red; }\n\u{feff}.flex { color: blue; }\n.b { @apply flex; }");

        let css = output.css();
        assert!(css.contains(".b{display:flex;}"), "{css}");
    }

    #[test]
    fn apply_lookup_ignores_leading_bom_without_shifting_candidate_spans() {
        let source = "\u{feff}@media (min-width: 30rem) { .card { @apply flex; } }";
        let start = u32::try_from(source.find("flex").unwrap()).unwrap();
        let end = start + 4;
        for offset in start..end {
            let candidate = super::apply_candidate_at_offset(source, offset).unwrap();
            assert_eq!(candidate.raw(), "flex");
            assert_eq!(candidate.span(), Span::new(start, end).unwrap());
        }
        for offset in [0, 1, 2, start - 1, end] {
            assert!(super::apply_candidate_at_offset(source, offset).is_none());
        }
    }

    #[test]
    fn byte_order_mark_never_blocks_directive_recognition() {
        let output = transform("\u{feff}@reference \"./recipes.css\";\n.rule { color: red; }");

        assert!(!output.css().contains("@reference"), "{}", output.css());
        let directives = super::extract_build_directives("\u{feff}@reference \"./recipes.css\";")
            .expect("directives parse");
        assert_eq!(directives.references, vec!["./recipes.css".to_owned()]);
    }

    #[test]
    fn extracts_and_removes_build_directives_without_apply() {
        let output = transform(
            "@plugin \"./plugin.json\";\n@source \"../src\";\n@source inline(\"flex p-4\");\n.rule { color: red; }",
        );

        assert_eq!(output.build_directives().plugins, vec!["./plugin.json"]);
        assert_eq!(
            output.build_directives().sources,
            vec![
                SourceDirective::Path("../src".to_owned()),
                SourceDirective::Inline("flex p-4".to_owned()),
            ]
        );
        assert!(!output.css().contains("@plugin"));
        assert!(!output.css().contains("@source"));
        assert!(output.css().contains(".rule"));
    }

    #[test]
    fn build_directives_follow_css_token_boundaries() {
        let output = transform(
            r#"@plugin"./plug\69 n.json"; @reference/* note */"./recipes.css";
            @source'../src'; @source/**/inline("flex p-4")/**/; .rule { color: red; }"#,
        );

        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        let directives = output.build_directives();
        assert_eq!(directives.plugins, ["./plugin.json"]);
        assert_eq!(directives.references, ["./recipes.css"]);
        assert_eq!(
            directives.sources,
            [SourceDirective::Path("../src".into()), SourceDirective::Inline("flex p-4".into())]
        );
        assert_eq!(output.css().trim(), ".rule{color:red;}");
    }

    #[test]
    fn build_directive_names_do_not_consume_non_ascii_whitespace() {
        for keyword in ["@plugin", "@source", "@reference"] {
            for suffix in ["\u{a0}", "Suffix", "-more", r"\61"] {
                let css = format!(r#"{keyword}{suffix}"./src"; @source "./keep";"#);
                let output = transform(&css);
                assert!(output.diagnostics().is_empty(), "{css}");
                assert!(output.build_directives().plugins.is_empty(), "{css}");
                assert!(output.build_directives().references.is_empty(), "{css}");
                assert_eq!(
                    output.build_directives().sources,
                    [SourceDirective::Path("./keep".into())],
                    "{css}",
                );
                assert!(output.css().starts_with(&format!("{keyword}{suffix}")), "{css}");
            }
        }
    }

    #[test]
    fn build_directive_strings_do_not_start_comments_or_end_statements() {
        let directives = extract_build_directives(
            r#"@source "not/* a comment; still a path"; @source inline('/* more'); @reference "./next";"#,
        )
        .expect("extract directives after quoted comment markers");

        assert_eq!(
            directives.sources,
            [
                SourceDirective::Path("not/* a comment; still a path".into()),
                SourceDirective::Inline("/* more".into())
            ]
        );
        assert_eq!(directives.references, ["./next"]);
    }

    #[test]
    fn apply_accepts_comments_next_to_keyword_and_between_candidates() {
        let output = transform(".rule { @apply/* before */flex/**/p-4; }");
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert!(!output.css().contains("@apply"), "{}", output.css());
        assert!(output.css().contains("display:flex;"), "{}", output.css());
        assert!(output.css().contains("padding:1rem;"), "{}", output.css());
    }

    #[test]
    fn rejects_malformed_build_directives() {
        assert!(extract_build_directives("@plugin ./plugin.json;").is_err());
        assert!(extract_build_directives("@source not \"../src\";").is_err());
        assert!(extract_build_directives(r#"@reference"one" "two";"#).is_err());
        assert!(extract_build_directives(r#"@source/**/inline("one" "two");"#).is_err());
        assert!(extract_build_directives(r#"@source inline("one") trailing;"#).is_err());
        assert!(extract_build_directives(r#"@source inline("one" /**/  "#).is_err());
    }

    #[test]
    fn validates_plain_css_and_references_while_preserving_authored_formatting() {
        for text in [".x{color:red", "/* @apply */ .x{color:red", ".x{color:var(--x}"] {
            let output = transform(text);
            assert_eq!(output.css(), text);
            assert_eq!(output.diagnostics()[0].code().as_str(), "stylesheet.invalid-syntax");
        }
        let original = "/* comment */ .x  { color: red }  ";
        let output = transform_with_references(original, &[".broken {"]);
        assert_eq!(output.css(), original);
        assert_eq!(output.diagnostics()[0].code().as_str(), "stylesheet.invalid-syntax");
    }

    #[test]
    fn checks_block_depth_before_parsing_conditional_and_style_bodies() {
        for prefix in ["@media a{", ".a{"] {
            let text = format!("{}color:red;{}", prefix.repeat(10_000), "}".repeat(10_000));
            let result = transform(&text);
            assert_eq!(result.css(), text);
            assert!(result
                .diagnostics()
                .iter()
                .any(|error| error.message().contains("nesting limit")));
        }
        let depth = super::MAX_BLOCK_DEPTH as usize;
        let text =
            format!("{}/* @apply */content:'{{';/*{{*/{}", ".a{".repeat(depth), "}".repeat(depth));
        assert!(transform(&text).diagnostics().is_empty());
    }

    #[test]
    fn composes_basic_utilities_and_preserves_declarations() {
        let output = transform(".button { color: red; @apply flex p-4; display: block; }");

        assert_eq!(output.diagnostics().len(), 0);
        assert_eq!(output.css(), ".button{color:red;display:flex;padding:1rem;display:block;}");
    }

    #[test]
    fn apply_keeps_cascade_order_within_a_variant_context() {
        let output = transform(".x { @apply p-8 p-4; }");
        assert_eq!(output.css(), ".x{padding:2rem;padding:1rem;}");
        let source =
            ".btn{padding:2rem;}.x{@apply hover:btn hover:p-4;}.y{@apply hover:p-4 hover:btn;}";
        let output = transform(source);
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert_eq!(
            output.css(),
            ".btn{padding:2rem;}.x{}.x:hover{padding:2rem;}.x:hover{padding:1rem;}.y{}.y:hover{padding:1rem;}.y:hover{padding:2rem;}"
        );
    }

    #[test]
    fn apply_keeps_order_for_utilities_with_a_child_selector() {
        for ((first, first_css), (second, second_css)) in [
            (("red-500", "#ef4444"), ("blue-500", "#3b82f6")),
            (("blue-500", "#3b82f6"), ("red-500", "#ef4444")),
        ] {
            let output = transform(&format!(".x{{@apply divide-{first} divide-{second};}}"));
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            let css = output.css();
            let first = css.find(first_css).expect(css);
            let second = css.find(second_css).expect(css);
            assert!(first < second, "{css}");
        }
    }

    #[test]
    fn supports_multiple_directives_at_their_author_positions() {
        let output =
            transform(".button { @apply flex items-center; color: red; @apply p-4 rounded; }");

        assert_eq!(output.diagnostics().len(), 0);
        assert_eq!(
            output.css(),
            ".button{display:flex;align-items:center;color:red;padding:1rem;border-radius:0.25rem;}"
        );
    }

    #[test]
    fn applies_custom_classes_defined_earlier_in_the_stylesheet() {
        let output = transform(
            ".btn { @apply flex p-4; } .btn-primary { @apply btn bg-blue-500; color: white; }",
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert_eq!(
            output.css(),
            ".btn{display:flex;padding:1rem;}.btn-primary{display:flex;padding:1rem;background-color:#3b82f6;color:white;}"
        );
    }

    #[test]
    fn custom_class_composition_preserves_candidate_order() {
        let output = transform(".base { padding: 1rem; } .card { @apply base p-4; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert_eq!(output.css(), ".base{padding:1rem;}.card{padding:1rem;padding:1rem;}");
    }

    #[test]
    fn custom_classes_with_variant_generated_rules_compose_with_rewritten_subjects() {
        let output = transform(".btn { @apply flex hover:bg-red-500; } .x { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        // base declarations inline into the target rule
        assert!(css.contains(".x{"), "{css}");
        assert!(css.contains("display:flex"), "{css}");
        // the generated hover rule is re-targeted from .btn to .x, in addition
        // to the class's own .btn:hover output
        assert!(css.contains(".x:hover"), "{css}");
    }

    #[test]
    fn subject_rewriting_refuses_partial_identifier_matches() {
        let output = transform(".btn { @apply hover:bg-red-500; } .btn-primary { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".btn-primary:hover"), "{css}");
    }

    #[test]
    fn homonymous_class_defined_after_recipe_does_not_hijack_resolution() {
        // `flex` inside `.btn` resolves to the utility because no custom `.flex` existed at
        // `.btn`'s definition point; the later homonymous class must not hijack re-composition.
        let output = transform(".btn { @apply flex; } .flex { color: red; } .x { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x{display:flex;}"), "{css}");
    }

    #[test]
    fn transitive_variant_composition_reaches_final_consumer() {
        let output = transform(
            ".base { @apply hover:bg-red-500; } .btn { @apply base; } .x { @apply btn; }",
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x:hover"), "{}", output.css());
    }

    #[test]
    fn composition_rewrites_every_subject_occurrence_in_sibling_variants() {
        let output = transform(".btn { @apply [&+&]:flex; } .x { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x+.x"), "{css}");
        assert!(!css.contains(".btn+.x"), "{css}");
    }

    #[test]
    fn composition_substitutes_negated_subject_atomically_for_lists() {
        let output = transform(".btn { @apply [.item:not(&)]:flex; } .x, .y { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        // the negation must exclude the whole list atomically, not distribute per item
        assert!(css.contains(":not(:is(.x,.y))"), "{css}");
        assert!(!css.contains(":not(.x), .item:not(.y)"), "{css}");
    }

    #[test]
    fn composition_treats_escaped_commas_as_part_of_the_target() {
        let output = transform(".btn { @apply hover:flex; } .x\\,y { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x\\,y:hover"), "{css}");
    }

    #[test]
    fn composition_retargets_every_selector_list_item() {
        let output = transform(".btn { @apply hover:bg-red-500; } .x, .y { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x:hover"), "{css}");
        assert!(css.contains(".y:hover"), "{css}");
        assert!(!css.contains(".x, .y:hover"), "{css}");
    }

    #[test]
    fn composition_preserves_ancestor_trigger_references() {
        let output = transform(".group { @apply group-hover:bg-red-500; } .item { @apply group; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".group:hover .item"), "{css}");
        assert!(!css.contains(".item:hover .item"), "{css}");
    }

    #[test]
    fn authored_keyframes_take_precedence_over_arbitrary_animation_fallbacks() {
        for source in [
            "@keyframes spin { to { opacity: 0; } } .loader { @apply animate-[spin_2s_linear]; }",
            ".loader { @apply animate-[spin_2s_linear]; } @keyframes spin { to { opacity: 0; } }",
        ] {
            let output = transform(source);
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            assert_eq!(output.css().matches("@keyframes spin").count(), 1, "{}", output.css());
            assert!(output.css().contains("opacity"), "{}", output.css());
            assert!(output.css().contains("animation:"), "{}", output.css());
        }
    }

    #[test]
    fn conditional_keyframes_override_global_fallback_without_removing_it() {
        for source in [
            "@media (min-width: 40rem) { @keyframes spin { to { opacity: 0; } } } .loader { @apply animate-spin; }",
            ".loader { @apply animate-spin; } @supports (display: grid) { @media (min-width: 40rem) { @keyframes spin { to { opacity: 0; } } } } .other { @apply animate-spin; }",
        ] {
            let output = transform(&format!("@import url(theme.css); {source}"));
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            let css = output.css();
            assert!(css.starts_with("@import "), "{css}");
            let keyframes: Vec<_> = css.match_indices("@keyframes spin").map(|(offset, _)| offset).collect();
            assert_eq!(keyframes.len(), 2, "{css}");
            let media = css.find("@media").expect("preserved condition");
            assert!(keyframes[0] < media && media < keyframes[1], "{css}");
            assert!(css[keyframes[1]..].contains("opacity:0;"), "{css}");
        }
    }

    #[test]
    fn conditional_apply_keeps_only_the_authored_keyframes_in_the_same_group() {
        for source in [
            "@media (min-width: 40rem) { @keyframes spin { to { opacity: 0; } } .loader { @apply animate-spin; } }",
            "@supports (display: grid) { .loader { @apply animate-spin; } @keyframes spin { to { opacity: 0; } } }",
        ] {
            let output = transform(source);
            assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
            let css = output.css();
            assert_eq!(css.matches("@keyframes spin").count(), 1, "{css}");
            assert!(css.contains("opacity:0;"), "{css}");
            assert!(css.contains("animation:"), "{css}");
        }
    }

    #[test]
    fn composition_does_not_duplicate_keyframes() {
        let output = transform(".btn { @apply animate-spin; } .x { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert_eq!(css.matches("@keyframes spin").count(), 1, "{css}");
    }

    #[test]
    fn variant_prefixed_reference_to_composite_class_composes_with_chained_variants() {
        let output = transform(".btn { @apply flex hover:bg-red-500; } .x { @apply focus:btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".x:focus{"), "{css}");
        assert!(css.contains("display:flex"), "{css}");
        // the inner hover composes chained under the outer focus prefix
        assert!(css.contains(":hover:focus"), "{css}");
    }

    #[test]
    fn applying_variant_application_result_is_diagnostic() {
        // `.x` only has generated content (the variant application output); nothing in its
        // body can re-compose, so applying it further must diagnose instead of dropping styles.
        let output = transform(".btn { color: red; } .x { @apply focus:btn; } .y { @apply x; }");

        assert!(output.diagnostics().iter().any(
            |diagnostic| diagnostic.code().as_str() == "apply.unsupported-transitive-generated"
        ));
    }

    #[test]
    fn stray_semicolons_do_not_count_as_declarations() {
        let output = transform(".btn { ; } .x { @apply btn; }");

        // a degenerate body registers nothing, so `btn` stays an unknown utility
        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str().contains("unknown")));
    }

    #[test]
    fn variant_applied_authored_declarations_make_class_lossy() {
        // `.x` captures `color: red` only inside its own `.x:focus` rule; applying `.x`
        // further cannot recover that declaration, so it must diagnose.
        let output = transform(
            ".btn { color: red; @apply flex; } .x { @apply focus:btn; } .y { @apply x; }",
        );

        assert!(output.diagnostics().iter().any(
            |diagnostic| diagnostic.code().as_str() == "apply.unsupported-transitive-generated"
        ));
    }

    #[test]
    fn pure_utility_variant_application_stays_transitively_composable() {
        // every candidate here is replayable, so chaining must not diagnose
        let output = transform(
            ".btn { @apply flex hover:bg-red-500; } .x { @apply focus:btn; } .y { @apply x; }",
        );

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".y:focus"), "{}", output.css());
    }

    #[test]
    fn comment_trivia_does_not_evade_transitive_diagnostic() {
        let output =
            transform(".btn { color: red; } .x { /* note */ @apply focus:btn; } .y { @apply x; }");

        assert!(output.diagnostics().iter().any(
            |diagnostic| diagnostic.code().as_str() == "apply.unsupported-transitive-generated"
        ));
    }

    #[test]
    fn variant_application_of_generated_only_class_is_diagnostic() {
        let output =
            transform(".btn { color: red; } .x { @apply focus:btn; } .y { @apply hover:x; }");

        assert!(output.diagnostics().iter().any(
            |diagnostic| diagnostic.code().as_str() == "apply.unsupported-transitive-generated"
        ));
    }

    #[test]
    fn multi_variant_reference_to_composite_class_chains_all_prefixes() {
        let output = transform(".btn { @apply hover:bg-red-500; } .x { @apply dark:focus:btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains("prefers-color-scheme"), "{css}");
        assert!(css.contains(":hover:focus"), "{css}");
    }

    #[test]
    fn custom_classes_inside_conditional_at_rules_are_not_registered() {
        let output =
            transform("@media (min-width: 768px) { .btn { @apply flex; } } .x { @apply btn; }");

        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str().contains("unknown")));
    }

    #[test]
    fn custom_classes_inside_layer_are_registered() {
        let output = transform("@layer components { .btn { @apply flex; } } .x { @apply btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x{display:flex;}"), "{}", output.css());
    }

    #[test]
    fn nested_style_rules_are_not_registered_as_custom_classes() {
        let output = transform(
            ".parent { @media (min-width: 1px) { .btn { color: red; } } } .x { @apply btn; }",
        );

        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str().contains("unknown")));
    }

    #[test]
    fn unicode_and_commented_simple_class_selectors_are_registered() {
        let output = transform(".botón { @apply flex; } .x { @apply botón; }");
        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x{display:flex;}"), "{}", output.css());

        let commented = transform(".base /* recipe */ { @apply flex; } .y { @apply base; }");
        assert_eq!(commented.diagnostics().len(), 0, "{:?}", commented.diagnostics());
        assert!(commented.css().contains(".y{display:flex;}"), "{}", commented.css());
    }

    #[test]
    fn comment_only_classes_do_not_shadow_utilities() {
        let output = transform(".flex { /* empty recipe */ } .x { @apply flex; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x{display:flex;}"), "{}", output.css());
    }

    #[test]
    fn conditional_detection_cannot_be_evasion_by_comments_or_starting_style() {
        for css in [
            "@media/**/ (min-width: 1px) { .btn { @apply flex; } } .x { @apply btn; }",
            "@starting-style { .btn { @apply flex; } } .x { @apply btn; }",
        ] {
            let output = transform(css);
            assert!(
                output
                    .diagnostics()
                    .iter()
                    .any(|diagnostic| diagnostic.code().as_str().contains("unknown")),
                "{css}"
            );
        }
    }

    #[test]
    fn custom_class_expansion_is_bounded() {
        let mut chain = String::from(".c0 { padding: 1rem; margin: 0; }");
        for level in 1..14 {
            chain.push_str(&format!(
                ".c{level} {{ @apply c{} c{} c{}; }}",
                level - 1,
                level - 1,
                level - 1
            ));
        }
        chain.push_str(".x { @apply c13; }");
        let output = transform(&chain);

        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "apply.expansion-limit"));
    }

    #[test]
    fn comments_in_selectors_act_as_token_separators() {
        let output = transform(".base/*x*/{ @apply flex; } .x { @apply base; }");
        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x{display:flex;}"), "{}", output.css());

        let separated = transform(".a{display:flex;} .x{ @apply [data-theme=dark/**/i]:flex; }");
        assert!(!separated.css().contains("darki"), "{}", separated.css());
    }

    #[test]
    fn variant_prefixed_custom_classes_compose_like_utilities() {
        let custom = transform(".btn { padding: 1rem; } .x { @apply hover:btn; }");
        let utility = transform(".x { @apply hover:flex; }");

        assert_eq!(custom.diagnostics().len(), 0, "{:?}", custom.diagnostics());
        let css = custom.css();
        assert!(css.contains(".x:hover"), "{css}");
        assert!(css.contains("padding:1rem"), "{css}");
        assert!(!css.contains("&:hover"), "{css}");
        // same structural shape as the utility composition
        assert!(utility.css().contains(".x:hover"), "{}", utility.css());
    }

    #[test]
    fn chained_variants_match_utility_hierarchy() {
        let custom = transform(".btn { padding: 1rem; } .x { @apply group-hover:dark:btn; }");
        let utility = transform(".x { @apply group-hover:dark:flex; }");

        assert_eq!(custom.diagnostics().len(), 0, "{:?}", custom.diagnostics());
        // utility ground truth: @media (dark) outermost, .group:hover .x inside
        let utility_css = utility.css();
        assert!(
            utility_css.contains("@media (prefers-color-scheme: dark){.group:hover .x"),
            "{utility_css}"
        );
        let custom_css = custom.css();
        assert!(
            custom_css.contains("@media (prefers-color-scheme: dark){.group:hover .x"),
            "{custom_css}"
        );
    }

    #[test]
    fn custom_expansion_orders_after_earlier_utility_rules() {
        let output = transform(".btn { padding: 2rem; } .x { @apply hover:p-4 hover:btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        let utility_rule = css.find(".x:hover{padding:1rem;}").expect(css);
        let custom_rule = css.find(".x:hover{padding:2rem;}").expect(css);
        // directive order: hover:p-4 first, hover:btn last — btn must win the cascade
        assert!(utility_rule < custom_rule, "{css}");
    }

    #[test]
    fn unknown_variant_on_custom_class_is_diagnostic() {
        let output = transform(".btn { padding: 1rem; } .x { @apply nope:btn; }");

        assert!(!output.diagnostics().is_empty());
    }

    #[test]
    fn responsive_utility_sharing_custom_class_name_still_composes() {
        let output = transform(".block { color: red; } .x { @apply md:block; }");

        assert!(
            !output
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.message().contains("unknown variant")),
            "{:?}",
            output.diagnostics()
        );
    }

    #[test]
    fn comments_in_custom_classes_do_not_block_variant_expansion() {
        let output = transform(".btn { /* recipe */ @apply flex; } .x { @apply hover:btn; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        assert!(output.css().contains(".x:hover"), "{}", output.css());
    }

    #[test]
    fn selector_lists_receive_variant_per_item() {
        let output = transform(".x, .y { @apply group-hover:flex; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".group:hover .x,.group:hover .y"), "{css}");
    }

    #[test]
    fn not_variant_wraps_selector_lists_atomically() {
        let output = transform(".x, .y { @apply [.item:not(&)]:flex; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        assert!(css.contains(".item:not(:is(.x,.y))"), "{css}");
        assert!(!css.contains(".item:not(.y)"), "{css}");
    }

    #[test]
    fn identity_variant_does_not_hoist_or_reorder() {
        let output = transform(".x, .y { @apply [&]:flex; display: block; }");

        assert_eq!(output.diagnostics().len(), 0, "{:?}", output.diagnostics());
        let css = output.css();
        // identity composition stays inside the rule body, so the later
        // `display: block` declaration keeps cascade precedence
        assert!(css.contains(".x, .y{"), "{css}");
        let flex = css.find("display:flex").expect(css);
        let block = css.find("display:block").expect(css);
        assert!(flex < block, "{css}");
    }

    #[test]
    fn important_apply_with_custom_classes_is_rejected() {
        let output = transform(".btn { @apply flex; } .x { @apply btn !important; }");

        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "apply.unsupported-important-custom"));
    }

    #[test]
    fn composes_variants_and_responsive_rules_into_the_author_selector() {
        let output = transform(".button { @apply hover:bg-red-500 md:p-8; }");

        assert_eq!(output.diagnostics().len(), 0);
        assert!(!output.css().contains(".button{ }"));
        assert!(output.css().contains(".button:hover{background-color:#ef4444;}"));
        assert!(output.css().contains("@media (min-width: 768px){.button{padding:2rem;}}"));
    }

    #[test]
    fn custom_variant_with_rank_zero_still_applies_after_the_rule_body() {
        let mut variants = windrust_variants::VariantRegistry::new();
        variants.register("zero", windrust_variants::VariantDefinition::pseudo(":where(.zero)", 0));
        let mut compiler = Compiler::new(CompilerConfig::new().with_variant_registry(variants));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(
                SourceId::new("styles.css"),
                ".x { color: red; @apply zero:p-4; }",
            ),
        );

        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert_eq!(output.css(), ".x{color:red;}.x:where(.zero){padding:1rem;}");
    }

    #[test]
    fn composes_registered_attribute_ancestor_dark_and_arbitrary_variants() {
        let output = transform(
            ".item { @apply dark:bg-black group-hover:text-white data-[state=open]:p-4 [&>*]:rounded; }",
        );

        assert!(output.diagnostics().is_empty());
        assert!(output
            .css()
            .contains("@media (prefers-color-scheme: dark){.item{background-color:#000;}}"));
        assert!(output.css().contains(".group:hover .item{color:#fff;}"));
        assert!(output.css().contains(".item[data-state=open]{padding:1rem;}"));
        assert!(output.css().contains(".item>*{border-radius:0.25rem;}"));
    }

    #[test]
    fn container_apply_emits_base_declarations_and_media_rules() {
        let output = transform(".button { @apply container; }");

        assert!(output.diagnostics().is_empty());
        assert!(output.css().contains(".button{width:100%;}"));
        assert!(output.css().contains("@media (min-width: 640px){.button{max-width:640px;}}"));
    }

    #[test]
    fn responsive_apply_rules_still_follow_base_declarations() {
        let output = transform(".button { @apply p-4 md:p-8; }");
        let base = output.css().find(".button{padding:1rem;}").expect("base rule is emitted");
        let media =
            output.css().find("@media (min-width: 768px)").expect("responsive rule is emitted");

        assert!(base < media);
    }

    #[test]
    fn container_apply_allows_authored_max_width_to_win() {
        let output = transform(".button { @apply container; max-width: 20rem; }");
        let media = output
            .css()
            .find("@media (min-width: 640px)")
            .expect("responsive container rule is emitted");
        let rule = output.css().find(".button{").expect("author rule is emitted");

        assert!(media < rule);
    }

    #[test]
    fn composable_transform_apply_emits_a_custom_property_reset() {
        let output = transform("@layer components { .button { @apply translate-x-4; } }");

        assert!(output.diagnostics().is_empty());
        assert!(output.css().starts_with("@layer utilitycss-reset;"));
        assert!(
            output.css().find("@layer utilitycss-reset;").expect("layer order is declared")
                < output.css().find("@layer components").expect("authored layer is emitted")
        );
        assert!(output.css().contains("--tw-translate-x:1rem"));

        let encoded = transform("\u{feff}@charset \"utf-8\";.button { @apply translate-x-4; }");
        assert!(encoded.css().starts_with("\u{feff}@charset \"utf-8\";@layer utilitycss-reset;"));

        let imported = transform("@import \"base.css\";.button { @apply translate-x-4; }");
        assert!(
            imported.css().find("@import").expect("import is preserved")
                < imported.css().find(".button").expect("button rule is emitted")
        );
        assert!(
            imported.css().find(".button").expect("button rule is emitted")
                < imported.css().find("@layer utilitycss-reset{").expect("reset block is emitted")
        );
    }

    #[test]
    fn composable_ring_apply_emits_a_custom_property_reset() {
        let output = transform(".button { @apply ring ring-offset-2 shadow-md; }");

        assert!(output.diagnostics().is_empty());
        assert!(output.css().starts_with("@layer utilitycss-reset;"));
        assert!(output.css().contains("--tw-ring-width:3px"));
        assert!(output.css().contains("--tw-ring-offset-width:2px"));
        assert!(output.css().contains("--tw-shadow:0 4px 6px -1px"));
        assert!(output.css().contains("--tw-ring-width:0px"));
        assert!(output.uses_composable_reset());
    }

    #[test]
    fn space_and_divide_apply_emit_the_reverse_custom_property_reset() {
        let output = transform(".block { @apply space-x-4 divide-y-2; }");
        assert!(output.diagnostics().is_empty(), "{:?}", output.diagnostics());
        assert!(output.uses_composable_reset());
        assert!(output.css().contains("--tw-space-x-reverse:0;"));
        assert!(output.css().contains("--tw-divide-y-reverse:0;"));
    }

    #[test]
    fn scoped_apply_resets_stay_inside_the_host_without_a_global_layer() {
        let mut compiler = Compiler::new(CompilerConfig::new().with_layerless_scope(".host"));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(
                SourceId::new("styles.css"),
                ".item { @apply space-x-4 divide-y-2; }",
            ),
        );
        let css = output.css();
        assert!(output.uses_composable_reset());
        assert!(css.starts_with(".host *"), "{css}");
        assert!(css.contains(".host ::before"), "{css}");
        assert!(css.contains(".host ::after"), "{css}");
        assert!(css.contains(".host .item"), "{css}");
        assert!(!css.contains("@layer"), "{css}");
    }

    #[test]
    fn scoped_resets_preserve_imports_and_default_layer_precedence() {
        for config in [
            CompilerConfig::new().with_scope(".host"),
            CompilerConfig::new().with_layerless_scope(".host"),
        ] {
            let layerless = config.layerless_reset();
            let mut compiler = Compiler::new(config);
            let output = transform_stylesheet(
                &mut compiler,
                StylesheetInput::new(
                    SourceId::new("styles.css"),
                    "@import 'base.css'; .item { @apply translate-x-4; }",
                ),
            );
            let css = output.css();
            assert!(css.find("@import").unwrap() < css.find(".host *").unwrap(), "{css}");
            assert_eq!(css.contains("@layer utilitycss-reset"), !layerless, "{css}");
        }
    }

    #[test]
    fn variant_apply_rejects_invalid_authored_property_names() {
        let output =
            transform(".recipe { foo bar: baz; --tone: red; } .demo { @apply hover:recipe; }");
        assert!(output.diagnostics().iter().any(|diagnostic| {
            diagnostic.code().as_str() == "apply.unsupported-custom-declaration"
        }));
        let applied = output.css().split(".demo:hover").nth(1).expect("valid declarations compose");
        assert!(applied.contains("--tone:red;"));
        assert!(!applied.contains("foo bar"));
    }

    #[test]
    fn composable_apply_reset_reports_browser_support() {
        let mut compiler =
            Compiler::new(CompilerConfig::new().with_browser_target(BrowserTarget::Safari15));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("styles.css"), ".button { @apply translate-x-4; }"),
        );

        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "browser.unsupported-feature"));
    }

    #[test]
    fn unknown_apply_candidates_are_strict_and_span_specific() {
        let input = "/* café  */\n.button { @apply p-4 invalid rounded; }";
        let output = transform(input);

        assert!(output.css().contains("padding:1rem;"));
        let diagnostic = output.diagnostics().first().expect("unknown utility diagnostic");
        assert_eq!(diagnostic.code().as_str(), "apply.unknown-utility");
        assert_eq!(diagnostic.span(), Span::new(34, 41));
    }

    #[test]
    fn arbitrary_values_and_important_are_lowered_by_the_registry() {
        let output = transform(".card { @apply w-[42rem] p-4 !important; }");

        assert_eq!(output.diagnostics().len(), 0);
        assert!(output.css().contains("width:42rem!important;"));
        assert!(output.css().contains("padding:1rem!important;"));
    }

    #[test]
    fn important_apply_does_not_invalidate_generated_keyframes() {
        let output = transform(".card { @apply animate-spin !important; }");

        assert_eq!(output.diagnostics().len(), 0);
        assert!(output.css().contains("animation:spin 1s linear infinite!important"));
        assert!(!output.css().contains("rotate(360deg)!important"));
    }

    #[test]
    fn preserves_functions_custom_properties_and_outer_at_rules() {
        let output = transform(
            "@media (min-width: 640px) { .button { color: rgb(10 20 30); --custom: calc(100% - 2rem); @apply p-4; container-type: inline-size; } }",
        );

        assert!(output.diagnostics().is_empty());
        assert_eq!(
            output.css(),
            "@media (min-width: 640px){.button{color:rgb(10 20 30);--custom:calc(100% - 2rem);padding:1rem;container-type:inline-size;}}"
        );
    }

    #[test]
    fn resolves_registered_custom_utilities_through_the_same_registry() {
        let mut registry = windrust_utilities::UtilityRegistry::default();
        registry.register(
            "custom-surface",
            windrust_utilities::UtilityDefinition::static_declaration("background", "canvas", 70),
        );
        let mut compiler =
            Compiler::new(windrust_compiler::CompilerConfig::new().with_utility_registry(registry));
        let output = transform_stylesheet(
            &mut compiler,
            StylesheetInput::new(SourceId::new("styles.css"), ".card { @apply custom-surface; }"),
        );

        assert!(output.diagnostics().is_empty());
        assert_eq!(output.css(), ".card{background:canvas;}");
    }

    #[test]
    fn no_apply_stylesheets_keep_authored_bytes_unchanged() {
        let input = "/* keep */\n.button { color: rgb(10 20 30); }\n";
        let output = transform(input);

        assert_eq!(output.css(), input);
        assert!(output.diagnostics().is_empty());
    }

    #[test]
    fn preserves_comments_around_authored_declarations_and_apply() {
        let output = transform(
            "/* top */\n.button { /* before */ color: red; /* apply */ @apply p-4; /* after */ display: block; }",
        );

        assert!(output.diagnostics().is_empty());
        assert!(output.css().contains("/* top */"));
        assert!(output.css().contains("/* before */"));
        assert!(output.css().contains("color:red;"));
        assert!(output.css().contains("/* apply */"));
        assert!(output.css().contains("padding:1rem;"));
        assert!(output.css().contains("/* after */"));
        assert!(output.css().contains("display:block;"));
    }

    #[test]
    fn malformed_apply_values_report_diagnostics_without_panicking() {
        let output = transform(".card { @apply w-[calc(100% - 2rem); }");

        assert!(!output.diagnostics().is_empty());
        assert!(output
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code().as_str() == "stylesheet.invalid-syntax"
                || diagnostic.code().as_str() == "apply.invalid-syntax"));
    }

    #[test]
    fn root_and_nested_apply_are_diagnosed_without_dropping_css() {
        let output = transform("@apply p-4; .button { @apply flex; &:hover { @apply p-8; } }");

        assert_eq!(output.diagnostics().len(), 2);
        assert!(output.css().contains("@apply p-4;"));
        assert!(output.css().contains("@apply p-8;"));
    }

    #[test]
    fn rejects_apply_inside_keyframes_without_reinterpreting_the_block() {
        let output = transform("@keyframes spin { from { @apply p-4; } }");

        assert_eq!(output.diagnostics().len(), 1);
        assert_eq!(output.diagnostics()[0].code().as_str(), "apply.unsupported");
        assert!(output.css().contains("@apply p-4;"));
    }

    #[test]
    fn diagnoses_root_apply_without_a_semicolon() {
        let output = transform("@apply p-4");

        assert_eq!(output.diagnostics().len(), 1);
        assert_eq!(output.diagnostics()[0].code().as_str(), "apply.invalid-context");
    }

    proptest! {
            #[test]

        fn arbitrary_utf8_stylesheets_never_panic(input in any::<String>()) {
            let _ = transform(&input);
        }
    }
}
