//! Production JavaScript and TypeScript extraction backed by the SWC parser.
//!
//! The extractor traverses syntax trees instead of searching source text. It extracts class
//! attributes and literals passed to known class helpers while preserving the original byte spans
//! for incremental compilation and diagnostics. It never evaluates user code.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod vue;

pub use vue::{
    extract_vue_setup, extract_vue_setup_with_kind, vue_class_literal_ranges,
    VueClassExtractionError, VueClassSource, VueSetupExtraction,
};

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use swc_common::{sync::Lrc, BytePos, FileName, SourceMap, Span as SwcSpan, Spanned};
use swc_ecma_ast::{
    ArrowExpr, BinaryOp, BlockStmt, CallExpr, Callee, CatchClause, ClassDecl, Constructor, Expr,
    FnDecl, FnExpr, ForInStmt, ForOfStmt, ForStmt, Function, ImportDecl, ImportSpecifier, JSXAttr,
    JSXAttrName, JSXAttrOrSpread, JSXAttrValue, JSXExpr, Lit, MemberProp, ModuleItem,
    ObjectPatProp, ParamOrTsParamProp, Pat, Program, Prop, PropName, PropOrSpread, Stmt, Str, Tpl,
    TsParamPropParam, VarDecl, VarDeclKind,
};
use swc_ecma_parser::{lexer::Lexer, EsSyntax, Parser, StringInput, Syntax, TsSyntax};
use swc_ecma_visit::{Visit, VisitWith};
use windrust_scanner::scan_checked;
use windrust_span::{validate_source_len, SourceSizeError, Span};

/// The source grammar used when parsing a source unit.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SourceKind {
    /// JavaScript without JSX syntax.
    #[default]
    JavaScript,
    /// TypeScript without JSX syntax.
    TypeScript,
    /// JavaScript with JSX syntax.
    Jsx,
    /// TypeScript with JSX syntax.
    Tsx,
}

impl SourceKind {
    fn syntax(self) -> Syntax {
        match self {
            Self::JavaScript => Syntax::Es(EsSyntax::default()),
            Self::TypeScript => Syntax::Typescript(TsSyntax::default()),
            Self::Jsx => Syntax::Es(EsSyntax { jsx: true, ..Default::default() }),
            Self::Tsx => Syntax::Typescript(TsSyntax { tsx: true, ..Default::default() }),
        }
    }
}

/// A statically visible candidate and its byte span in the original source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExtractedCandidate<'source> {
    raw: &'source str,
    span: Span,
}

impl<'source> ExtractedCandidate<'source> {
    /// Creates an extracted candidate from source text and a validated span.
    #[must_use]
    const fn new(raw: &'source str, span: Span) -> Self {
        Self { raw, span }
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
}

/// The kind of failure encountered while parsing a source unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExtractionErrorKind {
    /// SWC rejected the source as invalid for the selected grammar.
    Parse,
    /// A parser span could not be mapped back to the supplied UTF-8 source.
    InvalidSpan,
    /// The source is larger than the 32-bit source-location model can represent.
    SourceTooLarge,
    /// The source exceeds the conservative parser and traversal nesting budget.
    NestingLimit,
}

/// A typed extraction error that is safe to expose across adapter boundaries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractionError {
    kind: ExtractionErrorKind,
    message: String,
    offset: Option<u32>,
}

impl ExtractionError {
    fn parse(message: impl Into<String>, offset: Option<u32>) -> Self {
        Self { kind: ExtractionErrorKind::Parse, message: message.into(), offset }
    }

    fn invalid_span(offset: Option<u32>) -> Self {
        Self {
            kind: ExtractionErrorKind::InvalidSpan,
            message: "SWC returned a span outside the supplied source".to_owned(),
            offset,
        }
    }

    fn source_too_large(error: SourceSizeError) -> Self {
        Self { kind: ExtractionErrorKind::SourceTooLarge, message: error.to_string(), offset: None }
    }

    fn nesting_limit(offset: usize) -> Self {
        Self {
            kind: ExtractionErrorKind::NestingLimit,
            message: "source exceeds the nesting limit".to_owned(),
            offset: u32::try_from(offset).ok(),
        }
    }

    /// Returns the structured error kind.
    #[must_use]
    pub const fn kind(&self) -> &ExtractionErrorKind {
        &self.kind
    }

    /// Returns the human-readable error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the byte offset associated with the parser error, when available.
    #[must_use]
    pub const fn offset(&self) -> Option<u32> {
        self.offset
    }
}

impl fmt::Display for ExtractionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(offset) = self.offset {
            write!(formatter, "{} at byte {offset}", self.message)
        } else {
            formatter.write_str(&self.message)
        }
    }
}

impl std::error::Error for ExtractionError {}

/// Extracts statically visible candidates from a JavaScript-family source unit.
///
/// Static string literals in `class`/`className` JSX attributes and in known helper calls are
/// scanned. Dynamic expressions are not evaluated. Duplicate occurrences are preserved and the
/// result is sorted by source span for deterministic incremental updates.
pub fn extract(
    source: &str,
    source_kind: SourceKind,
) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    extract_candidates(source, source_kind, true)
}

/// Extracts candidates passed to class helpers in a standalone JavaScript-family fragment.
///
/// Quoted and braced JSX attributes are left to the caller. If the fragment cannot be parsed
/// as TSX or TypeScript, returns the underlying typed failure.
pub fn extract_helper_candidates(
    source: &str,
) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    extract_candidates(source, SourceKind::Tsx, false).or_else(|error| {
        if error.kind() == &ExtractionErrorKind::Parse {
            extract_candidates(source, SourceKind::TypeScript, false)
        } else {
            Err(error)
        }
    })
}

fn extract_candidates(
    source: &str,
    source_kind: SourceKind,
    include_jsx: bool,
) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
    let (program, base) = parse_program(source, source_kind)?;
    let bindings = Bindings::collect(&program);
    collect_candidates(&program, base, &bindings, source, include_jsx)
}

fn collect_candidates<'source>(
    program: &Program,
    base: BytePos,
    bindings: &Bindings,
    source: &'source str,
    include_jsx: bool,
) -> Result<Vec<ExtractedCandidate<'source>>, ExtractionError> {
    let mut visitor = CandidateVisitor::new(source, base, bindings, include_jsx);
    program.visit_with(&mut visitor);
    visitor.finish()
}

/// Parsed JavaScript-family source that can be shared by multiple editor queries.
///
/// All offsets and extracted spans are relative to the text originally passed to [`Self::parse`].
#[derive(Debug)]
pub struct ParsedSource {
    source: std::sync::Arc<str>,
    program: Program,
    base: BytePos,
    bindings: Bindings,
}

impl ParsedSource {
    /// Parses source and records class-helper name resolution for subsequent queries.
    pub fn parse(
        source: impl Into<std::sync::Arc<str>>,
        source_kind: SourceKind,
    ) -> Result<Self, ExtractionError> {
        let source = source.into();
        let (program, base) = parse_program(&source, source_kind)?;
        let bindings = Bindings::collect(&program);
        Ok(Self { source, program, base, bindings })
    }

    /// Extracts candidates from the source text supplied to [`Self::parse`].
    pub fn candidates(&self) -> Result<Vec<ExtractedCandidate<'_>>, ExtractionError> {
        collect_candidates(&self.program, self.base, &self.bindings, &self.source, true)
    }

    /// Returns a static class list at the specified original source byte offset, if any.
    #[must_use]
    pub fn static_class_list_at_offset(&self, offset: u32) -> Option<String> {
        let mut visitor =
            ClassListVisitor { base: self.base, offset, bindings: &self.bindings, result: None };
        self.program.visit_with(&mut visitor);
        visitor.result
    }
}

/// Returns the static class list at `offset`: the content of a JSX `class`/`className`
/// attribute whose class literal contains the offset, or the static string arguments of a known
/// class helper call (`clsx`, `cn`, `cva`, ...) when the offset is inside a class literal. The
/// hovered branch contributes to the helper preview together with unconditional literals.
/// Returns `None` for dynamic or missing class lists.
///
/// `Ok(None)` is authoritative: the source parsed, so absence means there is no static class list
/// at that position. `Err` means the source did not parse and callers may fall back to heuristic
/// detection for transient editor states.
pub fn static_class_list_at_offset(
    source: &str,
    source_kind: SourceKind,
    offset: u32,
) -> Result<Option<String>, ExtractionError> {
    Ok(ParsedSource::parse(source, source_kind)?.static_class_list_at_offset(offset))
}

