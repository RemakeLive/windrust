use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use swc_common::{BytePos, Span};
use swc_ecma_ast::{
    ArrowExpr, ArrowFunctionBody, BinaryOp, CallExpr, Callee, Class, Decl, Expr, ForHead, Function,
    ImportSpecifier, Lit, MemberProp, ModuleDecl, ModuleItem, ObjectPatProp, Pat, Program, Prop,
    PropName, PropOrSpread, Stmt, TsModuleDecl, VarDecl, VarDeclKind, VarDeclOrExpr,
};

use swc_ecma_visit::{Visit, VisitWith};

use crate::{
    parse_program, strip_literal_delimiters, Bindings, CandidateVisitor, ExtractedCandidate,
    ExtractionError, SourceKind,
};

const MAX_STATIC_DEPTH: usize = 64;

/// The source fragment that failed to parse during Vue class extraction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VueClassSource {
    /// The script setup block.
    Script,
    /// The zero-based index of the template binding supplied to the extractor.
    Binding(usize),
}

/// A typed parse failure and the source fragment to which its offset belongs.
#[derive(Debug, Eq, PartialEq)]
pub struct VueClassExtractionError {
    /// The fragment containing the reported byte location.
    pub source: VueClassSource,
    /// The underlying extraction error.
    pub error: ExtractionError,
}

impl std::fmt::Display for VueClassExtractionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(formatter)
    }
}

impl std::error::Error for VueClassExtractionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Finds script literals used by class bindings in a Vue script-setup block.
///
/// The returned byte ranges point into the script, excluding the quote delimiters.
pub fn vue_class_literal_ranges<'a>(
    script: &str,
    template_bindings: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<Range<usize>>, VueClassExtractionError> {
    extract_vue_setup(script, template_bindings).map(|result| result.ranges)
}

/// Static helper candidates and referenced class-literal ranges in a Vue setup script.
pub struct VueSetupExtraction<'s> {
    /// Candidates found in recognized helper calls, relative to the script.
    pub helpers: Vec<ExtractedCandidate<'s>>,
    /// Class-literal ranges referenced by template bindings, relative to the script.
    pub ranges: Vec<Range<usize>>,
}

/// Extracts Vue setup classes, trying TSX first and TypeScript on parse errors.
pub fn extract_vue_setup<'s, 'b>(
    script: &'s str,
    template_bindings: impl IntoIterator<Item = &'b str>,
) -> Result<VueSetupExtraction<'s>, VueClassExtractionError> {
    extract_vue_setup_impl(script, template_bindings, SourceKind::Tsx, Some(SourceKind::TypeScript))
}

/// Parses a Vue setup script using its declared source kind.
/// TypeScript falls back to TSX on parse errors.
pub fn extract_vue_setup_with_kind<'s, 'b>(
    script: &'s str,
    template_bindings: impl IntoIterator<Item = &'b str>,
    kind: SourceKind,
) -> Result<VueSetupExtraction<'s>, VueClassExtractionError> {
    let fallback = (kind == SourceKind::TypeScript).then_some(SourceKind::Tsx);
    extract_vue_setup_impl(script, template_bindings, kind, fallback)
}

fn extract_vue_setup_impl<'s, 'b>(
    script: &'s str,
    template_bindings: impl IntoIterator<Item = &'b str>,
    kind: SourceKind,
    fallback: Option<SourceKind>,
) -> Result<VueSetupExtraction<'s>, VueClassExtractionError> {
    let (program, base) = parse_program(script, kind)
        .or_else(|error| match (error.kind(), fallback) {
            (crate::ExtractionErrorKind::Parse, Some(fallback)) => parse_program(script, fallback),
            _ => Err(error),
        })
        .map_err(|error| VueClassExtractionError { source: VueClassSource::Script, error })?;
    let bindings = Bindings::collect(&program);
    let mut visitor = CandidateVisitor::new(script, base, &bindings, false);
    program.visit_with(&mut visitor);
    let helpers = visitor
        .finish()
        .map_err(|error| VueClassExtractionError { source: VueClassSource::Script, error })?;
    let mut expressions = Vec::new();
    for (index, binding) in template_bindings.into_iter().enumerate() {
        let wrapped = format!("({binding})");
        let (program, _) =
            parse_program(&wrapped, SourceKind::TypeScript).map_err(|mut error| {
                // The opening parenthesis is added by the extractor to disambiguate object literals.
                error.offset = error.offset.map(|offset| offset.saturating_sub(1));
                VueClassExtractionError { source: VueClassSource::Binding(index), error }
            })?;
        expressions.push(program);
    }
    let mut resolver = Resolver {
        script,
        base,
        declarations: declarations(&program),
        imports: VueImports::collect(&program),
        visited: BTreeMap::new(),
        ranges: BTreeSet::new(),
        local_scopes: Vec::new(),
    };
    for binding in &expressions {
        for statement in top_level_statements(binding) {
            if let Stmt::Expr(statement) = statement {
                resolver.visit(&statement.expr, 0, false);
            }
        }
    }
    Ok(VueSetupExtraction {
        helpers,
        ranges: resolver.ranges.into_iter().map(|(start, end)| start..end).collect(),
    })
}

