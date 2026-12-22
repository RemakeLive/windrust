import { readFile, readdir, realpath, stat } from "node:fs/promises";
import { isAbsolute, relative, resolve, sep } from "node:path";

import {
  createCompiler,
  formatDiagnostic,
  unsupportedStylesheetDirectives,
  validateCompilerOptions,
  type BuildResult,
  type Compiler,
  type CompilerOptions,
  type Diagnostic,
  type StylesheetResult
} from "@windrust/node";

/** Minimal Vite module shape needed for virtual CSS invalidation. */
export interface ViteModule {
  readonly id: string;
}

/** Minimal Vite module graph shape consumed by this adapter. */
export interface ViteModuleGraph {
  getModuleById(id: string): Promise<ViteModule | undefined>;
  invalidateModule(module: ViteModule): void;
}

/** Minimal HMR context shape used by the adapter. */
export interface ViteHotUpdateContext {
  readonly file: string;
  readonly modules: readonly ViteModule[];
  readonly read: () => Promise<string>;
  readonly event?: { readonly type: "create" | "update" | "delete" };
  readonly server: {
    readonly moduleGraph: ViteModuleGraph;
    readonly config?: {
      readonly logger?: {
        warn(message: string): void;
        error(message: string): void;
      };
    };
  };
}

/** The Rollup watcher change notification used for source deletion. */
export interface ViteWatchChange {
  readonly event: "create" | "update" | "delete";
}

/** The diagnostic methods supplied as `this` by Vite plugin hooks. */
export interface VitePluginContext {
  warn(message: string): void;
  error(message: string): never;
  addWatchFile?(file: string): void;
}

/** Result returned by Vite's CSS transform hook. */
export interface ViteTransformResult {
  readonly code: string;
  readonly map: null;
}

/** The subset of the Vite plugin contract implemented here. */
export interface WindRustVitePlugin {
  readonly name: "windrust";
  readonly enforce: "pre";
  closeBundle(this: { meta?: { watchMode?: boolean } }): void;
  closeWatcher(): void;
  configResolved(config: {
    root: string;
    publicDir: string | false;
    build: { outDir: string };
    command?: "build" | "serve";
  }): void;
  buildStart(this: { addWatchFile(file: string): void }): Promise<void>;
  buildEnd(this: VitePluginContext, error?: Error): void;
  resolveId(id: string): string | undefined;
  load(id: string): string | undefined;
  transform(this: VitePluginContext, code: string, id: string): Promise<ViteTransformResult | null>;
  handleHotUpdate(context: ViteHotUpdateContext): Promise<readonly ViteModule[]>;
  watchChange(id: string, change: ViteWatchChange): void | Promise<void>;
}

/** Options for the Vite adapter. */
export interface ViteOptions extends CompilerOptions {
  readonly virtualModuleId?: string;
  readonly include?: readonly RegExp[];
}