fn parse_program(
    source: &str,
    source_kind: SourceKind,
) -> Result<(swc_ecma_ast::Program, BytePos), ExtractionError> {
    validate_source_len(source.len()).map_err(ExtractionError::source_too_large)?;
    let source_map: Lrc<SourceMap> = Default::default();
    let file = source_map
        .new_source_file(FileName::Custom("windrust-input".to_owned()).into(), source.to_owned());
    let base = file.start_pos;
    let lexer =
        Lexer::new(source_kind.syntax(), Default::default(), StringInput::from(&*file), None);
    preflight(source, source_kind, base, lexer.clone())?;
    let mut parser = Parser::new_from(lexer);
    let program = parser.parse_program().map_err(|error| {
        ExtractionError::parse(
            format!("failed to parse source: {:?}", error.kind()),
            source_offset(error.span(), base),
        )
    })?;

    if let Some(error) = parser.take_errors().into_iter().next() {
        return Err(ExtractionError::parse(
            format!("failed to parse source: {:?}", error.kind()),
            source_offset(error.span(), base),
        ));
    }
    Ok((program, base))
}

fn preflight<'a>(
    source: &'a str,
    source_kind: SourceKind,
    base: BytePos,
    mut lexer: Lexer<'a>,
) -> Result<(), ExtractionError> {
    const LIMIT: usize = 64;
    if source.len() <= LIMIT
        || source
            .bytes()
            .filter(|byte| byte.is_ascii_whitespace() || b"()[]{}!~+-*/%&|^<>=?.".contains(byte))
            .take(LIMIT + 1)
            .count()
            <= LIMIT
    {
        return Ok(());
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DelimiterContext {
        Expression,
        ControlHeader,
        ControlBlock,
    }
    let mut stack: Vec<(u8, usize, DelimiterContext)> = Vec::new();
    let mut jsx_parents: Vec<usize> = Vec::new();
    let mut jsx_tags: Vec<(bool, usize)> = Vec::new();
    let jsx = matches!(source_kind, SourceKind::Jsx | SourceKind::Tsx);
    let mut operators = 0usize;
    let mut expression_end = false;
    let mut member_name = false;
    let mut control_header_pending = false;
    let mut control_block_depth = None;
    while let Some(token) = lexer.next() {
        let Some(start) = token.span.lo.0.checked_sub(base.0).map(|value| value as usize) else {
            continue;
        };
        let Some(end) = token.span.hi.0.checked_sub(base.0).map(|value| value as usize) else {
            continue;
        };
        if end <= start {
            break;
        }
        let Some(text) = source.get(start..end) else { continue };
        let after_member = std::mem::take(&mut member_name);
        let in_tag = jsx_tags.last().is_some_and(|(_, depth)| *depth == stack.len());
        let in_children = !in_tag && jsx_parents.last() == Some(&stack.len());
        if jsx && !in_tag && (!expression_end || in_children) && matches!(text, "<" | "</") {
            if let Some(closing) = jsx_tag_start(&source[start..]) {
                if !closing {
                    if jsx_parents.len() >= LIMIT {
                        return Err(ExtractionError::nesting_limit(start));
                    }
                    jsx_parents.push(stack.len());
                }
                jsx_tags.push((closing, stack.len()));
                operators = 0;
                expression_end = false;
                continue;
            }
        }
        if in_tag && text != "{" {
            if matches!(text, ">" | "/>") {
                let (closing, _) = jsx_tags.pop().expect("inside JSX tag");
                if closing
                    || text == "/>"
                    || source.as_bytes().get(start.wrapping_sub(1)) == Some(&b'/')
                {
                    jsx_parents.pop();
                }
                operators = 0;
                expression_end = true;
                if jsx_parents.last() == Some(&stack.len())
                    && jsx_tags.last().is_none_or(|(_, depth)| *depth != stack.len())
                {
                    lexer = lexer_from(source, source_kind, base, jsx_text_end(source, end));
                    expression_end = false;
                }
            }
            continue;
        }
        if token.had_line_break
            && expression_end
            && !after_member
            && starts_independent_statement(text)
        {
            operators = 0;
            expression_end = false;
        }
        let awaiting_control_header = std::mem::take(&mut control_header_pending);
        if awaiting_control_header && text == "await" {
            control_header_pending = true;
            expression_end = false;
            continue;
        }
        let control_header = awaiting_control_header && text == "(";
        let control_block =
            control_block_depth.take().is_some_and(|depth| text == "{" && depth == stack.len());
        let opener = match text {
            "(" => Some(b')'),
            "[" => Some(b']'),
            "{" => Some(b'}'),
            _ if text.starts_with('`') && text.ends_with("${") => Some(b'`'),
            _ => None,
        };
        if let Some(close) = opener {
            if expression_end && matches!(text, "(" | "[") {
                operators += 1;
                if operators > LIMIT {
                    return Err(ExtractionError::nesting_limit(start));
                }
            }
            if stack.len() >= LIMIT {
                return Err(ExtractionError::nesting_limit(start));
            }
            let context = if control_header {
                DelimiterContext::ControlHeader
            } else if control_block {
                DelimiterContext::ControlBlock
            } else {
                DelimiterContext::Expression
            };
            stack.push((close, operators, context));
            operators = 0;
            expression_end = false;
            continue;
        }
        if matches!(text, ")" | "]" | "}") {
            if let Some((close, outer, context)) = stack.last().copied() {
                if text.as_bytes()[0] == close || (text == "}" && close == b'`') {
                    stack.pop();
                    operators = if context == DelimiterContext::ControlBlock { 0 } else { outer };
                    expression_end = context == DelimiterContext::Expression;
                    if context == DelimiterContext::ControlHeader {
                        control_block_depth = Some(stack.len());
                    }
                    if close == b'`' {
                        let mut cursor = end;
                        let bytes = source.as_bytes();
                        while cursor < bytes.len() {
                            match bytes[cursor] {
                                b'\\' => cursor = (cursor + 2).min(bytes.len()),
                                b'`' => {
                                    cursor += 1;
                                    break;
                                }
                                b'$' if bytes.get(cursor + 1) == Some(&b'{') => {
                                    cursor += 2;
                                    stack.push((b'`', operators, DelimiterContext::Expression));
                                    operators = 0;
                                    expression_end = false;
                                    break;
                                }
                                _ => cursor += 1,
                            }
                        }
                        lexer = lexer_from(source, source_kind, base, cursor);
                    } else if jsx_parents.last() == Some(&stack.len())
                        && jsx_tags.last().is_none_or(|(_, depth)| *depth != stack.len())
                    {
                        lexer = lexer_from(source, source_kind, base, jsx_text_end(source, end));
                        expression_end = false;
                    }
                }
            }
            continue;
        }
        if matches!(text, ";" | ",")
            || (!after_member
                && matches!(
                    text,
                    "const" | "let" | "var" | "function" | "class" | "import" | "export"
                ))
        {
            operators = 0;
            expression_end = false;
        } else if !after_member
            && matches!(
                text,
                "." | "?."
                    | "!"
                    | "~"
                    | "+"
                    | "-"
                    | "++"
                    | "--"
                    | "*"
                    | "/"
                    | "%"
                    | "**"
                    | "&&"
                    | "||"
                    | "??"
                    | "&"
                    | "|"
                    | "^"
                    | "=="
                    | "==="
                    | "!="
                    | "!=="
                    | "<"
                    | ">"
                    | "<="
                    | ">="
                    | "<<"
                    | ">>"
                    | ">>>"
                    | "="
                    | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "?"
                    | "=>"
                    | "in"
                    | "instanceof"
                    | "as"
                    | "satisfies"
                    | "typeof"
                    | "void"
                    | "delete"
                    | "new"
                    | "await"
            )
        {
            operators += 1;
            if operators > LIMIT {
                return Err(ExtractionError::nesting_limit(start));
            }
            member_name = matches!(text, "." | "?.");
            expression_end = matches!(text, "++" | "--") && expression_end;
        } else {
            control_header_pending = !after_member
                && matches!(text, "if" | "while" | "for" | "switch" | "catch" | "with");
            expression_end = !control_header_pending
                && !matches!(text, "const" | "let" | "var" | "return" | "throw" | "case" | "else");
        }
    }
    Ok(())
}

fn starts_independent_statement(text: &str) -> bool {
    !matches!(text, "in" | "instanceof" | "as" | "satisfies")
        && text.chars().next().is_some_and(|character| {
            character.is_alphanumeric() || matches!(character, '_' | '$' | '\\' | '\'' | '"')
        })
}

fn lexer_from(source: &str, source_kind: SourceKind, base: BytePos, offset: usize) -> Lexer<'_> {
    Lexer::new(
        source_kind.syntax(),
        Default::default(),
        StringInput::new(
            &source[offset..],
            BytePos(base.0 + offset as u32),
            BytePos(base.0 + source.len() as u32),
        ),
        None,
    )
}