#[derive(Clone)]
enum Binding<'a> {
    Value(&'a Expr),
    Destructured(&'a Expr, Box<[&'a str]>),
    Function(&'a Function),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Usage<'a> {
    Value,
    Call,
    Property(&'a [&'a str]),
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum VisitKind {
    Value,
    Call,
    Property(Box<[Box<str>]>),
}

struct Resolver<'a> {
    script: &'a str,
    base: BytePos,
    declarations: BTreeMap<&'a str, Binding<'a>>,
    imports: VueImports,
    visited: BTreeMap<(&'a str, VisitKind), usize>,
    ranges: BTreeSet<(usize, usize)>,
    local_scopes: Vec<BTreeSet<String>>,
}

#[derive(Default)]
struct VueImports {
    aliases: BTreeMap<String, String>,
    namespaces: BTreeSet<String>,
    blocked: BTreeSet<String>,
}

impl VueImports {
    fn collect(program: &Program) -> Self {
        let mut imports = Self::default();
        for statement in top_level_statements(program) {
            collect_local_declarations(std::slice::from_ref(statement), &mut imports.blocked);
            statement.visit_with(&mut HoistedVars(&mut imports.blocked));
        }
        let Program::Module(module) = program else { return imports };
        for item in &module.body {
            let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else { continue };
            if import.type_only {
                continue;
            }
            let is_vue = import.src.value.as_str() == Some("vue");
            for specifier in &import.specifiers {
                match specifier {
                    ImportSpecifier::Named(named) if !named.is_type_only => {
                        let name = named.local.sym.to_string();
                        let imported = named
                            .imported
                            .as_ref()
                            .map_or_else(|| name.clone(), |name| name.atom().to_string());
                        if is_vue && is_vue_helper(&imported) {
                            imports.aliases.insert(name, imported);
                        } else {
                            imports.blocked.insert(name);
                        }
                    }
                    ImportSpecifier::Namespace(namespace) => {
                        let name = namespace.local.sym.to_string();
                        if is_vue {
                            imports.namespaces.insert(name);
                        } else {
                            imports.blocked.insert(name);
                        }
                    }
                    ImportSpecifier::Default(default) => {
                        imports.blocked.insert(default.local.sym.to_string());
                    }
                    _ => {}
                }
            }
        }
        imports
    }
}

fn is_vue_helper(name: &str) -> bool {
    matches!(
        name,
        "ref"
            | "shallowRef"
            | "reactive"
            | "shallowReactive"
            | "readonly"
            | "shallowReadonly"
            | "unref"
            | "toRef"
            | "computed"
    )
}

impl<'s> Resolver<'s> {
    fn vue_helper<'a>(&'a self, call: &'a CallExpr) -> Option<&'a str> {
        let Callee::Expr(callee) = &call.callee else { return None };
        match callee.as_ref() {
            Expr::Ident(identifier) => {
                let name = identifier.sym.as_ref();
                if self.is_local(name)
                    || self.declarations.contains_key(name)
                    || self.imports.blocked.contains(name)
                {
                    return None;
                }
                self.imports
                    .aliases
                    .get(name)
                    .map(String::as_str)
                    .or_else(|| is_vue_helper(name).then_some(name))
            }
            Expr::Member(member) => {
                let Expr::Ident(namespace) = member.obj.as_ref() else { return None };
                let name = namespace.sym.as_ref();
                if self.is_local(name)
                    || self.declarations.contains_key(name)
                    || self.imports.blocked.contains(name)
                    || !self.imports.namespaces.contains(name)
                {
                    return None;
                }
                member_name(&member.prop).filter(|name| is_vue_helper(name))
            }
            _ => None,
        }
    }

    fn is_local(&self, name: &str) -> bool {
        self.local_scopes.iter().rev().any(|scope| scope.contains(name))
    }

    fn visit(&mut self, expression: &Expr, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        let mut next = |value: &Expr| self.visit(value, depth + 1, from_script);
        match expression {
            Expr::Paren(value) => next(&value.expr),
            Expr::TsAs(value) => next(&value.expr),
            Expr::TsConstAssertion(value) => next(&value.expr),
            Expr::TsSatisfies(value) => next(&value.expr),
            Expr::TsNonNull(value) => next(&value.expr),
            Expr::Cond(value) => {
                next(&value.cons);
                next(&value.alt);
            }
            Expr::Bin(value)
                if matches!(value.op, BinaryOp::LogicalOr | BinaryOp::NullishCoalescing) =>
            {
                next(&value.left);
                next(&value.right);
            }
            Expr::Bin(value) if value.op == BinaryOp::LogicalAnd => next(&value.right),
            Expr::Array(array) => {
                for value in array.elems.iter().flatten() {
                    next(&value.expr);
                }
            }
            Expr::Object(object) => {
                for property in &object.props {
                    match property {
                        PropOrSpread::Spread(spread) => {
                            self.visit(&spread.expr, depth + 1, from_script)
                        }
                        PropOrSpread::Prop(property) if from_script => match property.as_ref() {
                            Prop::KeyValue(property) => match &property.key {
                                PropName::Str(key) => self.record(key.span, true),
                                PropName::Ident(key) => self.record(key.span, false),
                                PropName::Computed(key) => self.visit(&key.expr, depth + 1, true),
                                _ => {}
                            },
                            Prop::Shorthand(key) => self.record(key.span, false),
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }
            Expr::Ident(identifier) => {
                self.resolve(identifier.sym.as_ref(), Usage::Value, depth + 1)
            }
            Expr::Member(member) => {
                if let Some(property) = member_name(&member.prop) {
                    self.visit_property(&member.obj, &[property], depth + 1, from_script);
                }
            }
            Expr::Call(call) => {
                if let Callee::Expr(callee) = &call.callee {
                    if let Expr::Ident(identifier) = callee.as_ref() {
                        let name = identifier.sym.as_ref();
                        if !self.is_local(name) && self.declarations.contains_key(name) {
                            self.resolve(name, Usage::Call, depth + 1);
                            return;
                        }
                    }
                }
                let helper = self.vue_helper(call).map(str::to_owned);
                let Some(argument) = call.args.first().filter(|arg| arg.spread.is_none()) else {
                    return;
                };
                match helper.as_deref() {
                    Some("computed") => self.visit_computed(&argument.expr, depth + 1, from_script),
                    Some("toRef") => self.visit_to_ref(call, depth + 1, from_script),
                    Some(_) => self.visit(&argument.expr, depth + 1, from_script),
                    None => {}
                }
            }
            Expr::Lit(Lit::Str(value)) if from_script => self.record(value.span, true),
            Expr::Tpl(value) if from_script && value.exprs.is_empty() => {
                self.record(value.span, true)
            }
            _ => {}
        }
    }

    fn resolve(&mut self, name: &str, usage: Usage<'_>, depth: usize) {
        if depth >= MAX_STATIC_DEPTH || self.is_local(name) {
            return;
        }
        let Some((&name, binding)) = self.declarations.get_key_value(name) else { return };
        let binding = binding.clone();
        let kind = match usage {
            Usage::Value => VisitKind::Value,
            Usage::Call => VisitKind::Call,
            Usage::Property(path) => {
                VisitKind::Property(path.iter().map(|name| (*name).into()).collect())
            }
        };
        // Stop cycles and duplicate expansion, but revisit a binding reached by a shorter
        // path because more of its descendants then fit within the depth limit.
        let best_depth = self.visited.entry((name, kind)).or_insert(MAX_STATIC_DEPTH);
        if depth >= *best_depth {
            return;
        }
        *best_depth = depth;
        let caller = std::mem::take(&mut self.local_scopes);
        match (binding, usage) {
            (Binding::Value(value), Usage::Value) => self.visit(value, depth, true),
            (Binding::Value(value), Usage::Call) => self.visit_callable(value, depth, true),
            (Binding::Function(function), Usage::Call) => {
                self.visit_function(function, depth, true)
            }
            (Binding::Value(value), Usage::Property(property)) => {
                self.visit_property(value, property, depth, true);
            }
            (Binding::Destructured(value, path), Usage::Value) => {
                self.visit_property(value, &path, depth, true);
            }
            (Binding::Destructured(value, path), Usage::Property(rest)) => {
                let joined = join_paths(&path, rest);
                self.visit_property(value, &joined, depth, true);
            }
            _ => {}
        }
        self.local_scopes = caller;
    }

    fn visit_property(&mut self, value: &Expr, path: &[&str], depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH || path.len() > MAX_STATIC_DEPTH - depth {
            return;
        }
        let Some((&name, rest)) = path.split_first() else {
            self.visit(value, depth, from_script);
            return;
        };
        match value {
            Expr::Ident(alias) => {
                self.resolve(alias.sym.as_ref(), Usage::Property(path), depth + 1)
            }
            Expr::Member(member) => {
                if let Some(previous) = member_name(&member.prop) {
                    let joined = join_paths(&[previous], path);
                    self.visit_property(&member.obj, &joined, depth + 1, from_script);
                }
            }
            Expr::Paren(value) => self.visit_property(&value.expr, path, depth + 1, from_script),
            Expr::TsAs(value) => self.visit_property(&value.expr, path, depth + 1, from_script),
            Expr::TsConstAssertion(value) => {
                self.visit_property(&value.expr, path, depth + 1, from_script)
            }
            Expr::TsSatisfies(value) => {
                self.visit_property(&value.expr, path, depth + 1, from_script)
            }
            Expr::TsNonNull(value) => {
                self.visit_property(&value.expr, path, depth + 1, from_script)
            }
            Expr::Call(call) => {
                let helper = self.vue_helper(call).map(str::to_owned);
                let Some(argument) = call.args.first().filter(|arg| arg.spread.is_none()) else {
                    return;
                };
                match helper.as_deref() {
                    Some("toRef") if name == "value" && rest.is_empty() => {
                        self.visit_to_ref(call, depth + 1, from_script);
                    }
                    Some("computed") if name == "value" && rest.is_empty() => {
                        self.visit_computed(&argument.expr, depth + 1, from_script)
                    }
                    Some("ref" | "shallowRef") if name == "value" => {
                        self.visit_property(&argument.expr, rest, depth + 1, from_script)
                    }
                    Some("unref") => {
                        if let Some(inner) = self.ref_inner(&argument.expr, depth + 1) {
                            self.visit_property(inner, path, depth + 1, from_script);
                        } else {
                            self.visit_property(&argument.expr, path, depth + 1, from_script);
                        }
                    }
                    Some("reactive" | "shallowReactive" | "readonly" | "shallowReadonly") => {
                        self.visit_property(&argument.expr, path, depth + 1, from_script)
                    }
                    _ => {}
                }
            }
            Expr::Object(object) => {
                for property in &object.props {
                    let PropOrSpread::Prop(property) = property else { continue };
                    match property.as_ref() {
                        Prop::KeyValue(property) if property_name(&property.key) == Some(name) => {
                            self.visit_property(&property.value, rest, depth + 1, from_script);
                        }
                        Prop::Shorthand(identifier) if identifier.sym.as_ref() == name => {
                            let usage =
                                if rest.is_empty() { Usage::Value } else { Usage::Property(rest) };
                            self.resolve(name, usage, depth + 1);
                        }
                        Prop::Getter(property)
                            if rest.is_empty() && property_name(&property.key) == Some(name) =>
                        {
                            self.visit_function(&property.function, depth + 1, from_script);
                        }
                        _ => {}
                    }
                }
            }
            _ if name == "value" && rest.is_empty() => self.visit(value, depth + 1, from_script),
            _ => {}
        }
    }

    fn ref_inner<'a>(&self, value: &'a Expr, depth: usize) -> Option<&'a Expr>
    where
        's: 'a,
    {
        if depth >= MAX_STATIC_DEPTH {
            return None;
        }
        match value {
            Expr::Ident(identifier) if !self.is_local(identifier.sym.as_ref()) => {
                match self.declarations.get(identifier.sym.as_ref())? {
                    Binding::Value(value) => self.ref_inner(value, depth + 1),
                    Binding::Function(_) | Binding::Destructured(..) => None,
                }
            }
            Expr::Paren(value) => self.ref_inner(&value.expr, depth + 1),
            Expr::TsAs(value) => self.ref_inner(&value.expr, depth + 1),
            Expr::TsNonNull(value) => self.ref_inner(&value.expr, depth + 1),
            Expr::TsSatisfies(value) => self.ref_inner(&value.expr, depth + 1),
            Expr::TsConstAssertion(value) => self.ref_inner(&value.expr, depth + 1),
            Expr::Call(call) if matches!(self.vue_helper(call), Some("ref" | "shallowRef")) => {
                call.args.first().filter(|arg| arg.spread.is_none()).map(|arg| arg.expr.as_ref())
            }
            _ => None,
        }
    }

    fn visit_to_ref(&mut self, call: &CallExpr, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        let Some(argument) = call.args.first().filter(|arg| arg.spread.is_none()) else { return };
        if call.args.len() == 1 {
            self.visit_to_ref_value(&argument.expr, depth + 1, from_script);
        } else if let Some(key) =
            call.args.get(1).filter(|arg| arg.spread.is_none()).and_then(|arg| {
                match arg.expr.as_ref() {
                    Expr::Lit(Lit::Str(value)) => value.value.as_str(),
                    _ => None,
                }
            })
        {
            self.visit_property(&argument.expr, &[key], depth + 1, from_script);
        }
    }

    fn visit_to_ref_value(&mut self, value: &Expr, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        match value {
            Expr::Paren(value) => self.visit_to_ref_value(&value.expr, depth + 1, from_script),
            Expr::TsAs(value) => self.visit_to_ref_value(&value.expr, depth + 1, from_script),
            Expr::TsNonNull(value) => self.visit_to_ref_value(&value.expr, depth + 1, from_script),
            Expr::TsSatisfies(value) => {
                self.visit_to_ref_value(&value.expr, depth + 1, from_script)
            }
            Expr::TsConstAssertion(value) => {
                self.visit_to_ref_value(&value.expr, depth + 1, from_script)
            }
            Expr::Arrow(_) | Expr::Fn(_) => self.visit_callable(value, depth + 1, from_script),
            Expr::Ident(identifier) => {
                self.resolve(identifier.sym.as_ref(), Usage::Call, depth + 1);
                self.resolve(identifier.sym.as_ref(), Usage::Value, depth + 1);
            }
            _ => self.visit(value, depth + 1, from_script),
        }
    }

    fn visit_callable(&mut self, value: &Expr, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        match value {
            Expr::Ident(identifier) => {
                self.resolve(identifier.sym.as_ref(), Usage::Call, depth + 1)
            }
            Expr::Arrow(arrow) if !arrow.is_async && !arrow.is_generator => {
                let mut locals = BTreeSet::new();
                for parameter in &arrow.params {
                    collect_pattern_names(parameter, &mut locals);
                }
                if let ArrowFunctionBody::FunctionBody(body) = arrow.body.as_ref() {
                    collect_local_declarations(&body.stmts, &mut locals);
                    body.stmts.visit_with(&mut HoistedVars(&mut locals));
                }
                self.local_scopes.push(locals);
                match arrow.body.as_ref() {
                    ArrowFunctionBody::Expr(value) => self.visit(value, depth + 1, from_script),
                    ArrowFunctionBody::FunctionBody(body) => {
                        for statement in &body.stmts {
                            self.visit_return(statement, depth + 1, from_script);
                        }
                    }
                }
                self.local_scopes.pop();
            }
            Expr::Fn(function) => self.visit_function(&function.function, depth + 1, from_script),
            _ => {}
        }
    }

    fn visit_computed(&mut self, value: &Expr, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        if let Expr::Object(object) = value {
            for property in &object.props {
                let PropOrSpread::Prop(property) = property else { continue };
                match property.as_ref() {
                    Prop::KeyValue(property) if property_name(&property.key) == Some("get") => {
                        self.visit_callable(&property.value, depth + 1, from_script)
                    }
                    Prop::Method(property) if property_name(&property.key) == Some("get") => {
                        self.visit_function(&property.function, depth + 1, from_script)
                    }
                    Prop::Getter(property) if property_name(&property.key) == Some("get") => {
                        self.visit_function(&property.function, depth + 1, from_script);
                    }
                    Prop::Shorthand(identifier) if identifier.sym.as_ref() == "get" => {
                        self.resolve("get", Usage::Call, depth + 1);
                    }
                    _ => {}
                }
            }
        } else {
            self.visit_callable(value, depth + 1, from_script);
        }
    }

    fn visit_function(&mut self, function: &Function, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        if !function.is_async && !function.is_generator {
            if let Some(body) = &function.body {
                let mut locals = BTreeSet::new();
                for parameter in &function.params {
                    collect_pattern_names(&parameter.pat, &mut locals);
                }
                collect_local_declarations(&body.stmts, &mut locals);
                body.stmts.visit_with(&mut HoistedVars(&mut locals));
                self.local_scopes.push(locals);
                for statement in &body.stmts {
                    self.visit_return(statement, depth + 1, from_script);
                }
                self.local_scopes.pop();
            }
        }
    }

    fn visit_return(&mut self, statement: &Stmt, depth: usize, from_script: bool) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        match statement {
            Stmt::Return(statement) => {
                if let Some(value) = &statement.arg {
                    self.visit(value, depth + 1, from_script);
                }
            }
            Stmt::If(statement) => {
                self.visit_return(&statement.cons, depth + 1, from_script);
                if let Some(alternative) = &statement.alt {
                    self.visit_return(alternative, depth + 1, from_script);
                }
            }
            Stmt::Block(block) => self.visit_block(&block.stmts, None, depth + 1, from_script),
            Stmt::While(statement) => self.visit_return(&statement.body, depth + 1, from_script),
            Stmt::DoWhile(statement) => self.visit_return(&statement.body, depth + 1, from_script),
            Stmt::Labeled(statement) => self.visit_return(&statement.body, depth + 1, from_script),
            Stmt::For(statement) => self.visit_loop_body(
                match &statement.init {
                    Some(VarDeclOrExpr::VarDecl(declaration)) => Some(declaration),
                    _ => None,
                },
                &statement.body,
                depth + 1,
                from_script,
            ),
            Stmt::ForIn(statement) => self.visit_loop_body(
                loop_declaration(&statement.left),
                &statement.body,
                depth + 1,
                from_script,
            ),
            Stmt::ForOf(statement) => self.visit_loop_body(
                loop_declaration(&statement.left),
                &statement.body,
                depth + 1,
                from_script,
            ),

            Stmt::Switch(statement) => {
                let mut locals = BTreeSet::new();
                for case in &statement.cases {
                    collect_local_declarations(&case.cons, &mut locals);
                }
                self.local_scopes.push(locals);
                for case in &statement.cases {
                    for statement in &case.cons {
                        self.visit_return(statement, depth + 1, from_script);
                    }
                }
                self.local_scopes.pop();
            }
            Stmt::Try(statement) => {
                self.visit_block(&statement.block.stmts, None, depth + 1, from_script);
                if let Some(handler) = &statement.handler {
                    self.visit_block(
                        &handler.body.stmts,
                        handler.param.as_ref(),
                        depth + 1,
                        from_script,
                    );
                }
                if let Some(finalizer) = &statement.finalizer {
                    self.visit_block(&finalizer.stmts, None, depth + 1, from_script);
                }
            }
            _ => {}
        }
    }

    fn visit_loop_body(
        &mut self,
        declaration: Option<&VarDecl>,
        body: &Stmt,
        depth: usize,
        from_script: bool,
    ) {
        if let Some(declaration) = declaration.filter(|var| var.kind != VarDeclKind::Var) {
            let mut locals = BTreeSet::new();
            for binding in &declaration.decls {
                collect_pattern_names(&binding.name, &mut locals);
            }
            self.local_scopes.push(locals);
            self.visit_return(body, depth, from_script);
            self.local_scopes.pop();
        } else {
            self.visit_return(body, depth, from_script);
        }
    }

    fn visit_block(
        &mut self,
        statements: &[Stmt],
        parameter: Option<&Pat>,
        depth: usize,
        from_script: bool,
    ) {
        if depth >= MAX_STATIC_DEPTH {
            return;
        }
        let mut locals = BTreeSet::new();
        if let Some(parameter) = parameter {
            collect_pattern_names(parameter, &mut locals);
        }
        collect_local_declarations(statements, &mut locals);
        self.local_scopes.push(locals);
        for statement in statements {
            self.visit_return(statement, depth, from_script);
        }
        self.local_scopes.pop();
    }

    fn record(&mut self, span: Span, quoted: bool) {
        let range = || {
            let start = usize::try_from(span.lo.0.checked_sub(self.base.0)?).ok()?;
            let end = usize::try_from(span.hi.0.checked_sub(self.base.0)?).ok()?;
            self.script.get(start..end)?;
            Some(if quoted {
                strip_literal_delimiters(self.script, start, end)
            } else {
                (start, end)
            })
        };
        if let Some(range) = range() {
            self.ranges.insert(range);
        }
    }
}

fn collect_pattern_names(pattern: &Pat, names: &mut BTreeSet<String>) {
    match pattern {
        Pat::Ident(ident) => {
            names.insert(ident.id.sym.to_string());
        }
        Pat::Array(array) => {
            for item in array.elems.iter().flatten() {
                collect_pattern_names(item, names);
            }
        }
        Pat::Rest(rest) => collect_pattern_names(&rest.arg, names),
        Pat::Assign(assign) => collect_pattern_names(&assign.left, names),
        Pat::Object(object) => {
            for item in &object.props {
                match item {
                    swc_ecma_ast::ObjectPatProp::KeyValue(value) => {
                        collect_pattern_names(&value.value, names)
                    }
                    swc_ecma_ast::ObjectPatProp::Assign(value) => {
                        names.insert(value.key.sym.to_string());
                    }
                    swc_ecma_ast::ObjectPatProp::Rest(value) => {
                        collect_pattern_names(&value.arg, names)
                    }
                }
            }
        }
        _ => {}
    }
}

struct HoistedVars<'a>(&'a mut BTreeSet<String>);

impl Visit for HoistedVars<'_> {
    fn visit_var_decl(&mut self, node: &VarDecl) {
        if node.kind == VarDeclKind::Var {
            for binding in &node.decls {
                collect_pattern_names(&binding.name, self.0);
            }
        }
    }

    fn visit_function(&mut self, _: &Function) {}

    fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}

    fn visit_class(&mut self, _: &Class) {}

    fn visit_expr(&mut self, _: &Expr) {}

    fn visit_ts_module_decl(&mut self, _: &TsModuleDecl) {}
}

