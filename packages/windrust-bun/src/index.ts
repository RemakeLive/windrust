import { existsSync, realpathSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  createCompiler,
  formatDiagnostic as formatCompilerDiagnostic,
  unsupportedStylesheetDirectives,
  validateCompilerOptions,
  type BuildResult,
  type Compiler,
  type CompilerOptions,
  type Diagnostic,
  type StylesheetResult
} from "@windrust/node";
import type { BunPlugin } from "bun";

const DEFAULT_SPECIFIER = "windrust";
const VIRTUAL_NAMESPACE = "windrust";
const VIRTUAL_PATH = "generated.css";
const SOURCE_FILTER = /\.(?:html?|(?:m|c)?jsx?|(?:m|c)?tsx?|vue|svelte|astro)$/i;
const CSS_FILTER = /\.css$/i;

/** Options for the Bun bundler and fullstack adapter. */
export interface WindRustBunOptions extends CompilerOptions {
  /** The module specifier used by `<link rel="stylesheet" href="...">`. */
  readonly specifier?: string;
  /** Explicit route entrypoints to trace when Bun serve omits its entrypoints. */
  readonly serveEntrypoints?: readonly string[];
  /** Print build lifecycle and HMR recovery details to the Bun console. */
  readonly debug?: boolean;
}

/**
 * Creates a Bun plugin that extracts the current build's source graph and
 * exposes the generated stylesheet as a virtual CSS module.
 *
 * The compiler retains its state across Bun rebuilds, applying only changed source contents
 * and dropping unreachable sources when the module graph is complete.
 */