fn jsx_text_end(source: &str, start: usize) -> usize {
    source.as_bytes()[start..]
        .iter()
        .position(|byte| matches!(byte, b'<' | b'{'))
        .map_or(source.len(), |offset| start + offset)
}

fn jsx_tag_start(source: &str) -> Option<bool> {
    let rest = source.strip_prefix('<')?;
    let (closing, rest) = rest.strip_prefix('/').map_or((false, rest), |rest| (true, rest));
    if rest.starts_with('>') {
        return Some(closing);
    }
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !(first.is_alphabetic() || matches!(first, '_' | '$')) {
        return None;
    }
    let end = chars
        .find(|(_, character)| {
            !(character.is_alphanumeric() || matches!(character, '_' | '$' | '-' | '.' | ':'))
        })
        .map_or(rest.len(), |(index, _)| index);
    rest[end..]
        .chars()
        .next()
        .filter(|character| character.is_whitespace() || matches!(character, '>' | '/'))
        .map(|_| closing)
}

fn source_offset(span: SwcSpan, base: BytePos) -> Option<u32> {
    span.lo.0.checked_sub(base.0)
}

struct CandidateVisitor<'source, 'bindings> {
    source: &'source str,
    base: BytePos,
    bindings: &'bindings Bindings,
    include_jsx: bool,
    candidates: Vec<ExtractedCandidate<'source>>,
    error: Option<ExtractionError>,
}

impl<'source, 'bindings> CandidateVisitor<'source, 'bindings> {
    fn new(
        source: &'source str,
        base: BytePos,
        bindings: &'bindings Bindings,
        include_jsx: bool,
    ) -> Self {
        Self { source, base, bindings, include_jsx, candidates: Vec::new(), error: None }
    }

    fn finish(mut self) -> Result<Vec<ExtractedCandidate<'source>>, ExtractionError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.candidates.sort_by_key(|candidate| (candidate.span().start(), candidate.span().end()));
        Ok(self.candidates)
    }

    fn add_literal(&mut self, span: SwcSpan, js_escape: bool) -> Result<(), ExtractionError> {
        let (start, end) = self.source_range(span)?;
        let (content_start, content_end) = strip_literal_delimiters(self.source, start, end);
        self.add_scan_region(content_start, content_end, js_escape)
    }

    fn record_error(&mut self, result: Result<(), ExtractionError>) {
        if let Err(error) = result {
            self.error.get_or_insert(error);
        }
    }

    fn add_scan_region(
        &mut self,
        start: usize,
        end: usize,
        js_escape: bool,
    ) -> Result<(), ExtractionError> {
        let region = self
            .source
            .get(start..end)
            .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
        let scan_input = if js_escape {
            let Some(input) = stable_literal_scan_input(region) else { return Ok(()) };
            input
        } else {
            Cow::Borrowed(region)
        };
        for token in scan_checked(&scan_input).map_err(ExtractionError::source_too_large)? {
            let local_start = usize::try_from(token.span().start())
                .map_err(|_| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
            let local_end = usize::try_from(token.span().end())
                .map_err(|_| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
            let absolute_start = start
                .checked_add(local_start)
                .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
            let absolute_end = start
                .checked_add(local_end)
                .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
            let raw = self
                .source
                .get(absolute_start..absolute_end)
                .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(absolute_start).ok()))?;
            let span = Span::new(
                u32::try_from(absolute_start).map_err(|_| ExtractionError::invalid_span(None))?,
                u32::try_from(absolute_end).map_err(|_| ExtractionError::invalid_span(None))?,
            )
            .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(absolute_start).ok()))?;
            self.candidates.push(ExtractedCandidate::new(raw, span));
        }
        Ok(())
    }

    fn source_range(&self, span: SwcSpan) -> Result<(usize, usize), ExtractionError> {
        let start = span
            .lo
            .0
            .checked_sub(self.base.0)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or_else(|| ExtractionError::invalid_span(None))?;
        let end = span
            .hi
            .0
            .checked_sub(self.base.0)
            .and_then(|offset| usize::try_from(offset).ok())
            .ok_or_else(|| ExtractionError::invalid_span(u32::try_from(start).ok()))?;
        if start > end || self.source.get(start..end).is_none() {
            return Err(ExtractionError::invalid_span(u32::try_from(start).ok()));
        }
        Ok((start, end))
    }
}

#[derive(Debug, Default)]
struct Bindings {
    aliases: BTreeMap<String, String>,
    namespaces: BTreeSet<String>,
    shadowed: BTreeMap<String, Vec<SwcSpan>>,
}

impl Bindings {
    fn collect(program: &Program) -> Self {
        let mut collector =
            BindingCollector { bindings: Self::default(), scopes: vec![(program.span(), true)] };
        program.visit_with(&mut collector);
        // Retain only names which could be used as class helpers.
        let aliases = &collector.bindings.aliases;
        let namespaces = &collector.bindings.namespaces;
        collector.bindings.shadowed.retain(|name, _| {
            is_known_helper(name) || aliases.contains_key(name) || namespaces.contains(name)
        });
        collector.bindings
    }

    fn helper(&self, call: &CallExpr) -> Option<&str> {
        let Callee::Expr(callee) = &call.callee else {
            return None;
        };
        match callee.as_ref() {
            Expr::Ident(identifier) => {
                let name = identifier.sym.as_ref();
                if self.is_shadowed(name, identifier.span) {
                    return None;
                }
                self.aliases.get(name).map(String::as_str).or_else(|| known_helper(name))
            }
            Expr::Member(member) => {
                let Expr::Ident(namespace) = member.obj.as_ref() else { return None };
                let name = namespace.sym.as_ref();
                if !self.namespaces.contains(name) || self.is_shadowed(name, namespace.span) {
                    return None;
                }
                match &member.prop {
                    MemberProp::Ident(property) => known_helper(property.sym.as_ref()),
                    MemberProp::Computed(property) => {
                        if let Expr::Lit(Lit::Str(property)) = property.expr.as_ref() {
                            return property.value.as_str().and_then(known_helper);
                        }
                        None
                    }
                    MemberProp::PrivateName(_) => None,
                }
            }
            _ => None,
        }
    }

    fn is_shadowed(&self, name: &str, location: SwcSpan) -> bool {
        self.shadowed.get(name).is_some_and(|scopes| {
            scopes.iter().any(|scope| scope.lo <= location.lo && location.hi <= scope.hi)
        })
    }
}

struct BindingCollector {
    bindings: Bindings,
    scopes: Vec<(SwcSpan, bool)>,
}

impl BindingCollector {
    fn with_scope(&mut self, span: SwcSpan, function: bool, visit: impl FnOnce(&mut Self)) {
        self.scopes.push((span, function));
        visit(self);
        self.scopes.pop();
    }

    fn add(&mut self, name: &str, function_scope: bool) {
        if let Some((span, _)) =
            self.scopes.iter().rev().find(|(_, function)| !function_scope || *function)
        {
            self.bindings.shadowed.entry(name.to_owned()).or_default().push(*span);
        }
    }