fn loop_declaration(head: &ForHead) -> Option<&VarDecl> {
    match head {
        ForHead::VarDecl(declaration) => Some(declaration),
        _ => None,
    }
}

fn collect_local_declarations(statements: &[Stmt], names: &mut BTreeSet<String>) {
    for statement in statements {
        match statement {
            Stmt::Decl(Decl::Var(declaration)) => {
                for binding in &declaration.decls {
                    collect_pattern_names(&binding.name, names);
                }
            }
            Stmt::Decl(Decl::Fn(function)) => {
                names.insert(function.ident.sym.to_string());
            }
            Stmt::Decl(Decl::Class(class)) => {
                names.insert(class.ident.sym.to_string());
            }
            _ => {}
        }
    }
}

fn member_name(property: &MemberProp) -> Option<&str> {
    match property {
        MemberProp::Ident(name) => Some(name.sym.as_ref()),
        MemberProp::Computed(property) => match property.expr.as_ref() {
            Expr::Lit(Lit::Str(name)) => name.value.as_str(),
            _ => None,
        },
        MemberProp::PrivateName(_) => None,
    }
}

fn property_name(property: &PropName) -> Option<&str> {
    match property {
        PropName::Ident(name) => Some(name.sym.as_ref()),
        PropName::Str(name) => name.value.as_str(),
        _ => None,
    }
}