export function windrust(options: WindRustBunOptions = {}): BunPlugin {
  validateCompilerOptions(options, "bun");
  const specifiers = options.specifier === undefined ? [DEFAULT_SPECIFIER, "utilitycss"] : [options.specifier];
  const specifierFilter = new RegExp(`^(?:${specifiers.map(escapeRegExp).join("|")})$`);
  const virtualSpecifiers = new Set(specifiers);
  const serveEntrypoints = options.serveEntrypoints ? [...options.serveEntrypoints] : undefined;
  let compiler: Compiler | undefined;
  let buildNumber = 0;
  let lastSuccessfulBuild = 0;
  const moduleSources = new Map<string, string>();
  const moduleImports = new Map<string, readonly string[] | undefined>();
  const observedThisBuild = new Set<string>();

  const requireCompiler = (): Compiler => {
    return compiler ??= createCompiler({
      pretty: options.pretty,
      config: options.config,
      browserTarget: options.browserTarget,
      native: options.native
    });
  };

  const forgetSource = (id: string): void => {
    moduleSources.delete(id);
    moduleImports.delete(id);
    compiler?.removeSource(id);
  };

  const pruneSourceGraph = (entrypoints: readonly string[] | undefined): void => {
    const knownRoots = entrypoints?.length ? entrypoints : serveEntrypoints;
    if (!knownRoots?.length) {
      return;
    }
    const roots = knownRoots
      .map((entrypoint) => {
        try {
          return normalizeModuleId(Bun.resolveSync(entrypoint, process.cwd()));
        } catch {
          return normalizeModuleId(entrypoint);
        }
      });
    if (roots.some((entrypoint) => !moduleSources.has(entrypoint))) {
      // The root may be loaded by another adapter. An unobserved root cannot
      // safely prove that any retained source is unreachable.
      return;
    }
    // Bun.build may have plugin-provided entries beyond its original roots.
    // Serve's onStart hook need not run again, so its observed set can retain
    // old routes. The explicitly supplied serve paths are authoritative there.
    const liveRoots = entrypoints?.length ? [...roots, ...observedThisBuild] : roots;
    const reachable = reachableModules(moduleImports, liveRoots, virtualSpecifiers);
    if (!reachable) {
      // A reachable module may have dependencies known only to Bun or another plugin.
      return;
    }
    for (const id of moduleSources.keys()) {
      if (!reachable.has(id)) {
        forgetSource(id);
      }
    }
  };

  return {
    name: "windrust-bun",
    setup(build): void {
      build.onStart(() => {
        observedThisBuild.clear();
        buildNumber += 1;
        requireCompiler();
        if (options.debug) {
          const moduleCount = moduleSources.size;
          const moduleLabel = moduleCount === 1 ? "source module" : "source modules";
          console.info(`[windrust] build #${buildNumber} started (${moduleCount} retained ${moduleLabel})`);
        }
      });

      build.onResolve({ filter: specifierFilter }, () => ({
        namespace: VIRTUAL_NAMESPACE,
        path: VIRTUAL_PATH
      }));

      build.onLoad({ filter: SOURCE_FILTER, namespace: "file" }, async ({ path }) => {
        const sourceId = normalizeModuleId(path);
        const source = await Bun.file(path).text();
        if (moduleSources.get(sourceId) !== source) {
          // Bun reports parser errors. An incomplete scan prevents unsafe pruning.
          const imports = await moduleSpecifiers(sourceId, source).catch(() => undefined);
          requireCompiler().updateSource(sourceId, source, sourceId);
          moduleImports.set(sourceId, imports);
          moduleSources.set(sourceId, source);
        }
        observedThisBuild.add(sourceId);

        // Returning undefined preserves Bun's native loader and parser for the
        // module. The adapter only observes source content for extraction.
        return undefined;
      });

      build.onLoad({ filter: CSS_FILTER, namespace: "file" }, async ({ path }) => {
        const sourceId = normalizeModuleId(path);
        const source = await Bun.file(path).text();
        const result: StylesheetResult = requireCompiler().transformStylesheet(sourceId, source, path);
        reportDiagnostics({
          diagnostics: [...result.diagnostics, ...unsupportedStylesheetDirectives(result, path)]
        }, (diagnosticSource) => {
          return diagnosticSource && normalizeModuleId(diagnosticSource) === sourceId ? source : undefined;
        });
        return { contents: result.css, loader: "css" };
      });

      build.onEnd((result) => {
        pruneSourceGraph(build.config.entrypoints);
        if (!options.debug) {
          return;
        }
        if (result.success) {
          lastSuccessfulBuild = buildNumber;
          console.info(`[windrust] build #${buildNumber} succeeded`);
          return;
        }
        const lastBuild = lastSuccessfulBuild === 0 ? "none" : `#${lastSuccessfulBuild}`;
        console.error(
          `[windrust] build #${buildNumber} failed; Bun HMR keeps the last successful bundle (${lastBuild}) active. ` +
          "Fix the diagnostic below and save again."
        );
      });

      build.onLoad({ filter: /^generated\.css$/, namespace: VIRTUAL_NAMESPACE }, async ({ defer }) => {
        await defer();
        if (!build.config.entrypoints?.length) {
          // On serve rebuilds Bun can skip onStart and cache live routes.
          // Drop only deleted files unless an explicit route list is available.
          for (const id of moduleSources.keys()) {
            if (isMissingFile(id)) forgetSource(id);
          }
        }
        pruneSourceGraph(build.config.entrypoints);
        const result = requireCompiler().build();
        reportDiagnostics(result, (diagnosticSource) => {
          return diagnosticSource ? moduleSources.get(normalizeModuleId(diagnosticSource)) : undefined;
        });
        return { contents: result.css, loader: "css" };
      });
    }
  };
}

/** The zero-options plugin used by Bun's `bunfig.toml` loader. */
const defaultPlugin = windrust();

export default defaultPlugin;

