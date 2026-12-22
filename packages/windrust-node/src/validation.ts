import type {
  BuildResult, CandidateInput, CapabilityResult, CompileStats, Diagnostic, ExplanationResult,
  SourceDirective, StylesheetResult, ValidationResult
} from "./index.js";

const CANDIDATE_KEYS = new Set(["raw", "start", "end", "extractionMode", "htmlAttribute"]);
const EXTRACTION_MODES = new Set(["text", "static", "ast", "hybrid"]);
const BROWSER_TARGETS = ["modern", "evergreen", "safari-15", "safari15", "legacy"];

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function exact(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  return isRecord(value) && Object.keys(value).length === keys.length
    && keys.every(key => Object.hasOwn(value, key));
}

function u32(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 0xffff_ffff;
}

function positiveU16(value: unknown): boolean {
  return u32(value) && value > 0 && value <= 0xffff;
}

function arrayOf(value: unknown, validItem: (item: unknown) => boolean): boolean {
  if (!Array.isArray(value)) return false;
  for (const item of value) if (!validItem(item)) return false;
  return true;
}

function text(value: unknown): value is string {
  return typeof value === "string";
}

function nullableText(value: unknown): boolean {
  return value === null || text(value);
}

export function validateCandidateInputs(
  candidates: unknown, content: string, operation: "update" | "extract" = "update"
): asserts candidates is readonly CandidateInput[] {
  if (!Array.isArray(candidates)) throw new TypeError("candidate inputs must be an array");
  if (operation === "update" && candidates.length > 100_000) {
    throw new RangeError("source update exceeds 100000 candidates");
  }
  if (candidates.length === 0) return;
  let byteLength = 0;
  for (let index = 0; index < content.length; index++) {
    const codePoint = content.codePointAt(index)!;
    byteLength += codePoint <= 127 ? 1 : codePoint <= 2047 ? 2 : codePoint <= 65535 ? 3 : 4;
    if (codePoint > 65535) index++;
  }
  for (const candidate of candidates) {
    if (!isRecord(candidate)) throw new TypeError("invalid candidate input");
    const unexpectedKey = Object.keys(candidate).find(key => !CANDIDATE_KEYS.has(key));
    if (unexpectedKey !== undefined) {
      throw new TypeError(`unknown candidate input field \`${unexpectedKey}\``);
    }
    if (!Object.hasOwn(candidate, "raw") || !Object.hasOwn(candidate, "start") || !Object.hasOwn(candidate, "end")
      || typeof candidate.raw !== "string" || !u32(candidate.start) || !u32(candidate.end)
      || candidate.start > candidate.end || candidate.end > byteLength
      || (candidate.htmlAttribute !== undefined && typeof candidate.htmlAttribute !== "boolean")
      || (candidate.extractionMode !== undefined
        && (typeof candidate.extractionMode !== "string" || !EXTRACTION_MODES.has(candidate.extractionMode)))) {
      throw new TypeError("invalid candidate input");
    }
  }
}

export function isArrayBuffer(value: unknown): value is ArrayBuffer {
  if (typeof ArrayBuffer === "undefined") return false;
  const getter = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength")?.get;
  try {
    if (!getter) return false;
    Reflect.apply(getter, value, []);
    return true;
  } catch {
    return false;
  }
}

function isWasmModule(value: unknown): boolean {
  try {
    if (typeof WebAssembly === "undefined" || typeof WebAssembly.Module?.exports !== "function") return false;
    WebAssembly.Module.exports(value as WebAssembly.Module);
    return true;
  } catch {
    return false;
  }
}

function isRegExp(value: unknown): boolean {
  if (value === RegExp.prototype) return false;
  const getter = Object.getOwnPropertyDescriptor(RegExp.prototype, "source")?.get;
  try {
    if (!getter) return false;
    Reflect.apply(getter, value, []);
    return true;
  } catch {
    return false;
  }
}

function validModuleSource(value: unknown): boolean {
  return (typeof value === "string" && value.trim().length > 0)
    || (typeof URL !== "undefined" && value instanceof URL)
    || (typeof ArrayBuffer !== "undefined"
      && ((isArrayBuffer(value) || ArrayBuffer.isView(value)) && value.byteLength > 0))
    || isWasmModule(value)
    || (typeof Request !== "undefined" && value instanceof Request)
    || (typeof Response !== "undefined" && value instanceof Response);
}