fn join_paths<'a>(first: &[&'a str], second: &[&'a str]) -> Vec<&'a str> {
    first.iter().chain(second).copied().collect()
}

fn record_declaration<'a>(
    pattern: &'a Pat,
    initializer: &'a Expr,
    path: &mut Vec<&'a str>,
    declarations: &mut BTreeMap<&'a str, Binding<'a>>,
) {
    if path.len() >= MAX_STATIC_DEPTH {
        return;
    }
    match pattern {
        Pat::Ident(identifier) => {
            let binding = if path.is_empty() {
                Binding::Value(initializer)
            } else {
                Binding::Destructured(initializer, path.clone().into_boxed_slice())
            };
            declarations.insert(identifier.id.sym.as_ref(), binding);
        }
        Pat::Object(object) => {
            for property in &object.props {
                match property {
                    ObjectPatProp::KeyValue(property) => {
                        if let Some(name) = property_name(&property.key) {
                            path.push(name);
                            record_declaration(&property.value, initializer, path, declarations);
                            path.pop();
                        }
                    }
                    ObjectPatProp::Assign(property) => {
                        let name = property.key.id.sym.as_ref();
                        path.push(name);
                        declarations.insert(
                            name,
                            Binding::Destructured(initializer, path.clone().into_boxed_slice()),
                        );
                        path.pop();
                    }
                    ObjectPatProp::Rest(_) => {}
                }
            }
        }
        Pat::Assign(pattern) => record_declaration(&pattern.left, initializer, path, declarations),
        _ => {}
    }
}

