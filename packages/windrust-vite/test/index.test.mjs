import assert from "node:assert/strict";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { build } from "vite";

import { windrust } from "../dist/index.js";

test("keeps one compiler across transforms and invalidates the virtual module", async () => {
  const updates = [];
  let invalidated = false;
  class FakeNativeCompiler {
    updateSource(id, content, path) {
      updates.push([id, content, path]);
    }

    removeSource() {
      return false;
    }

    transformStylesheet(id, content, path) {
      assert.equal(id, "src/app.css");
      assert.equal(path, "src/app.css");
      return { css: content.replace("@apply p-4;", "padding: 1rem;"), diagnostics: [] };
    }

    build() {
      return {
        css: ".p-4{padding:1rem;}",
        diagnostics: [],
        stats: {
          sourcesScanned: 0,
          bytesScanned: 0,
          candidatesFound: 0,
          uniqueCandidates: 1,
          candidatesParsed: 0,
          cacheHits: 1,
          rulesGenerated: 1,
          rulesRemoved: 0
        }
      };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  const result = plugin.resolveId("virtual:windrust.css");
  assert.equal(result, "\u0000virtual:windrust.css");
  assert.equal(plugin.resolveId("virtual:utilitycss.css"), result);

  const customPlugin = windrust({ native: FakeNativeCompiler, virtualModuleId: "virtual:custom.css" });
  assert.equal(customPlugin.resolveId("virtual:custom.css"), "\u0000virtual:custom.css");
  assert.equal(customPlugin.resolveId("virtual:utilitycss.css"), undefined);

  await plugin.transform("<div class=\"p-4\" />", "src/app.tsx");
  const modules = [{ id: "virtual" }];
  const returned = await plugin.handleHotUpdate({
    file: "src/app.tsx",
    modules,
    read: async () => "<div class=\"p-4\" />",
    server: {
      moduleGraph: {
        getModuleById: async () => ({ id: "\u0000virtual:windrust.css" }),
        invalidateModule: () => {
          invalidated = true;
        }
      }
    }
  });

  assert.deepEqual(returned, modules);
  assert.equal(plugin.load("\u0000virtual:windrust.css"), ".p-4{padding:1rem;}");
  assert.equal(updates.length, 1);
  assert.equal(invalidated, true);
});

test("releases the source graph when Vite closes and retains it between watch builds", async () => {
  const updates = [];
  let instances = 0;
  class FakeNativeCompiler {
    constructor() {
      this.instance = ++instances;
    }
    updateSource(id) {
      updates.push([this.instance, id]);
    }
  }
  const plugin = windrust({ native: FakeNativeCompiler });
  const source = '<div class="p-4" />';
  const id = "src/app.tsx";

  await plugin.transform(source, id);
  plugin.closeBundle.call({ meta: { watchMode: true } });
  await plugin.transform(source, id);
  assert.deepEqual(updates, [[1, id]]);

  plugin.closeWatcher();
  await assert.rejects(plugin.transform(source, id), /has been disposed/);
  plugin.closeBundle();
  await assert.rejects(plugin.transform(source, id), /has been disposed/);
  assert.deepEqual(updates, [[1, id]]);
});

test("validates Vite options before constructing a compiler", () => {
  let constructed = 0;
  class FakeNativeCompiler { constructor() { constructed++; } }
  for (const invalid of [
    null, [], { native: FakeNativeCompiler, include: ["*.html"] },
    { native: FakeNativeCompiler, virtualModuleId: 42 },
    { native: FakeNativeCompiler, scope: "x" }, { native: FakeNativeCompiler, pretty: null }
  ]) assert.throws(() => windrust(invalid));
  for (const virtualModuleId of ["", "   ", "\t\n"]) {
    assert.throws(
      () => windrust({ native: FakeNativeCompiler, virtualModuleId }),
      { name: "TypeError", message: /virtualModuleId/ },
    );
  }
  assert.equal(constructed, 0);
  const plugin = windrust({ native: FakeNativeCompiler, include: [/\.html$/], virtualModuleId: "x" });
  assert.equal(constructed, 1);
  plugin.closeBundle();
  assert.throws(() => plugin.load("\0x"), /has been disposed/);
});

test("transforms CSS files without sending them through source extraction", async () => {
  let updated = false;
  class CssNativeCompiler {
    updateSource() {
      updated = true;
    }
    removeSource() {
      return false;
    }
    transformStylesheet(id, content, path) {
      assert.equal(id, "src/app.css");
      assert.equal(path, "src/app.css");
      return { css: content.replace("@apply p-4;", "padding: 1rem;"), diagnostics: [] };
    }
    build() {
      return { css: "", diagnostics: [], stats: {
        sourcesScanned: 0,
        bytesScanned: 0,
        candidatesFound: 0,
        uniqueCandidates: 0,
        candidatesParsed: 0,
        cacheHits: 0,
        rulesGenerated: 0,
        rulesRemoved: 0
      }};
    }
  }

  const plugin = windrust({ native: CssNativeCompiler });
  const result = await plugin.transform.call(
    { warn: () => {}, error: () => { throw new Error("unexpected error"); } },
    ".button { @apply p-4; }",
    "src/app.css"
  );
  assert.deepEqual(result, { code: ".button { padding: 1rem; }", map: null });
  assert.equal(updated, false);
});

test("rejects unsupported stylesheet build directives in transforms and hot updates", async () => {
  class DirectiveCompiler {
    transformStylesheet(_id, content) {
      if (!content.includes("@source")) return { css: content, diagnostics: [] };
      return {
        css: "", diagnostics: [],
        plugins: ["./theme.json"],
        sources: [{ kind: "path", value: "./templates" }, { kind: "inline", value: "flex" }]
      };
    }
  }
  const plugin = windrust({ native: DirectiveCompiler });
  const file = "src/app.css";
  const source = '@plugin "./theme.json"; @source "./templates"; @source inline("flex");';
  const assertUnsupported = error => {
    assert.match(error.message, /app[.]css: @plugin.*stylesheet[.]unsupported-plugin/);
    assert.match(error.message, /app[.]css: @source.*stylesheet[.]unsupported-source/);
    assert.match(error.message, /use the WindRust CLI/);
    return true;
  };
  await assert.rejects(() => plugin.transform.call({
    warn() {},
    error(message) { throw new Error(message); }
  }, source, file), assertUnsupported);
  const errors = [];
  const modules = [{ id: file }];
  const context = {
    file, modules,
    server: {
      config: { logger: { warn() {}, error(message) { errors.push(message); } } },
      moduleGraph: { getModuleById() {}, invalidateModule() {} }
    }
  };
  await assert.rejects(() => plugin.handleHotUpdate({ ...context, read: async () => source }), assertUnsupported);
  assert.equal(errors.length, 1);
  assert.equal(await plugin.handleHotUpdate({ ...context, read: async () => ".button {}" }), modules);
});

test("retransforms CSS on HMR updates and accepts query-string module IDs", async () => {
  const transformed = [];
  class CssNativeCompiler {
    updateSource() {}
    removeSource() {
      return false;
    }
    transformStylesheet(id, content, path) {
      transformed.push([id, content, path]);
      return { css: content, diagnostics: [] };
    }
    build() {
      return { css: "", diagnostics: [], stats: {
        sourcesScanned: 0,
        bytesScanned: 0,
        candidatesFound: 0,
        uniqueCandidates: 0,
        candidatesParsed: 0,
        cacheHits: 0,
        rulesGenerated: 0,
        rulesRemoved: 0
      }};
    }
  }
  const plugin = windrust({ native: CssNativeCompiler });
  const modules = [{ id: "src/app.css" }];
  await plugin.handleHotUpdate({
    file: "src/app.css?direct",
    event: { type: "update" },
    modules,
    read: async () => ".button { @apply p-8; }",
    server: { moduleGraph: {
      getModuleById: async () => undefined,
      invalidateModule: () => {}
    }}
  });
  assert.deepEqual(transformed, [["src/app.css", ".button { @apply p-8; }", "src/app.css"]]);
});

test("reports CSS diagnostics during HMR and recovers after the edit is fixed", async () => {
  const errors = [];
  class CssNativeCompiler {
    updateSource() {}
    removeSource() {
      return false;
    }
    transformStylesheet(id, content, path) {
      assert.equal(id, "src/app.css");
      assert.equal(path, "src/app.css");
      if (content.includes("invalid")) {
        return {
          css: content,
          diagnostics: [{
            severity: "error",
            code: "apply.unknown-utility",
            message: "unknown utility `invalid`",
            source: "src/app.css",
            start: 17,
            end: 24,
            help: "remove the utility"
          }]
        };
      }
      return { css: content.replace("@apply p-8;", "padding: 2rem;"), diagnostics: [] };
    }
    build() {
      return { css: "", diagnostics: [], stats: {
        sourcesScanned: 0,
        bytesScanned: 0,
        candidatesFound: 0,
        uniqueCandidates: 0,
        candidatesParsed: 0,
        cacheHits: 0,
        rulesGenerated: 0,
        rulesRemoved: 0
      }};
    }
  }
  const plugin = windrust({ native: CssNativeCompiler });
  const server = {
    moduleGraph: { getModuleById: async () => undefined, invalidateModule: () => {} },
    config: { logger: { warn: () => {}, error: (message) => errors.push(message) } }
  };
  await assert.rejects(
    () => plugin.handleHotUpdate({
      file: "src/app.css",
      event: { type: "update" },
      modules: [],
      read: async () => ".button { @apply invalid; }",
      server
    }),
    /unknown utility `invalid`/
  );
  assert.match(errors[0], /apply\.unknown-utility/);

  await plugin.handleHotUpdate({
    file: "src/app.css",
    event: { type: "update" },
    modules: [],
    read: async () => ".button { @apply p-8; }",
    server
  });
});

test("normalizes module IDs and removes deleted source state", async () => {
  const removed = [];
  class FakeNativeCompiler {
    updateSource() {}

    removeSource(id) {
      removed.push(id);
      return true;
    }

    build() {
      return {
        css: "",
        diagnostics: [],
        stats: {
          sourcesScanned: 0,
          bytesScanned: 0,
          candidatesFound: 0,
          uniqueCandidates: 0,
          candidatesParsed: 0,
          cacheHits: 0,
          rulesGenerated: 0,
          rulesRemoved: 0
        }
      };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  await plugin.handleHotUpdate({
    file: "/@fs/C:\\project\\App.tsx?vue&type=template",
    event: { type: "delete" },
    modules: [],
    read: async () => {
      throw new Error("deleted files must not be read");
    },
    server: {
      moduleGraph: {
        getModuleById: async () => undefined,
        invalidateModule: () => {}
      }
    }
  });

  assert.deepEqual(removed, ["C:/project/App.tsx"]);
});

test("removes deleted sources from Rollup watcher notifications", () => {
  const removed = [];
  class FakeNativeCompiler {
    updateSource() {}
    removeSource(id) {
      removed.push(id);
      return true;
    }
    build() {
      return {
        css: "",
        diagnostics: [],
        stats: {
          sourcesScanned: 0,
          bytesScanned: 0,
          candidatesFound: 0,
          uniqueCandidates: 0,
          candidatesParsed: 0,
          cacheHits: 0,
          rulesGenerated: 0,
          rulesRemoved: 0
        }
      };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  plugin.watchChange("src/removed.html?direct", { event: "delete" });
  assert.deepEqual(removed, ["src/removed.html"]);
});

test("reports non-CSS HMR diagnostics and recovers after invalid HTML is fixed", async () => {
  const errors = [];
  const sources = new Map();
  let invalidated = 0;
  const stats = {
    sourcesScanned: 1,
    bytesScanned: 1,
    candidatesFound: 1,
    uniqueCandidates: 1,
    candidatesParsed: 1,
    cacheHits: 0,
    rulesGenerated: 1,
    rulesRemoved: 0
  };
  class FakeNativeCompiler {
    updateSource(id, content) {
      sources.set(id, content);
    }
    removeSource(id) {
      return sources.delete(id);
    }
    build() {
      const invalid = [...sources.entries()].find(([, content]) => content.includes("p-[]"));
      if (invalid) {
        return {
          css: ".p-4{padding:1rem;}",
          diagnostics: [{
            severity: "error",
            code: "utility.unknown",
            message: `unknown utility in ${invalid[0]}`,
            source: invalid[0],
            start: 12,
            end: 16
          }],
          stats
        };
      }
      return { css: ".p-4{padding:1rem;}", diagnostics: [], stats };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  const server = {
    moduleGraph: {
      getModuleById: async () => ({ id: "\u0000virtual:windrust.css" }),
      invalidateModule: () => {
        invalidated += 1;
      }
    },
    config: { logger: { warn: () => {}, error: (message) => errors.push(message) } }
  };
  const update = (content) => plugin.handleHotUpdate({
    file: "src/app.html",
    event: { type: "update" },
    modules: [],
    read: async () => content,
    server
  });

  await assert.rejects(() => update('<div class="p-[]"></div>'), /unknown utility in src\/app\.html/);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /utility\.unknown/);

  await update('<div class="p-4"></div>');
  assert.equal(invalidated, 1);
});

test("reports non-CSS HMR diagnostics and recovers after invalid TSX is fixed", async () => {
  const errors = [];
  const sources = new Map();
  let invalidated = 0;
  const stats = {
    sourcesScanned: 1,
    bytesScanned: 1,
    candidatesFound: 1,
    uniqueCandidates: 1,
    candidatesParsed: 1,
    cacheHits: 0,
    rulesGenerated: 1,
    rulesRemoved: 0
  };
  class FakeNativeCompiler {
    updateSource(id, content) {
      sources.set(id, content);
    }
    removeSource(id) {
      return sources.delete(id);
    }
    build() {
      const invalid = [...sources.entries()].find(([, content]) => content.includes("bg-reed-500"));
      if (invalid) {
        return {
          css: "",
          diagnostics: [{
            severity: "error",
            code: "utility.unknown",
            message: `unknown utility in ${invalid[0]}`,
            source: invalid[0],
            start: 0,
            end: 11
          }],
          stats
        };
      }
      return { css: ".p-4{padding:1rem;}", diagnostics: [], stats };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  const server = {
    moduleGraph: {
      getModuleById: async () => ({ id: "\u0000virtual:windrust.css" }),
      invalidateModule: () => {
        invalidated += 1;
      }
    },
    config: { logger: { warn: () => {}, error: (message) => errors.push(message) } }
  };
  const update = (content) => plugin.handleHotUpdate({
    file: "src/app.tsx",
    event: { type: "update" },
    modules: [],
    read: async () => content,
    server
  });

  await assert.rejects(() => update('<div className="bg-reed-500" />'), /unknown utility in src\/app\.tsx/);
  assert.equal(errors.length, 1);

  await update('<div className="p-4" />');
  assert.equal(invalidated, 1);
});

test("refuses to load CSS while compiler errors are unresolved", () => {
  const stats = {
    sourcesScanned: 0,
    bytesScanned: 0,
    candidatesFound: 0,
    uniqueCandidates: 0,
    candidatesParsed: 0,
    cacheHits: 0,
    rulesGenerated: 0,
    rulesRemoved: 0
  };
  class ErrorNativeCompiler {
    updateSource() {}
    removeSource() {
      return false;
    }
    build() {
      return {
        css: ".p-4{padding:1rem;}",
        diagnostics: [{
          severity: "error",
          code: "utility.unknown",
          message: "unknown utility `nope`",
          source: "src/app.html",
          start: 12,
          end: 16
        }],
        stats
      };
    }
  }
  class WarningNativeCompiler extends ErrorNativeCompiler {
    build() {
      const result = super.build();
      return {
        ...result,
        diagnostics: result.diagnostics.map((diagnostic) => ({ ...diagnostic, severity: "warning" }))
      };
    }
  }

  assert.throws(
    () => windrust({ native: ErrorNativeCompiler }).load("\u0000virtual:windrust.css"),
    /unknown utility `nope`/
  );
  const warnings = [];
  const originalWarn = console.warn;
  console.warn = (message) => warnings.push(message);
  try {
    assert.equal(
      windrust({ native: WarningNativeCompiler }).load("\u0000virtual:windrust.css"),
      ".p-4{padding:1rem;}"
    );
  } finally {
    console.warn = originalWarn;
  }
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /utility\.unknown/);
});

test("includes .htm sources like .html", async () => {
  const updates = [];
  class FakeNativeCompiler {
    updateSource(id, content, path) {
      updates.push([id, content, path]);
    }
    removeSource() {
      return false;
    }
    build() {
      return {
        css: "",
        diagnostics: [],
        stats: {
          sourcesScanned: 0,
          bytesScanned: 0,
          candidatesFound: 0,
          uniqueCandidates: 0,
          candidatesParsed: 0,
          cacheHits: 0,
          rulesGenerated: 0,
          rulesRemoved: 0
        }
      };
    }
  }

  const plugin = windrust({ native: FakeNativeCompiler });
  await plugin.transform.call(
    { warn: () => {}, error: () => { throw new Error("unexpected error"); } },
    "<div />",
    "src/partial.htm"
  );
  await plugin.transform.call(
    { warn: () => {}, error: () => { throw new Error("unexpected error"); } },
    "<div />",
    "src/upper.HTM"
  );
  assert.deepEqual(updates, [
    ["src/partial.htm", "<div />", "src/partial.htm"],
    ["src/upper.HTM", "<div />", "src/upper.HTM"]
  ]);
});

test("builds once per source revision and reports aggregate diagnostics at the CSS boundary", async () => {
  let builds = 0;
  const updates = [];
  const warnings = [];
  const diagnostics = [
    { severity: "error", code: "e.first", message: "first error", source: "src/first.html" },
    {
      severity: "warning",
      code: "w.fixture",
      message: "warning",
      source: "src/second.html",
      help: "try a supported utility",
      explanation: "the current utility is unavailable",
      suggestions: ["flex"]
    },
    { severity: "error", code: "e.second", message: "second error", source: "src/second.html" }
  ];
  class DiagnosticCompiler {
    updateSource(id) { updates.push(id); }
    removeSource() { return false; }
    build() {
      builds++;
      return {
        css: "",
        diagnostics,
        stats: {
          sourcesScanned: 2,
          bytesScanned: 2,
          candidatesFound: 2,
          uniqueCandidates: 2,
          candidatesParsed: 2,
          cacheHits: 0,
          rulesGenerated: 0,
          rulesRemoved: 0
        }
      };
    }
  }

  const plugin = windrust({ native: DiagnosticCompiler });
  const cssId = plugin.resolveId("virtual:windrust.css");
  await plugin.transform("<div />", "src/first.html");
  await plugin.transform("<div />", "src/second.html");
  assert.deepEqual(updates, ["src/first.html", "src/second.html"]);
  assert.equal(builds, 0);

  const originalWarn = console.warn;
  console.warn = (message) => warnings.push(message);
  try {
    for (let iteration = 0; iteration < 2; iteration++) {
      assert.throws(() => plugin.load(cssId), /first error \[e\.first\][\s\S]*second error \[e\.second\]/);
    }
    assert.equal(builds, 1);
    assert.deepEqual(warnings, [
      "src/second.html: warning [w.fixture] (warning)\n" +
      "  help: try a supported utility\n" +
      "  explanation: the current utility is unavailable\n" +
      "  suggestions: flex"
    ]);
    await plugin.transform("<div class='flex' />", "src/second.html");
    assert.throws(() => plugin.load(cssId), /first error/);
    assert.equal(builds, 2);
  } finally {
    console.warn = originalWarn;
  }
});

for (const loadVirtualCss of [false, true]) {
  test(`reports production source errors at build end with ${loadVirtualCss ? "an early" : "no"} virtual CSS load`, async () => {
    const { plugin, context, warnings, builds } = diagnosticPlugin("build");
    await plugin.transform.call(context, "<div />", "src/entry.tsx");
    if (loadVirtualCss) {
      const cssId = plugin.resolveId("virtual:windrust.css");
      const originalWarn = console.warn;
      console.warn = context.warn;
      try {
        assert.equal(plugin.load(cssId), "");
      } finally {
        console.warn = originalWarn;
      }
    }
    await plugin.transform.call(context, "<div />", "src/late.tsx");

    assert.equal(builds(), loadVirtualCss ? 1 : 0);
    assert.throws(() => plugin.buildEnd.call(context), /src\/late\.tsx: invalid candidate/);
    assert.equal(builds(), loadVirtualCss ? 2 : 1);
    assert.deepEqual(warnings, ["src/entry.tsx: candidate warning [w.fixture] (warning)"]);
  });
}

test("reports development source errors and reuses diagnostics when a transform retries", async () => {
  const { plugin, context, warnings, builds } = diagnosticPlugin("serve");
  await plugin.transform.call(context, "<div />", "src/entry.tsx");

  for (let attempt = 0; attempt < 2; attempt++) {
    await assert.rejects(
      plugin.transform.call(context, "<div />", "src/late.tsx"),
      /src\/late\.tsx: invalid candidate/
    );
  }
  assert.equal(builds(), 2);
  assert.deepEqual(warnings, ["src/entry.tsx: candidate warning [w.fixture] (warning)"]);
});

function diagnosticPlugin(command) {
  let builds = 0;
  const warnings = [];
  const diagnostics = [{ severity: "warning", code: "w.fixture", message: "candidate warning", source: "src/entry.tsx" }];
  class DiagnosticCompiler {
    updateSource(id) {
      if (id === "src/late.tsx") {
        diagnostics.push({ severity: "error", code: "e.fixture", message: "invalid candidate", source: id });
      }
    }
    build() {
      builds++;
      return {
        css: "",
        diagnostics,
        stats: {
          sourcesScanned: 0,
          bytesScanned: 0,
          candidatesFound: 0,
          uniqueCandidates: 0,
          candidatesParsed: 0,
          cacheHits: 0,
          rulesGenerated: 0,
          rulesRemoved: 0
        }
      };
    }
  }
  const plugin = windrust({ native: DiagnosticCompiler });
  plugin.configResolved({ root: ".", publicDir: false, build: { outDir: "dist" }, command });
  const context = {
    warn: (message) => warnings.push(message),
    error: (message) => { throw new Error(message); }
  };
  return { plugin, context, warnings, builds: () => builds };
}

test("does not reprocess generated virtual CSS as an authored stylesheet", async () => {
  class FakeNativeCompiler {
    build() {
      return { css: ".p-4{padding:1rem}", diagnostics: [], stats: {
        sourcesScanned: 0, bytesScanned: 0, candidatesFound: 0, uniqueCandidates: 0,
        candidatesParsed: 0, cacheHits: 0, rulesGenerated: 0, rulesRemoved: 0
      }};
    }
    transformStylesheet() {
      assert.fail("generated CSS must not pass through the stylesheet compiler");
    }
  }

  for (const virtualModuleId of [undefined, "virtual:app.css"]) {
    const plugin = windrust({ native: FakeNativeCompiler, virtualModuleId });
    const id = plugin.resolveId(virtualModuleId ?? "virtual:utilitycss.css");
    assert.ok(id);
    const css = plugin.load(id);
    assert.equal(css, ".p-4{padding:1rem}");
    assert.equal(await plugin.transform(css, id), null);
  }
});

test("continues to transform authored virtual CSS from another plugin", async () => {
  class FakeNativeCompiler {
    transformStylesheet(id, content, path) {
      assert.equal(id, "\0virtual:external.css");
      assert.equal(path, id);
      return { css: content.replace("@apply flex;", "display:flex;"), diagnostics: [] };
    }
  }
  const plugin = windrust({ native: FakeNativeCompiler });
  assert.deepEqual(await plugin.transform(".card{@apply flex;}", "\0virtual:external.css"), {
    code: ".card{display:flex;}",
    map: null
  });
});

test("does not let query submodules overwrite authored class candidates", async () => {
  const sourceById = new Map();
  let stylesheetCalls = 0;
  class FakeNativeCompiler {
    updateSource(id, content) {
      sourceById.set(id, content);
    }
    transformStylesheet(_id, content) {
      stylesheetCalls++;
      return { css: content, diagnostics: [] };
    }
  }
  const plugin = windrust({ native: FakeNativeCompiler });
  const authored = '<div class="p-4"></div>';
  for (const [file, suffix] of [
    ["src/App.svelte", "?svelte&type=script"],
    ["src/App.vue", "?vue&type=template"],
    ["src/index.html", "?raw"],
    ["src/demo.tsx", "?inline"],
    ["src/code.ts", "?url"],
    ["src/source.jsx", "#generated"]
  ]) {
    await plugin.transform(authored, file);
    assert.equal(await plugin.transform('<div class="m-8"></div>', file + suffix), null);
    assert.equal(sourceById.get(file), authored);
  }
  await plugin.transform(authored, "src/not-imported.html?raw");
  assert.equal(sourceById.has("src/not-imported.html"), false);
  assert.equal(await plugin.transform(".a {}", "src/app.css?raw"), null);
  assert.equal(await plugin.transform(".a {}", "src/app.css?url&import"), null);
  assert.deepEqual(await plugin.transform(".a {}", "src/app.css?direct"), { code: ".a {}", map: null });
  assert.equal(stylesheetCalls, 1);
});

test("a query-only Vite import registers authored JSX, not the transformed query code", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "windrust-vite-query-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const authored = 'export default <div className="p-4" />;';
  const generated = 'export default <div className="m-8" />;';
  await writeFile(join(root, "Card.jsx"), authored);
  await writeFile(join(root, "main.js"), 'export { default } from "./Card.jsx?variant=1";');
  const sources = new Map();
  class FakeNativeCompiler {
    updateSource(id, content) { sources.set(id, content); }
    build() {
      return { css: "", diagnostics: [], stats: {
        sourcesScanned: 0, bytesScanned: 0, candidatesFound: 0, uniqueCandidates: 0,
        candidatesParsed: 0, cacheHits: 0, rulesGenerated: 0, rulesRemoved: 0
      }};
    }
    dispose() {}
  }
  await build({
    root, configFile: false, logLevel: "silent",
    plugins: [
      {
        name: "query-variant", enforce: "pre",
        transform(_source, id) {
          return id.endsWith("Card.jsx?variant=1") ? generated : null;
        }
      },
      windrust({ native: FakeNativeCompiler })
    ],
    build: {
      write: false,
      lib: { entry: "main.js", formats: ["es"] },
      rollupOptions: { external: ["react/jsx-runtime"] }
    }
  });
  assert.equal(sources.get(join(root, "Card.jsx").replaceAll("\\", "/")), authored);
  assert.equal([...sources.values()].some((source) => source.includes("m-8")), false);
});

test("query fallback stays in the project, ignores transport queries and keeps the primary source", async (t) => {
  const parent = await mkdtemp(join(tmpdir(), "windrust-vite-query-"));
  t.after(() => rm(parent, { recursive: true, force: true }));
  const root = join(parent, "site");
  await mkdir(root);
  const file = join(root, "Card.jsx");
  const other = join(parent, "Outside.jsx");
  await writeFile(file, "on disk");
  await writeFile(other, "outside the project");
  const updates = [];
  const watched = [];
  class FakeNativeCompiler {
    updateSource(_id, content) { updates.push(content); }
  }
  const plugin = windrust({ native: FakeNativeCompiler });
  plugin.configResolved({ root, publicDir: false, build: { outDir: "dist" } });
  const transform = plugin.transform.bind({ addWatchFile: (id) => watched.push(id) });
  for (const query of ["?raw", "?inline", "?import&url", "#fragment"]) {
    await transform("generated", file + query);
  }
  await transform("generated", other + "?variant=1");
  assert.deepEqual(updates, []);
  await transform("generated", file + "?variant=1");
  await writeFile(file, "changed on disk");
  await plugin.watchChange(file, { event: "update" });
  await transform("primary", file);
  await writeFile(file, "must not replace primary");
  await plugin.watchChange(file, { event: "update" });
  await transform("generated", file + "?variant=2");
  assert.deepEqual(updates, ["on disk", "changed on disk", "primary"]);
  assert.deepEqual(watched, [file.replaceAll("\\", "/")]);
});

test("a Vite watch rebuild refreshes query-only sources from disk", { timeout: 15000 }, async (t) => {
  const root = await mkdtemp(join(tmpdir(), "windrust-vite-watch-"));
  const file = join(root, "Card.jsx");
  const authored = (utility) => `export default <div className="${utility}" />;`;
  const writes = [];
  let watcher;
  t.after(async () => {
    await watcher?.close();
    await rm(root, { recursive: true, force: true });
  });
  await writeFile(file, authored("p-4"));
  await writeFile(join(root, "main.js"), 'export { default } from "./Card.jsx?variant=1";');
  class FakeNativeCompiler {
    updateSource(id, content) {
      if (id.endsWith("/Card.jsx")) writes.push(content);
    }
    build() {
      return { css: "", diagnostics: [], stats: {
        sourcesScanned: 0, bytesScanned: 0, candidatesFound: 0, uniqueCandidates: 0,
        candidatesParsed: 0, cacheHits: 0, rulesGenerated: 0, rulesRemoved: 0
      }};
    }
    dispose() {}
  }
  watcher = await build({
    root, configFile: false, logLevel: "silent", plugins: [windrust({ native: FakeNativeCompiler })],
    build: {
      watch: {}, write: false, lib: { entry: "main.js", formats: ["es"] },
      rollupOptions: { external: ["react/jsx-runtime"] }
    }
  });
  await new Promise((finish, fail) => {
    let buildCount = 0;
    watcher.on("event", (event) => {
      if (event.code === "ERROR") fail(event.error);
      if (event.code !== "END") return;
      if (++buildCount === 1) {
        void writeFile(file, authored("m-8")).catch(fail);
      } else {
        finish();
      }
    });
  });
  assert.deepEqual(writes, [authored("p-4"), authored("m-8")]);
});