/** Validates adapter options before constructing or initializing a compiler. */
export function validateCompilerOptions(
  options: unknown, adapter: "node" | "wasm" | "vite" | "bun"
): void {
  if (!isRecord(options)) throw new TypeError(`${adapter} compiler options must be an object`);
  const common = ["pretty", "config", "browserTarget"];
  const extra = adapter === "wasm" ? ["moduleSource"] : ["native"];
  if (adapter === "vite") extra.push("virtualModuleId", "include");
  if (adapter === "bun") extra.push("specifier", "serveEntrypoints", "debug");
  const unexpected = Object.keys(options).find(key => !common.includes(key) && !extra.includes(key));
  if (unexpected !== undefined) {
    const label = adapter === "wasm" ? "WASM" : adapter;
    throw new TypeError(`unknown ${label} compiler option \`${unexpected}\``);
  }
  const allowedNull = adapter === "wasm";
  for (const [key, type] of [["pretty", "boolean"], ["config", "string"]] as const) {
    const value = options[key];
    if (value !== undefined && !(allowedNull && value === null) && typeof value !== type) {
      throw new TypeError(`${adapter} compiler ${key} must be a ${type}`);
    }
  }
  const target = options.browserTarget;
  if (target !== undefined && !(allowedNull && target === null)
    && (typeof target !== "string" || !BROWSER_TARGETS.includes(target))) {
    throw new TypeError(`unknown browser target \`${String(target)}\``);
  }
  if (options.native !== undefined && typeof options.native !== "function") {
    throw new TypeError(`${adapter} compiler native must be a function`);
  }
  if (options.moduleSource !== undefined && !validModuleSource(options.moduleSource)) {
    throw new TypeError("invalid WASM compiler moduleSource");
  }
  if (options.virtualModuleId !== undefined && !nonBlank(options.virtualModuleId)) {
    throw new TypeError("Vite virtualModuleId must be a non-empty string");
  }
  if (options.include !== undefined && !arrayOf(options.include, isRegExp)) {
    throw new TypeError("Vite include must be an array of regular expressions");
  }
  if (options.specifier !== undefined && !nonBlank(options.specifier)) {
    throw new TypeError("Bun specifier must be a non-empty string");
  }
  if (options.serveEntrypoints !== undefined
    && (!Array.isArray(options.serveEntrypoints) || options.serveEntrypoints.length === 0
      || !arrayOf(options.serveEntrypoints, nonBlank))) {
    throw new TypeError("Bun serveEntrypoints must be a non-empty array of paths");
  }
  if (options.debug !== undefined && typeof options.debug !== "boolean") {
    throw new TypeError("Bun debug must be a boolean");
  }
}

function nonBlank(value: unknown): value is string {
  return typeof value === "string" && value.trim() !== "";
}

function requiredNumber(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error("native compiler returned a non-numeric stat");
  }
  return value;
}

function optionalString(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (!text(value)) throw new Error("native compiler returned a non-string diagnostic field");
  return value;
}

function optionalSeverity(value: unknown): Diagnostic["severity"] {
  if (value === undefined || value === null) return undefined;
  if (value === "error" || value === "warning" || value === "note" || value === "help") return value;
  throw new Error("native compiler returned an invalid diagnostic severity");
}

function normalizeDiagnostic(value: unknown): Diagnostic {
  if (!isRecord(value) || !text(value.code) || !text(value.message)) {
    throw new Error("native compiler returned an invalid diagnostic");
  }
  const start = value.start == null ? undefined : value.start;
  const end = value.end == null ? undefined : value.end;
  if ((start === undefined) !== (end === undefined)
    || (start !== undefined && (!u32(start) || !u32(end) || start > end))) {
    throw new Error("native compiler returned an invalid diagnostic span");
  }
  const diagnostic: {
    severity?: Diagnostic["severity"]; code: string; message: string; source?: string;
    start?: number; end?: number; help?: string; explanation?: string; suggestions?: string[];
  } = {
    severity: optionalSeverity(value.severity), code: value.code, message: value.message,
    source: optionalString(value.source), start: start as number | undefined,
    end: end as number | undefined, help: optionalString(value.help)
  };
  const explanation = optionalString(value.explanation);
  if (explanation !== undefined) diagnostic.explanation = explanation;
  if (value.suggestions != null) {
    if (!arrayOf(value.suggestions, text)) throw new Error("native compiler returned invalid diagnostic suggestions");
    diagnostic.suggestions = value.suggestions as string[];
  }
  return diagnostic;
}

function normalizeStats(value: unknown): CompileStats {
  if (!isRecord(value)) throw new Error("native compiler returned invalid build stats");
  return {
    sourcesScanned: requiredNumber(value.sourcesScanned), bytesScanned: requiredNumber(value.bytesScanned),
    candidatesFound: requiredNumber(value.candidatesFound), uniqueCandidates: requiredNumber(value.uniqueCandidates),
    candidatesParsed: requiredNumber(value.candidatesParsed), cacheHits: requiredNumber(value.cacheHits),
    rulesGenerated: requiredNumber(value.rulesGenerated), rulesRemoved: requiredNumber(value.rulesRemoved)
  };
}