fn declarations(program: &Program) -> BTreeMap<&str, Binding<'_>> {
    let mut declarations = BTreeMap::new();
    for statement in top_level_statements(program) {
        match statement {
            Stmt::Decl(Decl::Var(declaration)) => {
                for binding in &declaration.decls {
                    if let Some(initializer) = &binding.init {
                        record_declaration(
                            &binding.name,
                            initializer,
                            &mut Vec::new(),
                            &mut declarations,
                        );
                    }
                }
            }
            Stmt::Decl(Decl::Fn(function)) => {
                declarations
                    .insert(function.ident.sym.as_ref(), Binding::Function(&function.function));
            }
            _ => {}
        }
    }
    declarations
}

pub(super) fn top_level_statements(program: &Program) -> Box<dyn Iterator<Item = &Stmt> + '_> {
    match program {
        Program::Script(script) => Box::new(script.body.iter()),
        Program::Module(module) => Box::new(module.body.iter().filter_map(|item| item.as_stmt())),
    }
}

#[cfg(test)]
mod tests {
    use super::{vue_class_literal_ranges, VueClassSource};
    use crate::ExtractionErrorKind;

    #[test]
    fn resolves_local_vue_refs_computed_aliases_and_return_branches() {
        let script = r#"
            let base = ref('text-élan');
            var alias = base;
            const map = { 'font-bold': enabled, hidden: !enabled };
            const palette = { selected: 'text-red-500', unrelated: 'sr-only' };
            function classes() {
                try {
                    switch (mode) {
                        case 'wide': return ['gap-4', alias];
                        default: return map;
                    }
                } catch { return 'p-4'; }
            }
            const aliasFunction = classes;
            const computedClass = computed(() => aliasFunction());
            const cycle = looped;
            const looped = cycle;
        "#;
        let ranges = vue_class_literal_ranges(script, ["[computedClass, palette.selected, cycle]"])
            .expect("Vue binding parses");
        let classes =
            ranges.iter().map(|range| script.get(range.clone()).unwrap()).collect::<Vec<_>>();
        assert_eq!(classes, ["text-élan", "font-bold", "hidden", "text-red-500", "gap-4", "p-4"]);
    }