    fn pattern(&mut self, pattern: &Pat, function_scope: bool) {
        match pattern {
            Pat::Ident(binding) => self.add(binding.id.sym.as_ref(), function_scope),
            Pat::Array(array) => {
                for value in array.elems.iter().flatten() {
                    self.pattern(value, function_scope);
                }
            }
            Pat::Rest(rest) => self.pattern(&rest.arg, function_scope),
            Pat::Assign(assign) => self.pattern(&assign.left, function_scope),
            Pat::Object(object) => {
                for property in &object.props {
                    match property {
                        ObjectPatProp::KeyValue(property) => {
                            self.pattern(&property.value, function_scope)
                        }
                        ObjectPatProp::Assign(property) => {
                            self.add(property.key.id.sym.as_ref(), function_scope)
                        }
                        ObjectPatProp::Rest(property) => {
                            self.pattern(&property.arg, function_scope)
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Visit for BindingCollector {
    fn visit_import_decl(&mut self, node: &ImportDecl) {
        if node.type_only {
            return;
        }
        for specifier in &node.specifiers {
            match specifier {
                ImportSpecifier::Named(named) if !named.is_type_only => {
                    let imported = named.imported.as_ref().map_or_else(
                        || named.local.sym.to_string(),
                        |name| name.atom().to_string(),
                    );
                    if is_known_helper(&imported) {
                        self.bindings.aliases.insert(named.local.sym.to_string(), imported);
                    } else {
                        self.add(named.local.sym.as_ref(), false);
                    }
                }
                ImportSpecifier::Default(default) => {
                    let module = node.src.value.as_str().unwrap_or_default();
                    let local_cn = default.local.sym.as_ref() == "cn"
                        && (module.starts_with("./")
                            || module.starts_with("../")
                            || module.starts_with("@/")
                            || module.starts_with("~/")
                            || module.starts_with('/'));
                    if let Some(helper) = default_import_helper(module).or(local_cn.then_some("cn"))
                    {
                        self.bindings
                            .aliases
                            .insert(default.local.sym.to_string(), helper.to_owned());
                    } else {
                        self.add(default.local.sym.as_ref(), false);
                    }
                }
                ImportSpecifier::Namespace(namespace) => {
                    self.bindings.namespaces.insert(namespace.local.sym.to_string());
                }
                _ => {}
            }
        }
    }

    fn visit_var_decl(&mut self, node: &VarDecl) {
        for binding in &node.decls {
            self.pattern(&binding.name, node.kind == VarDeclKind::Var);
        }
        node.visit_children_with(self);
    }

    fn visit_fn_decl(&mut self, node: &FnDecl) {
        self.add(node.ident.sym.as_ref(), false);
        node.visit_children_with(self);
    }

    fn visit_fn_expr(&mut self, node: &FnExpr) {
        self.with_scope(node.span(), true, |visitor| {
            if let Some(name) = &node.ident {
                visitor.add(name.sym.as_ref(), false);
            }
            node.visit_children_with(visitor);
        });
    }

    fn visit_class_decl(&mut self, node: &ClassDecl) {
        self.add(node.ident.sym.as_ref(), false);
        node.visit_children_with(self);
    }

    fn visit_function(&mut self, node: &Function) {
        self.with_scope(node.span, true, |visitor| {
            for parameter in &node.params {
                visitor.pattern(&parameter.pat, false);
            }
            node.visit_children_with(visitor);
        });
    }

    fn visit_arrow_expr(&mut self, node: &ArrowExpr) {
        self.with_scope(node.span, true, |visitor| {
            for parameter in &node.params {
                visitor.pattern(parameter, false);
            }
            node.visit_children_with(visitor);
        });
    }

    fn visit_catch_clause(&mut self, node: &CatchClause) {
        self.with_scope(node.span, false, |visitor| {
            if let Some(parameter) = &node.param {
                visitor.pattern(parameter, false);
            }
            node.visit_children_with(visitor);
        });
    }

    fn visit_constructor(&mut self, node: &Constructor) {
        self.with_scope(node.span, true, |visitor| {
            for parameter in &node.params {
                match parameter {
                    ParamOrTsParamProp::Param(parameter) => visitor.pattern(&parameter.pat, false),
                    ParamOrTsParamProp::TsParamProp(parameter) => match &parameter.param {
                        TsParamPropParam::Ident(binding) => {
                            visitor.add(binding.id.sym.as_ref(), false)
                        }
                        TsParamPropParam::Assign(assignment) => {
                            visitor.pattern(&assignment.left, false)
                        }
                    },
                }
            }
            node.visit_children_with(visitor);
        });
    }

    fn visit_for_stmt(&mut self, node: &ForStmt) {
        self.with_scope(node.span, false, |visitor| node.visit_children_with(visitor));
    }

    fn visit_for_in_stmt(&mut self, node: &ForInStmt) {
        self.with_scope(node.span, false, |visitor| node.visit_children_with(visitor));
    }

    fn visit_for_of_stmt(&mut self, node: &ForOfStmt) {
        self.with_scope(node.span, false, |visitor| node.visit_children_with(visitor));
    }

    fn visit_block_stmt(&mut self, node: &BlockStmt) {
        self.with_scope(node.span, false, |visitor| node.visit_children_with(visitor));
    }
}

const KNOWN_HELPERS: [&str; 7] = ["clsx", "classnames", "cn", "cva", "tv", "twJoin", "twMerge"];

fn known_helper(name: &str) -> Option<&'static str> {
    KNOWN_HELPERS.into_iter().find(|helper| *helper == name)
}

fn default_import_helper(module: &str) -> Option<&'static str> {
    match module {
        "clsx" => Some("clsx"),
        "classnames" | "classnames/bind" | "classnames/dedupe" => Some("classnames"),
        "class-variance-authority" => Some("cva"),
        "tailwind-merge" => Some("twMerge"),
        "tailwind-variants" => Some("tv"),
        _ => None,
    }
}

fn is_known_helper(name: &str) -> bool {
    KNOWN_HELPERS.contains(&name)
}

fn class_attribute(node: &JSXAttr) -> Option<&JSXAttrValue> {
    matches!(&node.name, JSXAttrName::Ident(name) if is_class_attribute_name(name.sym.as_ref()))
        .then_some(node.value.as_ref())
        .flatten()
}

fn is_class_attribute_name(name: &str) -> bool {
    matches!(name, "class" | "className")
}

#[derive(Clone, Copy)]
enum ClassLiteral<'a> {
    Identifier(SwcSpan, &'a str),
    Str(&'a Str),
    Template(&'a Tpl),
}

impl ClassLiteral<'_> {
    fn span(self) -> SwcSpan {
        match self {
            Self::Identifier(span, _) => span,
            Self::Str(value) => value.span,
            Self::Template(template) => template.span,
        }
    }

    fn content(self) -> Option<String> {
        match self {
            Self::Identifier(_, name) => Some(name.to_owned()),
            Self::Str(value) => value.value.as_str().map(ToOwned::to_owned),
            Self::Template(template) => {
                let mut content = String::new();
                for quasi in &template.quasis {
                    content.push_str(quasi.cooked.as_ref()?.as_str()?);
                }
                Some(content)
            }
        }
    }
}

fn unwrap_class_expression(mut expression: &Expr) -> &Expr {
    loop {
        expression = match expression {
            Expr::Paren(node) => &node.expr,
            Expr::TsAs(node) => &node.expr,
            Expr::TsConstAssertion(node) => &node.expr,
            Expr::TsTypeAssertion(node) => &node.expr,
            Expr::TsNonNull(node) => &node.expr,
            Expr::TsSatisfies(node) => &node.expr,
            _ => return expression,
        };
    }
}

fn direct_class_literal(expression: &Expr) -> Option<ClassLiteral<'_>> {
    match unwrap_class_expression(expression) {
        Expr::Lit(Lit::Str(value)) => Some(ClassLiteral::Str(value)),
        Expr::Tpl(template) if template.exprs.is_empty() => Some(ClassLiteral::Template(template)),
        _ => None,
    }
}

fn jsx_spread_class_values(expression: &Expr) -> impl Iterator<Item = &Expr> {
    let properties = match unwrap_class_expression(expression) {
        Expr::Object(object) => object.props.as_slice(),
        _ => &[],
    };
    properties.iter().filter_map(|property| {
        let PropOrSpread::Prop(property) = property else { return None };
        let Prop::KeyValue(property) = property.as_ref() else { return None };
        let name = match &property.key {
            PropName::Ident(key) => Some(key.sym.as_ref()),
            PropName::Str(key) => key.value.as_str(),
            _ => None,
        };
        name.filter(|name| is_class_attribute_name(name)).map(|_| property.value.as_ref())
    })
}

/// Finds statically visible identifier keys in class-valued Vue template object expressions.
///
/// Ranges refer to byte offsets in the original binding. Malformed expressions are ignored
/// so callers may continue extracting other template attributes.
pub fn vue_class_identifier_ranges(binding: &str) -> Vec<std::ops::Range<usize>> {
    let wrapped = format!("({binding})");
    let Ok((program, base)) = parse_program(&wrapped, SourceKind::TypeScript) else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    for statement in vue::top_level_statements(&program) {
        let swc_ecma_ast::Stmt::Expr(statement) = statement else { continue };
        visit_class_literals(
            &statement.expr,
            ObjectClasses::Keys,
            ClassPosition::Value,
            0,
            &mut |literal| {
                if let ClassLiteral::Identifier(span, name) = literal {
                    let Some(start) = span.lo.0.checked_sub(base.0 + 1) else { return };
                    let Some(end) = span.hi.0.checked_sub(base.0 + 1) else { return };
                    let range = start as usize..end as usize;
                    // Do not use escaped identifier spellings as literal class names.
                    if binding.get(range.clone()) == Some(name) {
                        ranges.push(range);
                    }
                }
            },
        );
    }
    ranges
}

#[derive(Clone, Copy)]
enum ObjectClasses {
    Ignore,
    Keys,
    Values,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassPosition {
    Value,
    ArraySpread,
}

impl ClassPosition {
    const fn for_argument(spread: bool) -> Self {
        if spread {
            Self::ArraySpread
        } else {
            Self::Value
        }
    }

    fn direct_literal(self, expression: &Expr) -> Option<ClassLiteral<'_>> {
        match self {
            Self::Value => direct_class_literal(expression),
            Self::ArraySpread => None,
        }
    }
}

// Follow expression positions that can produce class values. Generic AST traversal would also
// include strings used as conditions, arguments to unknown functions and callback bodies.
// For a spread, follow statically visible array branches, not unknown iterables or strings (whose
// elements would be characters, not class-list literals).
fn visit_class_literals<'a>(
    expression: &'a Expr,
    objects: ObjectClasses,
    position: ClassPosition,
    depth: usize,
    visit: &mut impl FnMut(ClassLiteral<'a>),
) {
    if depth == 64 {
        return;
    }
    let expression = unwrap_class_expression(expression);
    if let Some(literal) = position.direct_literal(expression) {
        visit(literal);
        return;
    }
    match expression {
        Expr::Cond(value) => {
            visit_class_literals(&value.cons, objects, position, depth + 1, visit);
            visit_class_literals(&value.alt, objects, position, depth + 1, visit);
        }
        Expr::Bin(value) if value.op == BinaryOp::LogicalAnd => {
            visit_class_literals(&value.right, objects, position, depth + 1, visit);
        }
        Expr::Bin(value)
            if matches!(value.op, BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) =>
        {
            visit_class_literals(&value.left, objects, position, depth + 1, visit);
            visit_class_literals(&value.right, objects, position, depth + 1, visit);
        }
        Expr::Array(array) => {
            for item in array.elems.iter().flatten() {
                let position = ClassPosition::for_argument(item.spread.is_some());
                visit_class_literals(&item.expr, objects, position, depth + 1, visit);
            }
        }
        Expr::Object(object) if position == ClassPosition::Value => {
            for property in &object.props {
                let PropOrSpread::Prop(property) = property else { continue };
                match (objects, property.as_ref()) {
                    (ObjectClasses::Keys, Prop::KeyValue(property)) => match &property.key {
                        PropName::Str(key) => visit(ClassLiteral::Str(key)),
                        PropName::Ident(key) => {
                            visit(ClassLiteral::Identifier(key.span, key.sym.as_ref()))
                        }
                        _ => {}
                    },
                    (ObjectClasses::Keys, Prop::Shorthand(key)) => {
                        visit(ClassLiteral::Identifier(key.span, key.sym.as_ref()));
                    }
                    (ObjectClasses::Values, Prop::KeyValue(property)) => {
                        visit_class_literals(&property.value, objects, position, depth + 1, visit)
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn helper_objects(helper: &str) -> ObjectClasses {
    match helper {
        "cva" | "tv" => ObjectClasses::Values,
        // Tailwind Merge's ClassNameValue supports nested arrays, not clsx-style dictionaries.
        "twJoin" | "twMerge" => ObjectClasses::Ignore,
        _ => ObjectClasses::Keys,
    }
}

impl Visit for CandidateVisitor<'_, '_> {
    fn visit_call_expr(&mut self, node: &CallExpr) {
        if let Some(helper) = self.bindings.helper(node) {
            let objects = helper_objects(helper);
            for argument in &node.args {
                let position = ClassPosition::for_argument(argument.spread.is_some());
                visit_class_literals(&argument.expr, objects, position, 0, &mut |literal| {
                    let result = self.add_literal(literal.span(), true);
                    self.record_error(result);
                });
            }
        }
        // A nested recognized helper or JSX class attribute is an independent class source.
        node.visit_children_with(self);
    }

    fn visit_jsx_attr_or_spread(&mut self, node: &JSXAttrOrSpread) {
        if let (true, JSXAttrOrSpread::SpreadElement(spread)) = (self.include_jsx, node) {
            for value in jsx_spread_class_values(&spread.expr) {
                self.add_jsx_class_expression(value);
            }
        }
        node.visit_children_with(self);
    }

    fn visit_jsx_attr(&mut self, node: &JSXAttr) {
        match self.include_jsx.then(|| class_attribute(node)).flatten() {
            Some(JSXAttrValue::Str(value)) => {
                let result = self.add_literal(value.span, false);
                self.record_error(result);
            }
            Some(JSXAttrValue::JSXExprContainer(container)) => {
                if let JSXExpr::Expr(expression) = &container.expr {
                    self.add_jsx_class_expression(expression);
                }
            }
            _ => {}
        }
        node.visit_children_with(self);
    }
}

impl CandidateVisitor<'_, '_> {
    fn add_jsx_class_expression(&mut self, expression: &Expr) {
        visit_class_literals(
            expression,
            ObjectClasses::Ignore,
            ClassPosition::Value,
            0,
            &mut |literal| {
                let result = self.add_literal(literal.span(), true);
                self.record_error(result);
            },
        );
    }
}

struct ClassListVisitor<'bindings> {
    base: BytePos,
    offset: u32,
    bindings: &'bindings Bindings,
    result: Option<String>,
}

impl ClassListVisitor<'_> {
    fn contains(&self, span: SwcSpan) -> bool {
        let start = span.lo.0.saturating_sub(self.base.0);
        let end = span.hi.0.saturating_sub(self.base.0);
        self.offset >= start && self.offset < end
    }

    fn hovered_jsx_class_expression(&self, expression: &Expr) -> Option<String> {
        let mut hovered = None;
        visit_class_literals(
            expression,
            ObjectClasses::Ignore,
            ClassPosition::Value,
            0,
            &mut |literal| {
                if self.contains(literal.span()) {
                    hovered = literal.content();
                }
            },
        );
        hovered
    }
}

impl Visit for ClassListVisitor<'_> {
    // Class-list results always contain the cursor. There is no need to walk
    // unrelated branches or revisit bindings, which are collected separately.
    fn visit_module_item(&mut self, node: &ModuleItem) {
        if self.result.is_none() && self.contains(node.span()) {
            node.visit_children_with(self);
        }
    }

    fn visit_stmt(&mut self, node: &Stmt) {
        if self.result.is_none() && self.contains(node.span()) {
            node.visit_children_with(self);
        }
    }

    fn visit_expr(&mut self, node: &Expr) {
        if self.result.is_none() && self.contains(node.span()) {
            node.visit_children_with(self);
        }
    }

    fn visit_jsx_attr_or_spread(&mut self, node: &JSXAttrOrSpread) {
        if let (None, JSXAttrOrSpread::SpreadElement(spread)) = (&self.result, node) {
            if self.contains(spread.expr.span()) {
                self.result = jsx_spread_class_values(&spread.expr)
                    .find_map(|value| self.hovered_jsx_class_expression(value));
            }
        }
        if self.result.is_none() && self.contains(node.span()) {
            node.visit_children_with(self);
        }
    }

    fn visit_jsx_attr(&mut self, node: &JSXAttr) {
        if self.result.is_none() {
            match class_attribute(node) {
                Some(JSXAttrValue::Str(value)) if self.contains(value.span) => {
                    self.result = ClassLiteral::Str(value).content();
                }
                Some(JSXAttrValue::JSXExprContainer(container))
                    if self.contains(container.span) =>
                {
                    if let JSXExpr::Expr(expression) = &container.expr {
                        self.result = self.hovered_jsx_class_expression(expression);
                    }
                }
                _ => {}
            }
        }
        if self.result.is_none() && self.contains(node.span()) {
            node.visit_children_with(self);
        }
    }

    fn visit_call_expr(&mut self, node: &CallExpr) {
        if self.result.is_none() && self.contains(node.span) {
            if let Some(helper) = self.bindings.helper(node) {
                let objects = helper_objects(helper);
                let mut parts = Vec::new();
                let mut hovered = false;
                for argument in &node.args {
                    let position = ClassPosition::for_argument(argument.spread.is_some());
                    if let Some(literal) = position.direct_literal(&argument.expr) {
                        if let Some(content) = literal.content() {
                            hovered |= self.contains(literal.span());
                            parts.push(content);
                        }
                    } else if self.contains(argument.expr.span()) {
                        visit_class_literals(
                            &argument.expr,
                            objects,
                            position,
                            0,
                            &mut |literal| {
                                if self.contains(literal.span()) {
                                    if let Some(content) = literal.content() {
                                        hovered = true;
                                        parts.push(content);
                                    }
                                }
                            },
                        );
                    }
                }
                if hovered && !parts.is_empty() {
                    self.result = Some(parts.join(" "));
                }
            }
        }
        if self.result.is_none() && self.contains(node.span) {
            node.visit_children_with(self);
        }
    }
}

// Replace JS whitespace escapes with space bytes of the same length so unchanged
// candidates keep exact source spans. A non-whitespace escape or line continuation
// changes the candidate spelling; don't pass an unrepresentable literal to the compiler.
fn stable_literal_scan_input(source: &str) -> Option<Cow<'_, str>> {
    let mut masked = None::<Vec<u8>>;
    let mut cursor = 0;
    while let Some(relative) = source[cursor..].find('\\') {
        let escape = cursor + relative;
        let start = escape + 1;
        let first = source[start..].chars().next()?;
        let end = start + first.len_utf8();
        let (value, end) = match first {
            'x' => decode_hex_escape(source, end, 2).unwrap_or((first, end)),
            'u' if source.as_bytes().get(end) == Some(&b'{') => {
                let hex_start = end + 1;
                source[hex_start..]
                    .find('}')
                    .and_then(|length| {
                        let hex_end = hex_start + length;
                        let digits = &source[hex_start..hex_end];
                        decode_hex_digits(digits).map(|character| (character, hex_end + 1))
                    })
                    .unwrap_or((first, end))
            }
            'u' => decode_hex_escape(source, end, 4).unwrap_or((first, end)),
            'n' => ('\n', end),
            'r' => ('\r', end),
            't' => ('\t', end),
            'f' => ('\x0c', end),
            'v' => ('\x0b', end),
            // A line continuation is removed, not converted to whitespace.
            '\r' | '\n' | '\u{2028}' | '\u{2029}' => return None,
            _ => (first, end),
        };
        if !value.is_whitespace() && value != '\u{feff}' {
            return None;
        }
        masked.get_or_insert_with(|| source.as_bytes().to_vec())[escape..end].fill(b' ');
        cursor = end;
    }
    match masked {
        Some(bytes) => String::from_utf8(bytes).ok().map(Cow::Owned),
        None => Some(Cow::Borrowed(source)),
    }
}

fn decode_hex_escape(source: &str, start: usize, length: usize) -> Option<(char, usize)> {
    let end = start.checked_add(length)?;
    decode_hex_digits(source.get(start..end)?).map(|value| (value, end))
}

fn decode_hex_digits(digits: &str) -> Option<char> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().and_then(char::from_u32)
}

fn strip_literal_delimiters(source: &str, start: usize, end: usize) -> (usize, usize) {
    let Some(bytes) = source.get(start..end).map(str::as_bytes) else {
        return (start, end);
    };
    if bytes.len() >= 2
        && matches!(bytes[0], b'\'' | b'"' | b'`')
        && bytes[0] == bytes[bytes.len() - 1]
    {
        (start + 1, end - 1)
    } else {
        (start, end)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{extract, SourceKind};

    fn raws(source: &str, source_kind: SourceKind) -> Vec<&str> {
        extract(source, source_kind)
            .expect("source parses")
            .into_iter()
            .map(|candidate| candidate.raw())
            .collect()
    }

    #[test]
    fn extracts_jsx_attributes_and_helper_literals() {
        let source = r#"
            export function Card({ active }) {
                return <div className="flex p-4" title="text-red-500">
                    {clsx("rounded", active && "bg-red-500", `text-${"blue"}-500`)}
                </div>;
            }
        "#;

        assert_eq!(raws(source, SourceKind::Jsx), vec!["flex", "p-4", "rounded", "bg-red-500"]);
    }

    #[test]
    fn extracts_braced_jsx_class_values_and_keeps_one_occurrence_per_literal() {
        let source = r#"
            <main className={"flex"} title={"text-red-500"}>
                <div className={`rounded`} />
                <div className={check("text-blue-500") ? "p-4" : "p-8"} />
                <div className={clsx(active && "hidden")} />
            </main>
        "#;

        assert_eq!(raws(source, SourceKind::Jsx), vec!["flex", "rounded", "p-4", "p-8", "hidden"]);
    }

    #[test]
    fn extracts_only_class_values_from_inline_jsx_spreads() {
        let source = r#"
            const external = {className: "hidden"};
            <main {...({className: "flex p-4", title: "hover:p-9"} as const)} {...external}>
                <div {...{"class": active ? "grid" : "block", other: "p-6"}} />
                <div {...{ className: makeName("p-8"), "data-class": "p-7" }} />
            </main>
        "#;

        let candidates = extract(source, SourceKind::Tsx).unwrap();
        assert_eq!(
            candidates.iter().map(|c| c.raw()).collect::<Vec<_>>(),
            ["flex", "p-4", "grid", "block"]
        );
        for candidate in candidates {
            let span = candidate.span();
            assert_eq!(&source[span.start() as usize..span.end() as usize], candidate.raw());
        }
        assert!(super::extract_helper_candidates(source).unwrap().is_empty());
        let offset = source.find("flex p-4").unwrap() as u32;
        assert_eq!(
            super::static_class_list_at_offset(source, SourceKind::Tsx, offset).unwrap().as_deref(),
            Some("flex p-4"),
        );
    }

    #[test]
    fn extracts_statically_visible_array_spreads_in_class_helpers() {
        let source = r#"
            const dynamic = ["p-1"];
            clsx("flex", ...(["p-4", ...["gap-1"]] as const));
            clsx(...(check("p-10") ? ["grid"] : ["block"]));
            clsx(...(ready && ["inline"]), ...(fallback || ["p-8"]));
            clsx([...(fallback ?? [{ "rounded": active }])]);
            clsx(...dynamic, ..."p-2", ...factory("p-3"), ...(ready ? ["p-9"] : "p-6"));
        "#;

        assert_eq!(
            raws(source, SourceKind::TypeScript),
            ["flex", "p-4", "gap-1", "grid", "block", "inline", "p-8", "rounded", "p-9"]
        );
        let offset = source.find("gap-1").unwrap() as u32;
        assert_eq!(
            super::static_class_list_at_offset(source, SourceKind::TypeScript, offset)
                .unwrap()
                .as_deref(),
            Some("flex gap-1"),
        );
    }

    #[test]
    fn distinguishes_tailwind_merge_arrays_from_clsx_dictionaries() {
        let source = r#"
            import clsx from 'clsx';
            import { twJoin, twMerge } from 'tailwind-merge';
            twJoin(...["flex"], { "hidden": active }, ["inline", [{ "block": active }]]);
            twMerge({ "p-2": active }, ["p-4", { "p-6": active }], clsx({ "grid": active }));
        "#;

        let kind = SourceKind::TypeScript;
        assert_eq!(raws(source, kind), ["flex", "inline", "p-4", "grid"]);
        let parsed = super::ParsedSource::parse(source, kind).unwrap();
        for ignored in ["hidden", "block", "p-2", "p-6"] {
            let offset = source.find(ignored).unwrap() as u32;
            assert_eq!(parsed.static_class_list_at_offset(offset), None);
        }
        for included in ["flex", "inline", "p-4", "grid"] {
            let offset = source.find(included).unwrap() as u32;
            assert_eq!(parsed.static_class_list_at_offset(offset).as_deref(), Some(included));
        }
    }

    #[test]
    fn finds_class_lists_in_only_the_cursor_branch_of_a_large_parsed_module() {
        let mut source = String::from("import { clsx as classes } from 'clsx';\n");
        for index in 0..256 {
            source.push_str(&format!(
                "export const section{index} = () => <div data-name='outside' \
                 className={{classes('p-4', enabled && 'grid')}} />;\n"
            ));
        }
        let parsed = super::ParsedSource::parse(source.as_str(), SourceKind::Tsx).unwrap();
        for (class, expected) in [("p-4", "p-4"), ("grid", "p-4 grid")] {
            for (offset, _) in source.match_indices(class).step_by(127) {
                assert_eq!(
                    parsed.static_class_list_at_offset(offset as u32).as_deref(),
                    Some(expected)
                );
            }
        }
        for (offset, _) in source.match_indices("outside").step_by(127) {
            assert_eq!(parsed.static_class_list_at_offset(offset as u32), None);
        }
    }

    #[test]
    fn scans_nested_recognized_helpers_without_scanning_unrelated_arguments() {
        let source = r#"
            clsx(
                translate("p-4"), () => "p-8", isReady("p-10") && "p-2",
                { "grid": compare("p-12") }, twMerge("p-6"),
            );
        "#;

        assert_eq!(raws(source, SourceKind::JavaScript), vec!["p-2", "grid", "p-6"]);
    }

    #[test]
    fn resolves_default_and_namespace_imports_without_ignoring_shadows() {
        let source = r#"
            import cx from 'clsx';
            import * as utilities from './utilities';
            import cn from 'unrelated';
            cx('p-4');
            utilities.cn('gap-4');
            utilities['clsx']('grid');
            cn('hidden');
            function local(cx, utilities) { cx('flex'); utilities.cn('inline'); }
        "#;
        let candidates = extract(source, SourceKind::JavaScript).unwrap();
        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["p-4", "gap-4", "grid"]
        );
    }

    #[test]
    fn reports_typed_errors_from_helper_fragments() {
        let error = super::extract_helper_candidates("const broken = ;").unwrap_err();
        assert_eq!(*error.kind(), super::ExtractionErrorKind::Parse);
        assert!(error.offset().is_some());
    }

    #[test]
    fn default_local_cn_imports_preserve_alias_and_shadowing_rules() {
        for path in ["./utils", "../utils", "@/lib/utils", "~/lib/utils", "/app/utils"] {
            let source =
                format!("import cn from '{path}'; cn('p-4'); function local(cn) {{ cn('p-8'); }}");
            assert_eq!(raws(&source, SourceKind::JavaScript), ["p-4"], "{path}");
        }
        assert!(
            raws("import cn from 'some-package'; cn('p-4');", SourceKind::JavaScript).is_empty()
        );
        assert!(
            raws("import other from './utils'; other('p-4');", SourceKind::JavaScript).is_empty()
        );
    }

    #[test]
    fn preflight_rejects_deep_syntax_without_blocking_flat_inputs() {
        for source in [
            format!("const x = {}0{};", "[".repeat(20_000), "]".repeat(20_000)),
            format!("const x = {}0{};", "(".repeat(20_000), ")".repeat(20_000)),
            format!("const x = {}true;", "!".repeat(200)),
            format!("const x = {}0;", "x+".repeat(200)),
            format!("const x = obj{};", ".value".repeat(200)),
            format!("const x = obj{};", "[0]".repeat(200)),
            format!("const x = fn{};", "()".repeat(200)),
            format!("const x = {}0{};", "`${".repeat(200), "}`".repeat(200)),
        ] {
            let error = extract(&source, SourceKind::JavaScript).unwrap_err();
            assert_eq!(error.kind(), &super::ExtractionErrorKind::NestingLimit);
            assert!((error.offset().unwrap() as usize) < source.len());
            let fallback = super::extract_helper_candidates(&source).unwrap_err();
            assert_eq!(fallback.kind(), &super::ExtractionErrorKind::NestingLimit);
        }
        let flat = format!("cn({});", vec!["'p-4'"; 120].join(","));
        assert_eq!(raws(&flat, SourceKind::JavaScript).len(), 120);
        let quoted = format!("const text = '{}'; cn('p-4');", "[".repeat(200));
        assert_eq!(raws(&quoted, SourceKind::JavaScript), ["p-4"]);
        let template = format!(
            "const text = `{} ${{'safe'}} {}`; cn('p-4');",
            "[".repeat(100),
            "]".repeat(100)
        );
        assert_eq!(raws(&template, SourceKind::JavaScript), ["p-4"]);
        let comment = format!("/* {} */ cn('p-4');", "(".repeat(200));
        assert_eq!(raws(&comment, SourceKind::JavaScript), ["p-4"]);
    }

    #[test]
    fn preflight_accepts_semicolonless_declarations_and_flat_jsx() {
        let declarations =
            (0..100).map(|index| format!("const x{index} = {index}\n")).collect::<String>();
        let source = format!("{declarations}cn('p-4')");
        assert_eq!(raws(&source, SourceKind::JavaScript), ["p-4"]);

        let siblings = r#"<span className="p-4" />"#.repeat(100);
        let source = format!("const view = <>{siblings}</>;");
        for kind in [SourceKind::Jsx, SourceKind::Tsx] {
            assert_eq!(raws(&source, kind), vec!["p-4"; 100]);
        }
        let mixed = r#"const view = <main>text with an apostrophe isn't code
            {items.map(x => <span className={x < limit ? "p-4" : "p-2"} />)}
            <><span className="flex" /></>
        </main>;"#;
        assert_eq!(raws(mixed, SourceKind::Tsx), ["p-4", "p-2", "flex"]);
    }

    #[test]
    fn preflight_accepts_flat_jsx_after_control_headers() {
        let attributes = (0..65).map(|index| format!(" prop{index}=\"x\"")).collect::<String>();
        let source = format!("if(flag) <div{attributes} />; cn('p-4');");
        for kind in [SourceKind::Jsx, SourceKind::Tsx] {
            assert_eq!(raws(&source, kind), ["p-4"], "{kind:?}");
        }
        for source in [
            format!("const x = fn{};", "()".repeat(80)),
            format!("const x = {}0{};", "(".repeat(80), ")".repeat(80)),
        ] {
            for kind in [SourceKind::Jsx, SourceKind::Tsx] {
                assert_eq!(
                    extract(&source, kind).unwrap_err().kind(),
                    &super::ExtractionErrorKind::NestingLimit
                );
            }
        }
    }

    #[test]
    fn preflight_resets_at_semicolonless_statements_and_control_blocks() {
        let assignments = format!("let n = 0\n{}cn('p-4')", "n += 1\n".repeat(65));
        assert_eq!(raws(&assignments, SourceKind::JavaScript), ["p-4"]);

        let controls = format!("{}cn('p-4')", "if(flag){}".repeat(66));
        assert_eq!(raws(&controls, SourceKind::JavaScript), ["p-4"]);
        for keyword in ["while", "for", "switch", "catch", "with"] {
            let source = match keyword {
                "for" => format!("{}cn('p-4')", "for(;flag;){}".repeat(66)),
                "catch" => format!("{}cn('p-4')", "try{}catch(error){}".repeat(66)),
                _ => format!("{}cn('p-4')", format!("{keyword}(flag){{}}").repeat(66)),
            };
            assert_eq!(raws(&source, SourceKind::JavaScript), ["p-4"], "{keyword}");
        }
        let asynchronous = format!(
            "async function f() {{{}cn('p-4')}}",
            "for await (const x of xs) {}".repeat(66)
        );
        assert_eq!(raws(&asynchronous, SourceKind::JavaScript), ["p-4"]);
    }

    #[test]
    fn preflight_preserves_limits_across_expression_continuations() {
        for source in [
            format!("const x = object{};", "\n.value".repeat(80)),
            format!("const x = functionCall{};", "\n()".repeat(80)),
            format!("const x = value{};", "\nin value".repeat(80)),
            format!("if (value{}) {{}}", "+value".repeat(80)),
            format!("const x = object{}\n`tag`{};", ".value".repeat(40), ".value".repeat(40)),
        ] {
            assert_eq!(
                extract(&source, SourceKind::JavaScript).unwrap_err().kind(),
                &super::ExtractionErrorKind::NestingLimit
            );
        }
        for operator in ["as", "satisfies"] {
            let source = format!("const x = value{};", format!("\n{operator}\nnumber").repeat(80));
            assert_eq!(
                extract(&source, SourceKind::TypeScript).unwrap_err().kind(),
                &super::ExtractionErrorKind::NestingLimit
            );
        }
    }

    #[test]
    fn jsx_depth_is_bounded_without_disabling_comparison_limits() {
        for kind in [SourceKind::Jsx, SourceKind::Tsx] {
            let nested = format!("const view = {}{};", "<div>".repeat(64), "</div>".repeat(64));
            assert!(extract(&nested, kind).is_ok());
            let excessive =
                format!("const view = {}<span />{};", "<div>".repeat(64), "</div>".repeat(64));
            assert_eq!(
                extract(&excessive, kind).unwrap_err().kind(),
                &super::ExtractionErrorKind::NestingLimit
            );
            let fragments =
                format!("const view = {}<span />{};", "<>".repeat(64), "</>".repeat(64));
            assert_eq!(
                extract(&fragments, kind).unwrap_err().kind(),
                &super::ExtractionErrorKind::NestingLimit
            );
        }
        let comparison = format!("const x = a{};", "<b".repeat(80));
        for kind in [SourceKind::JavaScript, SourceKind::Jsx, SourceKind::Tsx] {
            assert_eq!(
                extract(&comparison, kind).unwrap_err().kind(),
                &super::ExtractionErrorKind::NestingLimit
            );
        }
    }

    #[test]
    fn shadows_only_calls_inside_the_binding_scope() {
        let source = r#"
            import { cn as cx } from "./styles";
            function render(cn, { build: cx }) {
                cn("p-2");
                cx("p-4");
            }
            const wrapper = ({ clsx = fallback }) => clsx("p-6");
            { const [cn] = helpers; cn("p-8"); }
            for (const cn of helpers) { cn("p-14"); }
            class Child { constructor(cn) { cn("p-16"); } }
            cn("p-10");
            cx("p-12");
        "#;

        assert_eq!(raws(source, SourceKind::JavaScript), vec!["p-10", "p-12"]);
        let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
        assert_eq!(
            super::static_class_list_at_offset(source, SourceKind::JavaScript, offset)
                .expect("source parses"),
            None
        );
    }

    #[test]
    fn extracts_typescript_cva_configuration() {
        let source = r#"
            const button = cva("rounded", {
                variants: { size: { sm: "px-2 py-1" } },
                compoundVariants: [{ class: "font-bold" }],
            });
            const element = <button className={button({ size: "sm" })} />;
        "#;

        assert_eq!(raws(source, SourceKind::Tsx), vec!["rounded", "px-2", "py-1", "font-bold"]);
    }

    #[test]
    fn preserves_original_byte_spans() {
        let source = r#"const value = clsx('hover:bg-red-500/50');"#;
        let candidate = extract(source, SourceKind::JavaScript)
            .expect("source parses")
            .into_iter()
            .next()
            .expect("candidate exists");
        let start = usize::try_from(candidate.span().start()).expect("span fits");
        let end = usize::try_from(candidate.span().end()).expect("span fits");

        assert_eq!(&source[start..end], candidate.raw());
    }

    #[test]
    fn js_whitespace_escapes_split_literals_without_changing_candidate_spans() {
        let source = r#"clsx("p-2\np-4\tp-6\x20p-8\u{20}p-10\ p-12", `mt-2\rmt-4`);"#;
        let candidates = extract(source, SourceKind::JavaScript).expect("source parses");
        let expected = ["p-2", "p-4", "p-6", "p-8", "p-10", "p-12", "mt-2", "mt-4"];

        assert_eq!(
            candidates.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            expected
        );
        for candidate in candidates {
            let start = usize::try_from(candidate.span().start()).expect("span fits");
            let end = usize::try_from(candidate.span().end()).expect("span fits");
            assert_eq!(&source[start..end], candidate.raw());
        }
    }

    #[test]
    fn js_nonwhitespace_escapes_never_emit_incorrect_raw_candidates() {
        let source = r#"clsx("p-\x2d4", "p-\u{34}", "before:content-[\"x\"]", "p-4\\np-8",`p-\u0034`,
            "p-\
4", 'grid');"#;
        assert_eq!(raws(source, SourceKind::JavaScript), ["grid"]);
    }

    #[test]
    fn direct_jsx_attributes_still_follow_html_backslash_rules() {
        assert_eq!(raws(r#"<div className="p-4\np-8" />"#, SourceKind::Jsx), vec![r"p-4\np-8"]);
    }

    #[test]
    fn class_helpers_extract_identifier_keys_only_for_key_style_objects() {
        assert_eq!(
            raws(
                "clsx({active, hidden: false}); twMerge({ignored: flag}); cva({variant: 'flex'});",
                SourceKind::JavaScript
            ),
            ["active", "hidden", "flex"],
        );
    }

    #[test]
    fn ignores_dynamic_templates_and_unrelated_literals() {
        let source = r#"
            const className = `p-${size}`;
            const unrelated = "text-blue-500";
            const classes = clsx(`text-${tone}`, "p-8");
        "#;

        assert_eq!(raws(source, SourceKind::JavaScript), vec!["p-8"]);
    }

    #[test]
    fn does_not_treat_shadowed_helper_names_as_class_helpers() {
        let source = r#"
            function cn(value) { return encrypt(value); }
            cn("flex");
        "#;

        assert!(extract(source, SourceKind::JavaScript).expect("source parses").is_empty());
    }

    #[test]
    fn preserves_imported_helper_names() {
        let source = r#"
            import { cn as cx } from "./styles";
            cx("flex");
        "#;

        assert_eq!(raws(source, SourceKind::JavaScript), vec!["flex"]);
    }

    #[test]
    fn reports_invalid_syntax_without_panicking() {
        let error = extract("const = ;", SourceKind::JavaScript).expect_err("syntax is invalid");

        assert_eq!(error.kind(), &super::ExtractionErrorKind::Parse);
        assert!(error.offset().is_some());
    }

    #[test]
    fn finds_static_class_lists_at_offset() {
        let source = r#"const view = <div className="flex p-4" title="x" />;"#;
        let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
        let list = super::static_class_list_at_offset(source, SourceKind::Jsx, offset)
            .expect("source parses");

        assert_eq!(list.as_deref(), Some("flex p-4"));
    }

    #[test]
    fn finds_static_class_lists_in_braced_strings_and_templates() {
        for source in [
            r#"const view = <div className={"flex p-4"} />;"#,
            "const view = <div className={`flex\np-4`} />;",
        ] {
            let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
            let list = super::static_class_list_at_offset(source, SourceKind::Tsx, offset)
                .expect("source parses");

            assert!(list.is_some(), "static class list found in {source}");
        }
    }

    #[test]
    fn rejects_dynamic_class_lists_and_non_attribute_strings() {
        for source in [
            r#"const view = <div className={"flex " + kind} />;"#,
            r#"const view = <div className={`flex ${kind}`} />;"#,
            r#"const html = 'class="flex p-4"';"#,
        ] {
            let offset = u32::try_from(source.find("flex").expect("token exists")).expect("fits");
            let list = super::static_class_list_at_offset(source, SourceKind::Tsx, offset)
                .expect("source parses");

            assert_eq!(list, None, "no static class list in {source}");
        }
    }

    #[test]
    fn finds_joined_static_class_lists_in_helper_calls() {
        let source = r#"const classes = clsx("flex p-4", active && "hidden", `mt-2`);"#;
        let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
        let list = super::static_class_list_at_offset(source, SourceKind::JavaScript, offset)
            .expect("source parses");

        assert_eq!(list.as_deref(), Some("flex p-4 mt-2"));
    }

    #[test]
    fn helper_call_previews_respect_shadowing_and_dynamic_positions() {
        let shadowed = r#"function cn(value) { return value; }
cn("flex p-4");"#;
        let offset = u32::try_from(shadowed.find("p-4").expect("token exists")).expect("fits");
        assert_eq!(
            super::static_class_list_at_offset(shadowed, SourceKind::JavaScript, offset)
                .expect("source parses"),
            None
        );

        let dynamic = r#"const classes = clsx("flex p-4", active && kind);"#;
        let offset = u32::try_from(dynamic.find("kind").expect("token exists")).expect("fits");
        assert_eq!(
            super::static_class_list_at_offset(dynamic, SourceKind::JavaScript, offset)
                .expect("source parses"),
            None
        );
    }

    #[test]
    fn helper_previews_unwrap_parentheses_and_type_assertions() {
        let source = r#"const classes = clsx(("flex p-4"), `mt-2` as const);"#;
        let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
        let list = super::static_class_list_at_offset(source, SourceKind::TypeScript, offset)
            .expect("source parses");

        assert_eq!(list.as_deref(), Some("flex p-4 mt-2"));
    }

    #[test]
    fn helper_preview_includes_the_hovered_logical_or_conditional_class_only() {
        let source = r#"
            clsx("flex" satisfies string, active && "p-4", color ?? "p-8", choice ? "p-10" : "p-12");
        "#;
        for (token, expected) in [
            ("flex", Some("flex")),
            ("p-4", Some("flex p-4")),
            ("p-8", Some("flex p-8")),
            ("p-10", Some("flex p-10")),
            ("p-12", Some("flex p-12")),
            ("active", None),
        ] {
            let offset = u32::try_from(source.find(token).expect("token exists")).expect("fits");
            let list = super::static_class_list_at_offset(source, SourceKind::TypeScript, offset)
                .expect("source parses");

            assert_eq!(list.as_deref(), expected, "hovering {token}");
        }
    }

    #[test]
    fn finds_class_lists_in_jsx_passed_as_prop() {
        let source = r#"const view = <Layout content={<div className="flex p-4" />} />;"#;
        let offset = u32::try_from(source.find("p-4").expect("token exists")).expect("fits");
        let list = super::static_class_list_at_offset(source, SourceKind::Tsx, offset)
            .expect("source parses");

        assert_eq!(list.as_deref(), Some("flex p-4"));
    }

    proptest! {
        #[test]
        fn arbitrary_js_input_never_panics(source in any::<String>()) {
            match extract(&source, SourceKind::JavaScript) {
                Ok(candidates) => for candidate in candidates {
                    let span = candidate.span();
                    prop_assert_eq!(source.get(span.start() as usize..span.end() as usize), Some(candidate.raw()));
                },
                Err(error) => if let Some(offset) = error.offset() {
                    prop_assert!((offset as usize) <= source.len());
                }
            }
        }
    }
}
