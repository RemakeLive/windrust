import { createRequire } from "node:module";
import {
  isCapabilities, isExplanation, isRecord, isValidation, normalizeBuildResult,
  normalizeStylesheetResult, parseIntrospection, validateCandidateInputs, validateCompilerOptions
} from "./validation.js";

export { validateCompilerOptions } from "./validation.js";

/** A diagnostic returned by the Rust compiler. */
export interface Diagnostic {
  readonly severity?: "error" | "warning" | "note" | "help";
  readonly code: string;
  readonly message: string;
  readonly source?: string;
  readonly start?: number;
  readonly end?: number;
  readonly help?: string;
  readonly explanation?: string;
  readonly suggestions?: readonly string[];
}

/** Formats compiler diagnostics for build tool adapters. */
export function formatDiagnostic(diagnostic: Diagnostic, location?: string): string {
  const source = diagnostic.source ?? "<windrust>";
  const span = diagnostic.start === undefined
    ? ""
    : `:${diagnostic.start}-${diagnostic.end ?? diagnostic.start}`;
  const severity = diagnostic.severity ?? "error";
  const help = diagnostic.help ? `\n  help: ${diagnostic.help}` : "";
  const explanation = diagnostic.explanation ? `\n  explanation: ${diagnostic.explanation}` : "";
  const suggestions = diagnostic.suggestions?.length
    ? `\n  suggestions: ${diagnostic.suggestions.join(", ")}`
    : "";
  return `${location ?? source + span}: ${diagnostic.message} [${diagnostic.code}] (${severity})${help}${explanation}${suggestions}`;
}

/** Work counters returned by a compiler build. */
export interface CompileStats {
  readonly sourcesScanned: number;
  readonly bytesScanned: number;
  readonly candidatesFound: number;
  readonly uniqueCandidates: number;
  readonly candidatesParsed: number;
  readonly cacheHits: number;
  readonly rulesGenerated: number;
  readonly rulesRemoved: number;
}

/** A normalized result from one compiler build. */
export interface BuildResult {
  readonly css: string;
  readonly diagnostics: readonly Diagnostic[];
  readonly stats: CompileStats;
}

/** Result of transforming authored CSS through the native stylesheet layer. */
export interface StylesheetResult {
  readonly css: string;
  readonly diagnostics: readonly Diagnostic[];
  /** Declarative plugin configuration paths declared by the stylesheet. */
  readonly plugins: readonly string[];
  /** Explicit source-discovery directives declared by the stylesheet. */
  readonly sources: readonly SourceDirective[];
}

/** A source-discovery directive parsed by the native stylesheet layer. */
export interface SourceDirective {
  readonly kind: "path" | "inline";
  readonly value: string;
}

/** Errors for build adapters that do not execute stylesheet build directives. */
export function unsupportedStylesheetDirectives(
  result: Pick<StylesheetResult, "plugins" | "sources">, source: string
): Diagnostic[] {
  const diagnostics: Diagnostic[] = [];
  if (result.plugins.length > 0) diagnostics.push({
    severity: "error",
    code: "stylesheet.unsupported-plugin",
    message: "@plugin in stylesheets is not supported by this adapter",
    source,
    help: "Merge the plugin's declarative definitions into the adapter's config option, or use the WindRust CLI."
  });
  if (result.sources.length > 0) diagnostics.push({
    severity: "error",
    code: "stylesheet.unsupported-source",
    message: "@source in stylesheets is not supported by this adapter",
    source,
    help: "Register utilities through the host module graph or use the WindRust CLI."
  });
  return diagnostics;
}

/**
 * JSON-compatible payloads from the compiler bindings. The documented keys here
 * match the existing compiler schema, including its snake_case fields.
 */
export type IntrospectionResult = Readonly<Record<string, unknown>>;

export type ResolutionStatus =
  | "Valid" | "InvalidSyntax" | "Unresolved"
  | "UnsupportedBrowser" | "Deprecated" | "CompatibilityOnly";

export interface RankedSuggestion {
  readonly candidate: string;
  readonly score: number;
  readonly reason: string;
}