function reportDiagnostics(
  result: Pick<BuildResult | StylesheetResult, "diagnostics">,
  sourceLookup?: (source: string | undefined) => string | undefined
): void {
  const errors: string[] = [];
  const nonErrors: string[] = [];
  const sources = new Map<string | undefined, {
    text: string;
    offsets: Set<number>;
    positions?: Map<number, SourcePosition>;
  } | undefined>();

  for (const diagnostic of result.diagnostics) {
    if (diagnostic.start === undefined) continue;
    const key = diagnostic.source;
    if (!sources.has(key)) {
      const text = sourceLookup?.(key);
      sources.set(key, text === undefined ? undefined : { text, offsets: new Set() });
    }
    const source = sources.get(key);
    source?.offsets.add(diagnostic.start);
    source?.offsets.add(diagnostic.end ?? diagnostic.start + 1);
  }
  for (const source of sources.values()) {
    if (source) source.positions = diagnosticPositions(source.text, source.offsets);
  }

  for (const diagnostic of result.diagnostics) {
    const formatted = formatDiagnostic(diagnostic, sources.get(diagnostic.source));
    if (diagnostic.severity === "error" || diagnostic.severity === undefined) {
      errors.push(formatted);
    } else {
      nonErrors.push(formatted);
    }
  }

  for (const diagnostic of nonErrors) {
    console.warn(diagnostic);
  }

  if (errors.length > 0) {
    const count = errors.length === 1 ? "1 error" : `${errors.length} errors`;
    throw new Error([
      `windrust compilation failed (${count})`,
      ...errors.map((error, index) => `${index + 1}. ${error}`),
      "",
      "Bun HMR keeps the last successful bundle active while this rebuild is invalid.",
      "Fix the diagnostic and save again; a successful rebuild will replace it."
    ].join("\n"));
  }
}

interface SourcePosition {
  index: number;
  lineStart: number;
  lineEnd: number;
  line: number;
  column: number;
}

function formatDiagnostic(
  diagnostic: Diagnostic,
  sourceText?: { text: string; positions?: Map<number, SourcePosition> }
): string {
  const source = diagnostic.source ?? "<windrust>";
  const span = diagnostic.start === undefined
    ? ""
    : `:${diagnostic.start}-${diagnostic.end ?? diagnostic.start}`;
  const start = diagnostic.start === undefined ? undefined : sourceText?.positions?.get(diagnostic.start);
  const end = diagnostic.start === undefined ? undefined : sourceText?.positions?.get(diagnostic.end ?? diagnostic.start + 1);
  const location = sourceText && start && end ? formatSourceLocation(sourceText.text, start, end) : "";
  return formatCompilerDiagnostic(diagnostic, source + span + location);
}

function formatSourceLocation(source: string, start: SourcePosition, end: SourcePosition): string {
  const maximumExcerptLength = 140;
  let excerptStart = start.lineEnd - start.lineStart > maximumExcerptLength
    ? Math.max(start.lineStart, Math.min(start.index - 60, start.lineEnd - maximumExcerptLength))
    : start.lineStart;
  if (insideSurrogatePair(source, excerptStart)) excerptStart -= 1;
  let excerptEnd = Math.min(start.lineEnd, excerptStart + maximumExcerptLength);
  if (insideSurrogatePair(source, excerptEnd)) excerptEnd -= 1;
  const prefix = excerptStart > start.lineStart ? "…" : "";
  const suffix = excerptEnd < start.lineEnd ? "…" : "";
  const excerpt = `${prefix}${source.slice(excerptStart, excerptEnd)}${suffix}`;
  const caretStart = prefix.length + visibleLength(source.slice(excerptStart, start.index));
  const highlightEnd = Math.min(excerptEnd, Math.max(start.index + 1, Math.min(end.index, start.lineEnd)));
  const caretLength = Math.max(1, visibleLength(source.slice(start.index, highlightEnd)));
  const gutter = String(start.line).length;
  return ` (line ${start.line}, column ${start.column})` +
    `\n${" ".repeat(gutter + 3)}| ${start.line} | ${excerpt}` +
    `\n${" ".repeat(gutter + 3)}| ${" ".repeat(caretStart)}${"^".repeat(caretLength)}`;
}