export function normalizeBuildResult(value: unknown): BuildResult {
  if (!isRecord(value) || !text(value.css) || !Array.isArray(value.diagnostics)) {
    throw new Error("native compiler returned an invalid build result");
  }
  return { css: value.css, diagnostics: Array.from(value.diagnostics, normalizeDiagnostic), stats: normalizeStats(value.stats) };
}

export function normalizeStylesheetResult(value: unknown): StylesheetResult {
  if (!isRecord(value) || !text(value.css) || !Array.isArray(value.diagnostics)) {
    throw new Error("native compiler returned an invalid stylesheet result");
  }
  const plugins = value.plugins === undefined ? [] : value.plugins;
  const sources = value.sources === undefined ? [] : value.sources;
  if (!arrayOf(plugins, text)) throw new Error("native compiler returned invalid stylesheet build directives");
  if (!arrayOf(sources, item => isRecord(item) && (item.kind === "path" || item.kind === "inline") && text(item.value))) {
    throw new Error("native compiler returned invalid stylesheet source directives");
  }
  return {
    css: value.css, diagnostics: Array.from(value.diagnostics, normalizeDiagnostic),
    plugins: plugins as string[], sources: sources as SourceDirective[]
  };
}

export function parseIntrospection<T>(
  value: unknown, validShape: (value: unknown) => value is T, expectedCandidate?: string
): T {
  let result: unknown = value;
  if (typeof value === "string") {
    try { result = JSON.parse(value); }
    catch (error) { throw new SyntaxError("native compiler returned invalid introspection JSON", { cause: error }); }
  }
  if (!validShape(result) || (expectedCandidate !== undefined
    && (!isRecord(result) || result.candidate !== expectedCandidate.replace(/[\uD800-\uDFFF]/gu, "\uFFFD")))) {
    throw new TypeError("native compiler returned an invalid introspection result");
  }
  return result;
}

function span(value: unknown): boolean {
  return exact(value, ["start", "end"]) && u32(value.start) && u32(value.end) && value.start <= value.end;
}

function rankedSuggestion(value: unknown): boolean {
  return exact(value, ["candidate", "score", "reason"])
    && text(value.candidate) && u32(value.score) && text(value.reason);
}

function introspectionDiagnostic(value: unknown): boolean {
  return exact(value, ["severity", "code", "message", "span", "help", "explanation", "suggestions"])
    && text(value.severity) && ["error", "warning", "note", "help"].includes(value.severity)
    && text(value.code) && text(value.message) && nullableText(value.help) && nullableText(value.explanation)
    && (value.span === null || span(value.span)) && arrayOf(value.suggestions, rankedSuggestion);
}

function valueAst(value: unknown): boolean {
  if (!isRecord(value) || Object.keys(value).length !== 1) return false;
  if (Object.hasOwn(value, "Named")) return text(value.Named);
  const check = (item: unknown, keys: string[]): item is Record<string, unknown> => exact(item, keys);
  const arbitrary = value.Arbitrary;
  if (check(arbitrary, ["raw", "content"])) return text(arbitrary.raw) && text(arbitrary.content);
  const typed = value.TypedArbitrary;
  if (check(typed, ["raw", "hint", "content"])) return text(typed.raw) && text(typed.hint) && text(typed.content);
  const custom = value.CustomProperty;
  if (check(custom, ["raw", "hint", "name"])) return text(custom.raw) && nullableText(custom.hint) && text(custom.name);
  const fraction = value.Fraction;
  return check(fraction, ["numerator", "denominator"]) && text(fraction.numerator) && text(fraction.denominator);
}

function optionalValueAst(value: unknown): boolean {
  return value === null || valueAst(value);
}

function variantAst(value: unknown): boolean {
  if (!exact(value, ["raw", "kind"]) || !text(value.raw) || !isRecord(value.kind)
    || Object.keys(value.kind).length !== 1) return false;
  const named = value.kind.Named;
  if (exact(named, ["name", "value", "modifier"])) {
    return text(named.name) && optionalValueAst(named.value) && nullableText(named.modifier);
  }
  const arbitrary = value.kind.ArbitrarySelector;
  if (exact(arbitrary, ["selector"])) return text(arbitrary.selector);
  const atRule = value.kind.ArbitraryAtRule;
  return exact(atRule, ["name", "prelude"]) && text(atRule.name) && text(atRule.prelude);
}