    #[test]
    fn identifies_the_failed_vue_fragment() {
        let failure = vue_class_literal_ranges("const styles = ;", ["styles"]).unwrap_err();
        assert_eq!(failure.source, VueClassSource::Script);
        assert_eq!(*failure.error.kind(), ExtractionErrorKind::Parse);
        let failure =
            vue_class_literal_ranges("const styles = 'p-4';", ["styles", "styles +"]).unwrap_err();
        assert_eq!(failure.source, VueClassSource::Binding(1));
        assert_eq!(*failure.error.kind(), ExtractionErrorKind::Parse);
    }

    #[test]
    fn resolves_vue_imports_wrappers_and_computed_getters_selectively() {
        let script = r#"
            import { ref as r, computed as c, reactive as make, toRef } from 'vue';
            import * as Vue from 'vue';
            const state = make({ selected: 'p-4', unused: 'sr-only' });
            const selected = toRef(state, 'selected');
            const direct = r('flex');
            const nested = Vue.readonly(Vue.ref('grid'));
            const result = c({ get: () => 'gap-4', set: () => 'p-99' });
            const method = Vue.computed({ get() { return 'm-2' }, set(value) { return 'm-99' } });
            const helper = cn('rounded');
        "#;
        let setup = super::extract_vue_setup(
            script,
            ["[state.selected, selected.value, direct, nested.value, result, method]"],
        )
        .unwrap();
        let values = setup.ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
        assert_eq!(values, ["p-4", "flex", "grid", "gap-4", "m-2"]);
        assert_eq!(
            setup.helpers.iter().map(|candidate| candidate.raw()).collect::<Vec<_>>(),
            ["rounded"]
        );
        for candidate in &setup.helpers {
            let span = candidate.span();
            assert_eq!(&script[span.start() as usize..span.end() as usize], candidate.raw());
        }
    }