function insideSurrogatePair(source: string, index: number): boolean {
  const current = source.charCodeAt(index);
  const previous = source.charCodeAt(index - 1);
  return current >= 0xdc00 && current <= 0xdfff && previous >= 0xd800 && previous <= 0xdbff;
}

function diagnosticPositions(source: string, offsets: ReadonlySet<number>): Map<number, SourcePosition> {
  const positions = new Map<number, SourcePosition>();
  const sorted = [...offsets].sort((left, right) => left - right);
  let bytes = 0;
  let index = 0;
  let lineStart = 0;
  let line = 1;
  let column = 1;
  let pending: SourcePosition[] = [];
  for (const target of sorted) {
    while (index < source.length) {
      const codePoint = source.codePointAt(index)!;
      const length = codePoint > 0xffff ? 2 : 1;
      const byteLength = codePoint <= 0x7f ? 1 : codePoint <= 0x7ff ? 2 : codePoint <= 0xffff ? 3 : 4;
      if (bytes + byteLength > target) break;
      if (codePoint === 0x0a) {
        for (const position of pending) position.lineEnd = index;
        pending = [];
        line += 1;
        lineStart = index + length;
        column = 1;
      } else {
        column += 1;
      }
      bytes += byteLength;
      index += length;
    }
    const position = { index, lineStart, lineEnd: source.length, line, column };
    positions.set(target, position);
    pending.push(position);
  }
  const nextNewline = source.indexOf("\n", index);
  const lineEnd = nextNewline === -1 ? source.length : nextNewline;
  for (const position of pending) position.lineEnd = lineEnd;
  return positions;
}

function visibleLength(value: string): number {
  return [...value].length;
}