export interface IntrospectionDiagnostic {
  readonly severity: NonNullable<Diagnostic["severity"]>;
  readonly code: string;
  readonly message: string;
  readonly span: { readonly start: number; readonly end: number } | null;
  readonly help: string | null;
  readonly explanation: string | null;
  readonly suggestions: readonly RankedSuggestion[];
}

export type ExplanationResult = IntrospectionResult & {
  readonly candidate: string;
  readonly grammar_version: number;
  readonly parsed: Readonly<Record<string, unknown>> | null;
  readonly normalized: string;
  readonly status: ResolutionStatus;
  readonly css: string | null;
  readonly diagnostics: readonly IntrospectionDiagnostic[];
  readonly alternatives: readonly RankedSuggestion[];
  readonly provenance: readonly { readonly kind: string; readonly key: string; readonly detail: string | null }[];
  readonly compatibility: string;
  readonly browser_target: string;
};

export type ValidationResult = IntrospectionResult & {
  readonly candidate: string;
  readonly valid: boolean;
  readonly status: ResolutionStatus;
  readonly diagnostics: readonly IntrospectionDiagnostic[];
  readonly alternatives: readonly RankedSuggestion[];
};

export type CapabilityResult = IntrospectionResult & {
  readonly schema_version: number;
  readonly grammar_version: number;
  readonly grammar: string;
  readonly compiler_version: string;
  readonly active_preset: string;
  readonly utilities: readonly { readonly id: string; readonly names: readonly string[] }[];
  readonly variants: readonly { readonly id: string; readonly names: readonly string[] }[];
  readonly theme: readonly { readonly namespace: string; readonly key: string; readonly value: string }[];
  readonly diagnostics: readonly { readonly code: string; readonly severity: string; readonly explanation: string }[];
  readonly compatibility_profiles: readonly string[];
  readonly extraction_modes: readonly string[];
  readonly browser_target: string;
};

/** The native compiler surface consumed by this adapter. */
export interface NativeCompiler {
  updateSource(id: string, content: string, path?: string, candidates?: readonly CandidateInput[]): void;
  extractCandidates?(content: string, path?: string): readonly CandidateInput[];
  removeSource(id: string): boolean;
  build(): unknown;
  explain?(candidate: string): unknown;
  validate?(candidate: string): unknown;
  capabilities?(): unknown;
  mergeClasses?(classes: string): string;
  transformStylesheet?(id: string, content: string, path?: string): unknown;
}

/** A statically extracted candidate accepted by the native update API. */
export interface CandidateInput {
  readonly raw: string;
  readonly start: number;
  readonly end: number;
  /** Extraction mode that produced this candidate. */
  readonly extractionMode?: "text" | "static" | "ast" | "hybrid";
  /** Whether to decode HTML character references in the exact source slice. */
  readonly htmlAttribute?: boolean;
}

/** Browser capability targets supported by the compiler adapter. */
export const BROWSER_TARGETS = ["modern", "evergreen", "safari-15", "legacy"] as const;

/** Selects which browser compatibility diagnostics the compiler reports. */
export type BrowserTarget = typeof BROWSER_TARGETS[number] | "safari15";

/** A native compiler constructor, injectable for tests and alternate loaders. */
export type NativeCompilerFactory = new (
  pretty?: boolean,
  configSource?: string,
  browserTarget?: BrowserTarget
) => NativeCompiler;

/** Options for creating a Node adapter. */
export interface CompilerOptions {
  readonly pretty?: boolean;
  /** Declarative JSON or CSS-first configuration source. */
  readonly config?: string;
  /** Browser support target used for structured compatibility diagnostics. */
  readonly browserTarget?: BrowserTarget;
  readonly native?: NativeCompilerFactory;
}

/** A thin lifecycle adapter over the native Rust compiler. */
export class Compiler {
  private native: NativeCompiler | undefined;
  private disposed = false;

  /** Creates an adapter around one native compiler instance. */
  public constructor(native: NativeCompiler) {
    this.native = native;
  }