function candidateAst(value: unknown): boolean {
  if (!exact(value, ["raw", "important", "variants", "utility"]) || !text(value.raw)
    || (value.important !== "None" && value.important !== "Important")
    || !arrayOf(value.variants, variantAst)
    || !exact(value.utility, ["raw", "negative", "family", "value", "modifier", "arbitrary_property"])) return false;
  const utility = value.utility;
  const property = utility.arbitrary_property;
  return text(utility.raw) && typeof utility.negative === "boolean" && text(utility.family)
    && optionalValueAst(utility.value) && optionalValueAst(utility.modifier)
    && (property === null || (exact(property, ["raw", "property", "value"])
      && text(property.raw) && text(property.property) && valueAst(property.value)));
}

function candidateResult(value: Record<string, unknown>): boolean {
  return text(value.candidate)
    && text(value.status)
    && ["Valid", "InvalidSyntax", "Unresolved", "UnsupportedBrowser", "Deprecated", "CompatibilityOnly"]
      .includes(value.status)
    && arrayOf(value.diagnostics, introspectionDiagnostic) && arrayOf(value.alternatives, rankedSuggestion);
}

export function isExplanation(value: unknown): value is ExplanationResult {
  return exact(value, ["candidate", "grammar_version", "parsed", "normalized", "status", "css", "diagnostics",
    "alternatives", "provenance", "compatibility", "browser_target"])
    && candidateResult(value) && positiveU16(value.grammar_version)
    && (value.parsed === null || candidateAst(value.parsed)) && text(value.normalized)
    && nullableText(value.css) && text(value.compatibility) && text(value.browser_target)
    && arrayOf(value.provenance, entry => exact(entry, ["kind", "key", "detail"])
      && text(entry.kind) && text(entry.key) && nullableText(entry.detail));
}

export function isValidation(value: unknown): value is ValidationResult {
  return exact(value, ["candidate", "valid", "status", "diagnostics", "alternatives"])
    && candidateResult(value) && typeof value.valid === "boolean";
}

function valueSchema(value: unknown): boolean {
  return exact(value, ["namespace", "required", "arbitrary", "allowed_values", "description"])
    && text(value.namespace) && typeof value.required === "boolean" && text(value.arbitrary)
    && arrayOf(value.allowed_values, text) && text(value.description);
}

function modifierSchema(value: unknown): boolean {
  return exact(value, ["supported", "required", "namespace", "kind", "arbitrary", "description"])
    && typeof value.supported === "boolean" && typeof value.required === "boolean"
    && text(value.namespace) && text(value.kind) && text(value.arbitrary) && text(value.description);
}

function utilityDescriptor(value: unknown): boolean {
  return exact(value, ["id", "names", "category", "description", "value_schema", "modifier_schema",
    "negative_policy", "arbitrary_policy", "theme_namespaces", "emitted_properties", "dependencies",
    "ordering_group", "examples", "docs_key", "stability"])
    && text(value.id) && arrayOf(value.names, text) && text(value.category) && text(value.description)
    && valueSchema(value.value_schema) && modifierSchema(value.modifier_schema)
    && text(value.negative_policy) && text(value.arbitrary_policy) && arrayOf(value.theme_namespaces, text)
    && arrayOf(value.emitted_properties, text) && arrayOf(value.dependencies, text) && u32(value.ordering_group)
    && arrayOf(value.examples, item => exact(item, ["candidate", "description"])
      && text(item.candidate) && text(item.description)) && text(value.docs_key) && text(value.stability);
}

function variantDescriptor(value: unknown): boolean {
  return exact(value, ["id", "names", "description", "composable", "ordering", "allowed_nesting",
    "compatibility_profile", "examples", "category"])
    && text(value.id) && arrayOf(value.names, text) && text(value.description)
    && typeof value.composable === "boolean" && u32(value.ordering) && arrayOf(value.allowed_nesting, text)
    && text(value.compatibility_profile) && arrayOf(value.examples, text) && text(value.category);
}

export function isCapabilities(value: unknown): value is CapabilityResult {
  return exact(value, ["schema_version", "grammar_version", "grammar", "compiler_version", "active_preset",
    "utilities", "variants", "theme", "diagnostics", "compatibility_profiles", "extraction_modes", "browser_target"])
    && positiveU16(value.schema_version) && positiveU16(value.grammar_version)
    && text(value.grammar) && text(value.compiler_version) && text(value.active_preset)
    && arrayOf(value.utilities, utilityDescriptor) && arrayOf(value.variants, variantDescriptor)
    && arrayOf(value.theme, item => exact(item, ["namespace", "key", "value"])
      && text(item.namespace) && text(item.key) && text(item.value))
    && arrayOf(value.diagnostics, item => exact(item, ["code", "severity", "explanation"])
      && text(item.code) && text(item.severity) && ["error", "warning", "note", "help"].includes(item.severity)
      && text(item.explanation))
    && arrayOf(value.compatibility_profiles, text) && arrayOf(value.extraction_modes, text)
    && text(value.browser_target);
}