function normalizeModuleId(id: string): string {
  let normalized = id.replaceAll("\\", "/");
  const queryStart = normalized.search(/[?#]/);
  if (queryStart !== -1) {
    normalized = normalized.slice(0, queryStart);
  }
  if (normalized.startsWith("file://")) {
    try {
      normalized = fileURLToPath(normalized).replaceAll("\\", "/");
    } catch {
      // Preserve a normalized non-file URL when Bun supplies a virtual ID.
    }
  }
  if (normalized.startsWith("/@fs/")) {
    normalized = normalized.slice(5);
  }
  if (!normalized.startsWith("\0") && !normalized.startsWith("bun:")) {
    try {
      normalized = realpathSync(normalized).replaceAll("\\", "/");
    } catch {
      // Bun may expose a virtual or just-created module before realpath works.
    }
  }
  return normalized;
}

function isMissingFile(id: string): boolean {
  try {
    statSync(id);
    return false;
  } catch (error) {
    // Permission and transient I/O errors are not proof of deletion.
    const code = (error as NodeJS.ErrnoException).code;
    return code === "ENOENT" || code === "ENOTDIR";
  }
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

type ScriptLoader = "js" | "jsx" | "ts" | "tsx";
const transpilers = new Map<ScriptLoader, Bun.Transpiler>();

async function moduleSpecifiers(id: string, source: string): Promise<readonly string[] | undefined> {
  if (/\.html?$/i.test(id)) {
    const specifiers: string[] = [];
    let hasInlineScript = false;
    const rewriter = new HTMLRewriter().on("script", {
      element(element) {
        const src = element.getAttribute("src");
        if (src) {
          specifiers.push(src);
        } else {
          // Inline code may import modules that the HTML tag scan cannot see.
          hasInlineScript = true;
        }
      }
    });
    await rewriter.transform(new Response(source)).text();
    return hasInlineScript ? undefined : specifiers.filter((path) => !isSkippableResourceReference(path));
  }

  let loader: ScriptLoader;
  if (/\.(?:m|c)?tsx$/i.test(id)) {
    loader = "tsx";
  } else if (/\.(?:m|c)?jsx$/i.test(id)) {
    loader = "jsx";
  } else if (/\.(?:m|c)?ts$/i.test(id)) {
    loader = "ts";
  } else if (/\.(?:m|c)?js$/i.test(id)) {
    loader = "js";
  } else {
    // Other plugins can synthesize imports for Vue, Svelte and Astro files.
    return undefined;
  }
  let transpiler = transpilers.get(loader);
  if (!transpiler) {
    transpiler = new Bun.Transpiler({ loader });
    transpilers.set(loader, transpiler);
  }
  return transpiler.scanImports(source).map((entry) => entry.path);
}

const STATIC_RESOURCE_PATTERN =
  /\.(?:avif|bmp|css|eot|flac|gif|ico|jpe?g|map|mp3|mp4|ogg|ogv|otf|pdf|png|svg|ttf|txt|wav|webm|woff2?|xml)$/i;

/**
 * Returns whether an HTML href/src value can never be a Bun module: fragments,
 * external or data URLs, and ordinary static-resource references.
 */
function isSkippableResourceReference(specifier: string): boolean {
  const reference = specifier.trim();
  if (reference === "" || reference.startsWith("#")) {
    return true;
  }
  const isWindowsPath = /^[a-zA-Z]:[\\/]/.test(reference);
  if (
    !isWindowsPath &&
    (/^[a-z][a-z\d+.-]*:/i.test(reference) || reference.startsWith("//"))
  ) {
    return true;
  }
  const path = reference.split(/[?#]/, 1)[0] ?? "";
  return STATIC_RESOURCE_PATTERN.test(path);
}

function reachableModules(
  imports: ReadonlyMap<string, readonly string[] | undefined>,
  roots: readonly string[],
  ignoredSpecifiers: ReadonlySet<string>
): Set<string> | undefined {
  // Bun.resolveSync can retain a directory index across rebuilds even after Bun
  // loads a sibling file with higher precedence. Only override an index when
  // there is one unambiguous file in the observed source graph.
  const siblings = new Map<string, string | undefined>();
  for (const id of imports.keys()) {
    const stem = id.replace(/\.[cm]?[jt]sx?$/i, "");
    if (stem !== id) {
      siblings.set(stem, siblings.has(stem) ? undefined : id);
    }
  }
  const reachable = new Set<string>();
  const pending = [...roots];
  while (pending.length > 0) {
    const current = pending.pop();
    if (!current || reachable.has(current)) {
      continue;
    }
    if (!imports.has(current)) {
      // A loader can expose more modules than the adapter observed. We cannot
      // prove that retained sources behind this dependency are unreachable.
      return undefined;
    }
    reachable.add(current);
    const specifiers = imports.get(current);
    if (!specifiers) {
      return undefined;
    }
    for (const specifier of specifiers) {
      if (
        ignoredSpecifiers.has(specifier) ||
        /^(?:node|bun):/i.test(specifier) ||
        /^(?:[a-z][a-z\d+.-]*:)?\/\//i.test(specifier)
      ) {
        continue;
      }
      try {
        // The filesystem and resolution can change even when the importer was not replayed.
        const dependency = normalizeModuleId(Bun.resolveSync(specifier, dirname(current)));
        if (/^\.{1,2}\//.test(specifier) && !specifier.endsWith("/") && /\/index\.[cm]?[jt]sx?$/i.test(dependency)) {
          const stem = resolve(dirname(current), specifier).replaceAll("\\", "/");
          const sibling = siblings.get(stem);
          if (sibling && dirname(dependency) === stem && existsSync(sibling)) {
            pending.push(sibling);
            continue;
          }
        }
        // A stylesheet or ordinary asset is not a class-source module.
        if (!STATIC_RESOURCE_PATTERN.test(dependency)) pending.push(dependency);
      } catch {
        // Keep retained CSS when aliases or plugins make the reachable graph incomplete.
        return undefined;
      }
    }
  }
  return reachable;
}