    #[test]
    fn unrelated_imports_and_local_declarations_block_vue_builtins() {
        for script in [
            "import { ref } from 'other'; const x = ref('p-4');",
            "const ref = transform; const x = ref('p-4');",
            "import * as Vue from 'other'; const x = Vue.ref('p-4');",
            "import { computed } from 'other'; const x = computed(() => 'p-4');",
            "const x = (ref) => ref('p-4');",
            "function x(ref) { return ref('p-4'); }",
            "function x() { const ref = other; return ref('p-4'); }",
        ] {
            let binding = if script.contains("function x(") || script.contains("(ref) =>") {
                "x()"
            } else {
                "x"
            };
            assert!(vue_class_literal_ranges(script, [binding]).unwrap().is_empty(), "{script}");
        }
    }

    #[test]
    fn to_ref_handles_single_argument_and_selected_object_property() {
        let script = r#"
            import { toRef, ref, reactive } from 'vue';
            const original = ref('p-4');
            const alias = toRef(original);
            const direct = toRef('grid');
            const value = toRef('flex');
            const map = reactive({ selected: 'm-2', other: 'sr-only' });
            const selected = toRef(map, 'selected');
            const dynamic = toRef(map, key);
        "#;
        let ranges = vue_class_literal_ranges(
            script,
            ["[alias, direct, value.value, selected.value, dynamic]"],
        )
        .unwrap();
        let values = ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
        assert_eq!(values, ["p-4", "grid", "flex", "m-2"]);
    }

    #[test]
    fn lexical_scopes_do_not_leak_into_global_initializers() {
        let script = r#"
            const styles = ref('p-4');
            function selected(ref) { return styles; }
            function blocked() {
                if (flag) { const ref = other; return ref('p-99'); }
                try { throw error; } catch ({ref}) { return ref('m-99'); }
                switch (value) { case 1: const ref = other; return ref('gap-99'); }
                return styles;
            }
        "#;
        let ranges = vue_class_literal_ranges(script, ["[selected(), blocked()]"]).unwrap();
        let values = ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
        assert_eq!(values, ["p-4"]);
        let script = "const {ref} = other; const x = ref('p-99');";
        assert!(vue_class_literal_ranges(script, ["x"]).unwrap().is_empty());
    }

    #[test]
    fn nested_var_declarations_shadow_helpers_only_in_their_function() {
        let script = r#"
            import { ref as r } from 'vue';
            function blocked() { if (flag) { var r = other; } return r('p-99'); }
            const arrow = () => { if (flag) { var {r} = other; } return r('m-99'); };
            function nested() { function inner() { var r = other; } return r('flex'); }
            const nestedArrow = () => { const inner = () => { var r = other; }; return r('grid'); };
            function lexical() { if (flag) { let r = other; } return r('p-4'); }
            function nestedClass() { class C { method() { var r = other; } } return r('m-2'); }
        "#;
        let ranges = vue_class_literal_ranges(
            script,
            ["[blocked(), arrow(), nested(), nestedArrow(), lexical(), nestedClass()]"],
        )
        .unwrap();
        let values = ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
        assert_eq!(values, ["flex", "grid", "p-4", "m-2"]);
    }