/** Creates a Vite lifecycle adapter around one persistent compiler instance. */
export function windrust(options: ViteOptions = {}): WindRustVitePlugin {
  validateCompilerOptions(options, "vite");
  const { virtualModuleId: configuredId, include: configuredInclude, ...compilerOptions } = options;
  let compiler: Compiler | undefined = createCompiler(compilerOptions);
  const activeCompiler = (): Compiler => {
    if (!compiler) throw new Error("windrust compiler has been disposed");
    return compiler;
  };
  const virtualModuleId = configuredId ?? "virtual:windrust.css";
  const resolvedVirtualId = `\0${virtualModuleId}`;
  const include = configuredInclude ?? [/\.(?:html?|astro|(?:m|c)?jsx?|(?:m|c)?tsx?|vue|svelte)$/i];

  let root = "";
  let serving = false;
  let excludedDirectories = new Set<string>();
  let vueSources = new Set<string>();

  const isCss = (id: string): boolean => /\.css(?:$|[?#])/i.test(id);

  const shouldInclude = (id: string): boolean => {
    const normalized = normalizeModuleId(id);
    return !normalized.startsWith("\0") && include.some((pattern) => {
      pattern.lastIndex = 0;
      return pattern.test(normalized);
    });
  };

  const sourceContents = new Map<string, string>();
  const querySources = new Map<string, object>();
  let cachedBuild: BuildResult | undefined;
  let reportedWarnings = new Set<string>();

  const updateSource = (id: string, source: string): void => {
    if (sourceContents.get(id) === source) {
      return;
    }
    activeCompiler().updateSource(id, source, id);
    sourceContents.set(id, source);
    cachedBuild = undefined;
  };

  const removeSource = (id: string): void => {
    if (compiler?.removeSource(id)) {
      cachedBuild = undefined;
    }
    sourceContents.delete(id);
    querySources.delete(id);
  };

  const buildCss = (logger?: { warn(message: string): void; error(message: string): void }): string => {
    const result = cachedBuild ??= activeCompiler().build();
    const { errors, warnings } = formatDiagnostics(result.diagnostics);
    const currentWarnings = new Set(warnings);
    for (const warning of currentWarnings) {
      if (!reportedWarnings.has(warning)) {
        if (logger) {
          logger.warn(warning);
        } else {
          console.warn(warning);
        }
      }
    }
    reportedWarnings = currentWarnings;
    if (errors.length > 0) {
      const message = errors.join("\n");
      logger?.error(message);
      throw new Error(message);
    }
    return result.css;
  };

  const dispose = (): void => {
    compiler?.dispose();
    compiler = undefined;
    sourceContents.clear();
    querySources.clear();
    vueSources.clear();
    cachedBuild = undefined;
    reportedWarnings.clear();
  };

  return {
    name: "windrust",
    enforce: "pre",
    closeBundle(): void {
      if (!this.meta?.watchMode) {
        dispose();
      }
    },
    closeWatcher: dispose,
    configResolved(config): void {
      root = config.root;
      serving = config.command === "serve";
      excludedDirectories = new Set([resolve(root, config.build.outDir)]);
      if (config.publicDir) {
        excludedDirectories.add(resolve(root, config.publicDir));
      }
    },
    async buildStart(): Promise<void> {
      if (!root) {
        return;
      }
      const nextVueSources = new Set<string>();
      for await (const file of vueFiles(root, excludedDirectories)) {
        if (shouldInclude(file)) {
          const id = normalizeModuleId(file);
          querySources.delete(id);
          updateSource(id, await readFile(file, "utf8"));
          nextVueSources.add(id);
          this.addWatchFile(file);
        }
      }
      for (const id of vueSources) {
        if (!nextVueSources.has(id)) {
          removeSource(id);
        }
      }
      vueSources = nextVueSources;
    },
    buildEnd(this: VitePluginContext, error?: Error): void {
      // Production can batch source diagnostics until the module graph is complete.
      if (!serving && !error && sourceContents.size > 0) {
        buildCss(this);
      }
    },
    resolveId(id: string): string | undefined {
      if (id === virtualModuleId || (configuredId === undefined && id === "virtual:utilitycss.css")) {
        return resolvedVirtualId;
      }
      return undefined;
    },
    load(id: string): string | undefined {
      if (id !== resolvedVirtualId) {
        return undefined;
      }
      return buildCss();
    },
    async transform(this: VitePluginContext, code: string, id: string): Promise<ViteTransformResult | null> {
      const normalizedId = normalizeModuleId(id);
      // Virtual output is already compiled. Query/fragment variants can contain
      // generated code, not the source associated with this normalized path.
      if (normalizedId === resolvedVirtualId) {
        return null;
      }
      if (isCss(normalizedId)) {
        // These imports return an asset URL or raw text, not a stylesheet.
        // Keep Vite's real stylesheet views (for example ?direct and ?inline).
        if (/[?&](?:raw|url)(?:[=&]|$)/.test(id.split("#", 1)[0] ?? "")) {
          return null;
        }
        const result: StylesheetResult = activeCompiler().transformStylesheet(normalizedId, code, normalizedId);
        const { errors, warnings } = formatDiagnostics([
          ...result.diagnostics, ...unsupportedStylesheetDirectives(result, normalizedId)
        ]);
        for (const warning of warnings) {
          this.warn(warning);
        }
        if (errors.length > 0) {
          this.error(errors.join("\n"));
        }
        return { code: result.css, map: null };
      }
      if (!shouldInclude(normalizedId)) {
        return null;
      }
      if (!/[?#]/.test(id)) {
        querySources.delete(normalizedId);
        updateSource(normalizedId, code);
      } else {
        // Query transforms may contain generated code. Register the authored file
        // once if this view is its only import, never replacing a primary source.
        const query = id.indexOf("?");
        if (
          !root || query < 0 || (id.includes("#") && id.indexOf("#") < query)
          || !isAbsolute(normalizedId)
          || /[?&](?:raw|inline|url)(?:[=&]|$)/.test(id.split("#", 1)[0] ?? "")
          || sourceContents.has(normalizedId)
        ) {
          return null;
        }
        const authored = await readProjectSource(root, normalizedId, excludedDirectories);
        if (authored === undefined || sourceContents.has(normalizedId)) {
          return null;
        }
        this.addWatchFile?.(normalizedId);
        updateSource(normalizedId, authored);
        querySources.set(normalizedId, {});
      }
      if (serving) {
        buildCss(this);
      }
      return null;
    },
    async handleHotUpdate(context: ViteHotUpdateContext): Promise<readonly ViteModule[]> {
      const normalizedId = normalizeModuleId(context.file);
      if (isCss(normalizedId)) {
        if (context.event?.type !== "delete") {
          const result = activeCompiler().transformStylesheet(normalizedId, await context.read(), normalizedId);
          reportHotUpdateDiagnostics([
            ...result.diagnostics, ...unsupportedStylesheetDirectives(result, normalizedId)
          ], context);
        }
        return context.modules;
      }
      if (shouldInclude(normalizedId)) {
        if (context.event?.type === "delete") {
          removeSource(normalizedId);
        } else {
          updateSource(normalizedId, await context.read());
        }
        buildCss(context.server.config?.logger);
        const virtualModule = await context.server.moduleGraph.getModuleById(resolvedVirtualId);
        if (virtualModule) {
          context.server.moduleGraph.invalidateModule(virtualModule);
        }
      }
      return context.modules;
    },
    async watchChange(id: string, change: ViteWatchChange): Promise<void> {
      const normalizedId = normalizeModuleId(id);
      if (change.event === "delete" && shouldInclude(normalizedId)) {
        removeSource(normalizedId);
      } else if (!serving && querySources.has(normalizedId)) {
        // Rollup may reuse query transforms on rebuild, but the fallback source
        // is the on-disk file and must refresh before building virtual CSS.
        const revision = {};
        querySources.set(normalizedId, revision);
        const authored = await readProjectSource(root, normalizedId, excludedDirectories);
        if (querySources.get(normalizedId) !== revision) {
          return;
        }
        if (authored === undefined) {
          removeSource(normalizedId);
        } else {
          updateSource(normalizedId, authored);
        }
      }
    }
  };
}

function withinProject(root: string, file: string): boolean {
  const child = relative(root, file);
  return child !== "" && !isAbsolute(child)
    && !child.split(sep).some((name) => name.startsWith(".") || name === "node_modules");
}

async function readProjectSource(
  root: string,
  file: string,
  excluded: ReadonlySet<string>
): Promise<string | undefined> {
  const inExcludedDirectory = (base: string, path: string): boolean => Array.from(excluded).some((dir) => {
    const excludedPath = resolve(base, relative(root, dir));
    return path === excludedPath || path.startsWith(excludedPath + sep);
  });
  const absoluteFile = resolve(file);
  if (!withinProject(root, absoluteFile) || inExcludedDirectory(root, absoluteFile)) {
    return;
  }
  try {
    const canonicalRoot = await realpath(root);
    const canonicalFile = await realpath(absoluteFile);
    if (!withinProject(canonicalRoot, canonicalFile) || inExcludedDirectory(canonicalRoot, canonicalFile)
      || !(await stat(canonicalFile)).isFile()) {
      return;
    }
    return await readFile(canonicalFile, "utf8");
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return;
    throw error;
  }
}

async function* vueFiles(root: string, excluded: ReadonlySet<string>): AsyncGenerator<string> {
  const entries = await readdir(root, { withFileTypes: true });
  entries.sort((left, right) => left.name < right.name ? -1 : left.name === right.name ? 0 : 1);
  for (const entry of entries) {
    const path = resolve(root, entry.name);
    if (entry.isDirectory() && !entry.name.startsWith(".") && entry.name !== "node_modules" && !excluded.has(path)) {
      yield* vueFiles(path, excluded);
    } else if (entry.isFile() && /\.vue$/i.test(entry.name)) {
      yield path;
    }
  }
}

function normalizeModuleId(id: string): string {
  let normalized = id.split("\\").join("/");
  if (normalized.startsWith("file://")) {
    try {
      const url = new URL(normalized);
      normalized = decodeURIComponent(url.pathname);
      if (/^\/[A-Za-z]:\//.test(normalized)) {
        normalized = normalized.slice(1);
      }
    } catch {
      // Keep the original normalized spelling when an adapter supplies a non-URL file ID.
    }
  }
  if (normalized.startsWith("/@fs/")) {
    normalized = normalized.slice(5);
  }
  const query = normalized.search(/[?#]/);
  return query === -1 ? normalized : normalized.slice(0, query);
}

function reportHotUpdateDiagnostics(
  diagnostics: readonly Diagnostic[],
  context: ViteHotUpdateContext
): void {
  const { errors, warnings } = formatDiagnostics(diagnostics);
  const logger = context.server.config?.logger;
  for (const warning of warnings) {
    if (logger) {
      logger.warn(warning);
    } else {
      console.warn(warning);
    }
  }
  if (errors.length > 0) {
    const message = errors.join("\n");
    logger?.error(message);
    throw new Error(message);
  }
}

function formatDiagnostics(diagnostics: readonly Diagnostic[]): { errors: string[]; warnings: string[] } {
  const errors: string[] = [];
  const warnings: string[] = [];
  for (const diagnostic of diagnostics) {
    const messages = diagnostic.severity === "error" || diagnostic.severity === undefined ? errors : warnings;
    messages.push(formatDiagnostic(diagnostic));
  }
  return { errors, warnings };
}