  /** Inserts or replaces source content. */
  public updateSource(
    id: string,
    content: string,
    path?: string,
    candidates?: readonly CandidateInput[]
  ): void {
    const native = this.activeNative();
    if (candidates !== undefined) validateCandidateInputs(candidates, content);
    const extracted = candidates ?? native.extractCandidates?.(content, path);
    if (candidates === undefined && extracted !== undefined) validateCandidateInputs(extracted, content);
    native.updateSource(id, content, path, extracted);
  }

  /** Removes source content and returns whether the source existed. */
  public removeSource(id: string): boolean {
    return this.activeNative().removeSource(id);
  }

  /** Extracts candidates through the native host-language extractor. */
  public extractCandidates(content: string, path?: string): readonly CandidateInput[] {
    const native = this.activeNative();
    if (!native.extractCandidates) {
      throw new Error("native compiler does not expose candidate extraction");
    }
    const candidates = native.extractCandidates(content, path);
    validateCandidateInputs(candidates, content, "extract");
    return candidates.map(candidate => ({
      raw: candidate.raw,
      start: candidate.start,
      end: candidate.end,
      extractionMode: candidate.extractionMode,
      ...(candidate.htmlAttribute === undefined ? {} : { htmlAttribute: candidate.htmlAttribute })
    }));
  }

  /** Builds CSS and normalizes the native result shape. */
  public build(): BuildResult {
    return normalizeBuildResult(this.activeNative().build());
  }

  /** Explains one candidate through the native registry-backed introspection API. */
  public explain(candidate: string): ExplanationResult {
    const native = this.activeNative();
    if (!native.explain) {
      throw new Error("native compiler does not expose candidate explanation");
    }
    return parseIntrospection(native.explain(candidate), isExplanation, candidate);
  }

  /** Validates one candidate through the native registry-backed introspection API. */
  public validate(candidate: string): ValidationResult {
    const native = this.activeNative();
    if (!native.validate) {
      throw new Error("native compiler does not expose candidate validation");
    }
    return parseIntrospection(native.validate(candidate), isValidation, candidate);
  }

  /** Returns the active machine-readable capability manifest. */
  public capabilities(): CapabilityResult {
    const native = this.activeNative();
    if (!native.capabilities) {
      throw new Error("native compiler does not expose capability metadata");
    }
    return parseIntrospection(native.capabilities(), isCapabilities);
  }

  /** Merges conflicting classes through the native semantic registry. */
  public mergeClasses(classes: string): string {
    const native = this.activeNative();
    if (!native.mergeClasses) {
      throw new Error("native compiler does not expose class merging");
    }
    return native.mergeClasses(classes);
  }

  /** Transforms authored CSS and normalizes native stylesheet diagnostics. */
  public transformStylesheet(id: string, content: string, path?: string): StylesheetResult {
    const native = this.activeNative();
    if (!native.transformStylesheet) {
      throw new Error("native compiler does not expose stylesheet transformation");
    }
    return normalizeStylesheetResult(native.transformStylesheet(id, content, path));
  }

  /**
   * Releases this adapter's native compiler handle. The native reference is
   * dropped so the runtime can reclaim it; every later call throws.
   */
  public dispose(): void {
    this.native = undefined;
    this.disposed = true;
  }

  private activeNative(): NativeCompiler {
    const native = this.disposed ? undefined : this.native;
    if (!native) {
      throw new Error("windrust compiler has been disposed");
    }
    return native;
  }
}

/** Creates a Node adapter using the installed native binding or an injected factory. */
export function createCompiler(options: CompilerOptions = {}): Compiler {
  validateCompilerOptions(options, "node");
  const factory = options.native ?? loadNativeFactory();
  return new Compiler(new factory(options.pretty, options.config, options.browserTarget));
}

function loadNativeFactory(): NativeCompilerFactory {
  const require = createRequire(import.meta.url);
  const moduleValue: unknown = require("@windrust/napi");
  if (!isRecord(moduleValue) || typeof moduleValue.Compiler !== "function") {
    throw new Error("@windrust/napi does not export a Compiler constructor");
  }
  return moduleValue.Compiler as NativeCompilerFactory;
}