    #[test]
    fn resolves_only_selected_paths_through_vue_objects_and_destructuring() {
        let script = r#"
            const source = reactive({
                selected: 'p-4',
                nested: { available: 'm-2', ignored: 'm-99' },
                get computedClass() { const ignored = 'gap-99'; return 'gap-2'; },
                ignored() { return 'p-99'; },
            });
            const {selected, nested: {available: renamed}, computedClass: alias} = source;
            const {nested: object} = source;
            const nested = source.nested;
            const wrapped = ref(source.computedClass);
            const cyclic = reactive({nested: cyclic});
            const shadowCheck = {
                get item() {
                    if (flag) { var ref = other; }
                    return ref('p-98');
                }
            };
            function scopeCheck() {
                const source = other;
                return source.nested.available;
            }
            function destructureScopeCheck() {
                const object = other;
                return object.available;
            }
        "#;
        for (binding, expected) in [
            ("selected", "p-4"),
            ("renamed", "m-2"),
            ("alias", "gap-2"),
            ("object.available", "m-2"),
            ("nested.available", "m-2"),
            ("source.nested['available']", "m-2"),
            ("wrapped", "gap-2"),
        ] {
            let ranges = vue_class_literal_ranges(script, [binding]).unwrap();
            assert_eq!(
                ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>(),
                [expected],
                "{binding}"
            );
        }
        assert!(vue_class_literal_ranges(
            script,
            ["[source.ignored, source.nested[dynamic], cyclic.nested.missing, shadowCheck.item, scopeCheck(), destructureScopeCheck()]"]
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn module_scope_hoisted_var_blocks_vue_helpers() {
        let script = r#"
            import { ref as r } from 'vue';
            import * as Vue from 'vue';
            if (flag) { var r = other; }
            { var {Vue} = other; }
            { let ref = other; }
            function nested() { var ref = other; }
            const named = r('p-99');
            const namespace = Vue.ref('m-99');
            const builtin = ref('grid');
        "#;
        let ranges = vue_class_literal_ranges(script, ["[named, namespace, builtin]"]).unwrap();
        assert_eq!(ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>(), ["grid"]);
    }

    #[test]
    fn resolves_loop_and_label_returns_with_lexical_header_scope() {
        let script = r#"
            function classes() {
                outer: while (enabled) { return 'p-4'; }
                do { return 'm-2'; } while (flag);
                for (;;) { return 'gap-2'; }
                for (const ref of list) { return ref('p-99'); }
                for (const key in map) { return 'flex'; }
                for (let ref = other;;) { return ref('m-99'); }
                return ref('grid');
            }
        "#;
        let ranges = vue_class_literal_ranges(script, ["classes()"]).unwrap();
        assert_eq!(
            ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>(),
            ["p-4", "m-2", "gap-2", "flex", "grid"]
        );
    }

    #[test]
    fn nested_blocks_consume_one_depth_level_and_remain_bounded() {
        let nested = format!("{}return 'p-4';{}", "{".repeat(31), "}".repeat(31));
        for body in [
            nested.clone(),
            format!("try {{{nested}}} catch (error) {{ return 'grid'; }}"),
            format!("try {{ throw error; }} catch (error) {{{nested}}}"),
            format!("try {{}} finally {{{nested}}}"),
        ] {
            let script = format!("function classes() {{{body}}}");
            let ranges = vue_class_literal_ranges(&script, ["classes()"]).unwrap();
            let values = ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
            assert!(values.contains(&"p-4"), "{body}");
        }
        let deep =
            format!("function classes() {{{}return 'p-4';{}}}", "{".repeat(62), "}".repeat(62));
        assert!(vue_class_literal_ranges(&deep, ["classes()"]).unwrap().is_empty());
    }

    #[test]
    fn unref_properties_and_getter_forms_are_resolved_selectively() {
        let script = r#"
            import { ref, shallowRef, unref, toRef, computed } from 'vue';
            const original = ref({selected: 'p-4', unrelated: 'p-99'});
            const alias = original;
            const state = unref(alias);
            const plain = unref({selected: 'text-sm', unrelated: 'text-lg'});
            const shallow = shallowRef({selected: 'm-3', unrelated: 'm-99'});
            const shallowState = unref(shallow);
            const cycleA = cycleB;
            const cycleB = cycleA;
            const cyclicState = unref(cycleA);
            const get = () => 'grid';
            const getAlias = get;
            const classes = computed({get, set: () => 'm-99'});
            const getter = toRef(() => 'flex');
            const named = toRef(getAlias);
            const literal = toRef('gap-2');
            const wrapped = toRef((() => 'm-2'));
            const functionGetter = toRef(function() { return 'p-2'; });
        "#;
        let ranges = vue_class_literal_ranges(
            script,
            ["[state.selected, plain.selected, shallowState.selected, cyclicState.selected, \
               classes, getter.value, named, literal, wrapped, functionGetter]"],
        )
        .unwrap();
        let values = ranges.iter().map(|range| &script[range.clone()]).collect::<Vec<_>>();
        assert_eq!(values, ["p-4", "text-sm", "m-3", "grid", "flex", "gap-2", "m-2", "p-2"]);
    }
}
