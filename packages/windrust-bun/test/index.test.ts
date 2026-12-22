import { strict as assert } from "node:assert";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "bun:test";
import windrustDefault, { windrust } from "../dist/index.js";

type SourceMap = Map<string, string>;

test("validates Bun options before lazy compiler creation", () => {
  let constructed = 0;
  class Native { constructor() { constructed++; } }
  for (const options of [
    null, [], { native: Native, specifier: 1 }, { native: Native, debug: "yes" },
    { native: Native, config: null }, { native: Native, extractionMode: "ast" },
    { native: Native, serveEntrypoints: [] }, { native: Native, serveEntrypoints: [" "] },
    { native: Native, serveEntrypoints: "index.html" }
  ]) assert.throws(() => windrust(options as never));
  for (const specifier of ["", "  "]) {
    assert.throws(() => windrust({ native: Native as never, specifier }), /specifier must be a non-empty string/);
  }
  assert.equal(constructed, 0);
  windrust({ native: Native as never, specifier: "virtual:css", debug: false, serveEntrypoints: ["index.html"] });
  assert.equal(constructed, 0);
});

const STATS = {
  sourcesScanned: 0,
  bytesScanned: 0,
  candidatesFound: 0,
  uniqueCandidates: 0,
  candidatesParsed: 0,
  cacheHits: 0,
  rulesGenerated: 0,
  rulesRemoved: 0
};

class FakeNativeCompiler {
  private readonly sources: SourceMap = new Map();

  public constructor(_pretty = false) {}

  public updateSource(id: string, content: string): void {
    this.sources.set(id, content);
  }

  public removeSource(id: string): boolean {
    return this.sources.delete(id);
  }

  public transformStylesheet(_id: string, content: string) {
    const replacements: Record<string, string> = {
      "@apply p-4;": "padding: 1rem;",
      "@apply p-8;": "padding: 2rem;",
      "@apply hover:bg-red-500;": "background-color: #ef4444;"
    };
    let css = content;
    for (const [from, to] of Object.entries(replacements)) {
      css = css.replaceAll(from, to);
    }
    return { css, diagnostics: [] };
  }

  public build() {
    const diagnostics = [...this.sources.entries()]
      .filter(([, content]) => content.includes("utility-error"))
      .map(([source]) => ({
        severity: "error" as const,
        code: "UTILITY001",
        message: "invalid arbitrary value",
        source,
        start: 10,
        end: 24,
        help: "expected a balanced CSS value"
      }));
    const warnings = [...this.sources.entries()]
      .filter(([, content]) => content.includes("utility-warning"))
      .map(([source]) => ({
        severity: "warning" as const,
        code: "UTILITY002",
        message: "fixture warning",
        source,
        start: 2,
        end: 8,
        help: "remove the fixture marker"
      }));
    const classes = new Set<string>();
    for (const content of this.sources.values()) {
      for (const match of content.matchAll(/\b(?:flex|grid|p-4|p-8|bg-red-500)\b/g)) {
        classes.add(match[0]);
      }
    }
    const rules: Record<string, string> = {
      "bg-red-500": ".bg-red-500{background-color:#ef4444;}",
      flex: ".flex{display:flex;}",
      grid: ".grid{display:grid;}",
      "p-4": ".p-4{padding:1rem;}",
      "p-8": ".p-8{padding:2rem;}"
    };
    const css = [...classes].sort().map((name) => rules[name]).join("");
    return {
      css,
      diagnostics: [...diagnostics, ...warnings],
      stats: { ...STATS, sourcesScanned: this.sources.size, bytesScanned: [...this.sources.values()].join("").length }
    };
  }
}

test("exports a configurable factory and a Bunfig-compatible default plugin", () => {
  assert.equal(typeof windrustDefault.setup, "function");
  assert.equal(windrustDefault.name, "windrust-bun");
  assert.equal(typeof windrust().setup, "function");
});

for (const specifier of ["windrust", "utilitycss"]) {
  test(`generates CSS from HTML linked to the ${specifier} virtual stylesheet`, async () => {
    const root = await makeProject({
      "index.html": `<link rel="stylesheet" href="${specifier}"><main class="p-4"></main>`
    });
    try {
      const output = await build(root, windrust({ native: FakeNativeCompiler }), "index.html");
      assert.equal(output.result.success, true, JSON.stringify(output.result.logs));
      assert.match(output.css, /\.p-4\s*\{\s*padding:\s*1rem;/);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}

test("extracts JavaScript and TSX module graph sources", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./helpers.js"; import "./Button.tsx"; import "windrust";',
    "helpers.js": 'export const classes = cn("flex", "p-4");',
    "Button.tsx": 'export const Button = () => <button className={clsx("flex", active && "p-4")} />;'
  });
  try {
    const output = await build(root, windrust({ native: FakeNativeCompiler }), "entry.ts");
    assert.equal(output.result.success, true, JSON.stringify(output.result.logs));
    assert.match(output.css, /\.flex\s*\{\s*display:\s*flex;/);
    assert.match(output.css, /\.p-4\s*\{\s*padding:\s*1rem;/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retains modules reached through Bun path aliases", async () => {
  const root = await makeProject({
    "tsconfig.json": JSON.stringify({ compilerOptions: { baseUrl: ".", paths: { "@/*": ["./*"] } } }),
    "entry.ts": 'import "@/Button"; import "windrust";',
    "Button.ts": 'export const Button = () => "p-4";'
  });
  try {
    const output = await build(root, windrust({ native: FakeNativeCompiler }), "entry.ts");
    assert.equal(output.result.success, true, JSON.stringify(output.result.logs));
    assert.match(output.css, /\.p-4\s*\{\s*padding:\s*1rem;/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("rebuilds from the current graph without stale replacement or deleted-source CSS", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./source.ts"; import "windrust";',
    "source.ts": 'export const classes = "p-4";'
  });
  let constructors = 0;
  let updates = 0;
  class CountingNativeCompiler extends FakeNativeCompiler {
    public constructor(pretty = false) {
      super(pretty);
      constructors += 1;
    }
    public override updateSource(id: string, content: string): void {
      updates += 1;
      super.updateSource(id, content);
    }
  }
  const plugin = windrust({ native: CountingNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.p-4\s*\{\s*padding:\s*1rem;/);
    const initialUpdates = updates;
    await build(root, plugin, "entry.ts");
    assert.equal(updates, initialUpdates);

    await writeFile(join(root, "source.ts"), 'export const classes = "p-8";');
    const second = await build(root, plugin, "entry.ts");
    assert.match(second.css, /\.p-8\s*\{\s*padding:\s*2rem;/);
    assert.doesNotMatch(second.css, /\.p-4\s*\{/);

    await writeFile(join(root, "entry.ts"), 'import "windrust";');
    const third = await build(root, plugin, "entry.ts");
    assert.doesNotMatch(third.css, /\.p-(?:4|8)\s*\{/);
    assert.equal(constructors, 1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retains unchanged modules during an incremental HMR graph rebuild", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./a.ts"; import "./b.ts"; import "windrust";',
    "a.ts": 'export const classes = "p-4";',
    "b.ts": 'export const classes = "flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.p-4\s*\{/);
    assert.match(first.css, /\.flex\s*\{/);

    await writeFile(join(root, "a.ts"), 'export const classes = "p-8";');
    const second = await build(root, plugin, "entry.ts");
    assert.match(second.css, /\.p-8\s*\{/);
    assert.match(second.css, /\.flex\s*\{/);
    assert.doesNotMatch(second.css, /\.p-4\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("rebuilds an HTML-only edit through the live source graph", async () => {
  const root = await makeProject({
    "index.html": '<link rel="stylesheet" href="windrust"><main class="p-4"></main>'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "index.html");
    assert.match(first.css, /\.p-4\s*\{/);

    await writeFile(
      join(root, "index.html"),
      '<link rel="stylesheet" href="windrust"><main class="p-8"></main>'
    );
    const second = await build(root, plugin, "index.html");
    assert.match(second.css, /\.p-8\s*\{/);
    assert.doesNotMatch(second.css, /\.p-4\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("rebuilds a TSX-only edit while preserving the imported graph", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./Button.tsx"; import "windrust";',
    "Button.tsx": 'export const Button = () => <button className="p-4" />;'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.p-4\s*\{/);

    await writeFile(join(root, "Button.tsx"), 'export const Button = () => <button className="p-8" />;');
    const second = await build(root, plugin, "entry.ts");
    assert.match(second.css, /\.p-8\s*\{/);
    assert.doesNotMatch(second.css, /\.p-4\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("emits byte-identical CSS for the same graph twice", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./source.ts"; import "windrust";',
    "source.ts": 'export const classes = "p-8 flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    const second = await build(root, plugin, "entry.ts");
    assert.equal(second.css, first.css);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("fails the Bun build for errors and keeps warnings visible", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./source.ts"; import "windrust";',
    "source.ts": 'export const classes = "utility-error utility-warning";'
  });
  const warnings: string[] = [];
  const originalWarn = console.warn;
  console.warn = (...values: unknown[]) => warnings.push(values.join(" "));
  try {
    await assert.rejects(
      () => build(root, windrust({ native: FakeNativeCompiler }), "entry.ts"),
      /Bundle failed/
    );
    assert.match(warnings.join("\n"), /UTILITY002/);
    assert.match(warnings.join("\n"), /help: remove the fixture marker/);
    assert.match(warnings.join("\n"), /line 1, column 3/);
    assert.match(warnings.join("\n"), /\| export const classes/);
  } finally {
    console.warn = originalWarn;
    await rm(root, { recursive: true, force: true });
  }
});

test("maps unordered Unicode diagnostics and bounds long-line excerpts", async () => {
  const line = "α😀 xyz utility-one and utility-two";
  const source = `first line\n${line}\n${"x".repeat(20_000)}😀marker${"y".repeat(20_000)}`;
  const root = await makeProject({ "source.ts": source });
  const path = join(root, "source.ts");
  class LocationCompiler extends FakeNativeCompiler {
    private sourceId = "";
    public override updateSource(id: string, content: string): void {
      this.sourceId = id;
      super.updateSource(id, content);
    }
    public override build() {
      const base = super.build();
      const diagnostics = ["marker", "utility-two", "utility-one"].map((name) => {
        const start = Buffer.byteLength(source.slice(0, source.indexOf(name)), "utf8");
        return {
          severity: "warning" as const, code: name, message: name, source: this.sourceId,
          start, end: start + Buffer.byteLength(name, "utf8"), help: "fixture"
        };
      });
      return { ...base, diagnostics };
    }
  }
  const warnings: string[] = [];
  const originalWarn = console.warn;
  console.warn = (...values: unknown[]) => warnings.push(values.join(" "));
  try {
    const hooks = captureHooks(windrust({ native: LocationCompiler }));
    await hooks.start();
    await hooks.load(path, "file");
    await hooks.css();
    assert.equal(warnings.length, 3);
    assert.match(warnings[0], /line 3, column 20002/);
    assert.ok(warnings[0].split("\n")[1].length < 160, "long excerpt is capped");
    assert.match(warnings[1], /line 2, column 24/);
    assert.match(warnings[2], /line 2, column 8/);
    assert.ok(warnings[1].includes(`| ${line}`));
    assert.match(warnings[1], /\| {24}\^{11}: utility-two/);
    assert.match(warnings[2], /\| {8}\^{11}: utility-one/);
  } finally {
    console.warn = originalWarn;
    await rm(root, { recursive: true, force: true });
  }
});

test("transforms imported CSS through the stylesheet API", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./app.css"; import "windrust";',
    "app.css": ".button { @apply p-4; }"
  });
  try {
    const output = await build(root, windrust({ native: FakeNativeCompiler }), "entry.ts");
    assert.equal(output.result.success, true, JSON.stringify(output.result.logs));
    assert.match(output.css, /\.button\s*\{\s*padding:\s*1rem;/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("rejects unsupported stylesheet build directives with actionable diagnostics", async () => {
  const root = await makeProject({
    "app.css": '@plugin "./theme.json"; @source "./templates"; @source inline("flex");'
  });
  class DirectiveCompiler extends FakeNativeCompiler {
    override transformStylesheet(_id: string, _source: string) {
      return {
        css: "", diagnostics: [],
        plugins: ["./theme.json"],
        sources: [{ kind: "path", value: "./templates" }, { kind: "inline", value: "flex" }]
      };
    }
  }
  try {
    const hooks = captureHooks(windrust({ native: DirectiveCompiler }));
    await hooks.start();
    await assert.rejects(async () => hooks.load(join(root, "app.css"), "file"), (error: Error) => {
      assert.match(error.message, /app\.css: @plugin.*stylesheet\.unsupported-plugin/);
      assert.match(error.message, /app\.css: @source.*stylesheet\.unsupported-source/);
      assert.match(error.message, /use the WindRust CLI/);
      return true;
    });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("updates imported CSS during an incremental development build", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./app.css"; import "windrust";',
    "app.css": ".button { @apply p-4; }"
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /padding:\s*1rem/);
    await writeFile(join(root, "app.css"), ".button { @apply p-8; }");
    const second = await build(root, plugin, "entry.ts");
    assert.match(second.css, /padding:\s*2rem/);
    assert.doesNotMatch(second.css, /padding:\s*1rem/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("serves fresh utility CSS after an HTML route removes and reimports a source", async () => {
  const leafEntrypoint = '<script type="module" src="./leaf.ts"></script>';
  const page = (script: string) =>
    `<!doctype html><link rel="stylesheet" href="windrust">${script}<main class="p-4"></main>`;
  const adapter = import.meta.resolve("../dist/index.js");
  const root = await makeProject({
    "bunfig.toml": '[serve.static]\nplugins = ["./windrust.plugin.ts"]\n',
    "windrust.plugin.ts": `import { windrust } from ${JSON.stringify(adapter)};
      const STATS = ${JSON.stringify(STATS)};
      ${FakeNativeCompiler.toString()}
      export default windrust({ native: FakeNativeCompiler, serveEntrypoints: ["./index.html"] });`,
    "server.ts": `import page from "./index.html";
      const server = Bun.serve({
        port: 0,
        hostname: "127.0.0.1",
        development: { hmr: true, console: false },
        routes: { "/": page }
      });
      await Bun.write("./server-url", server.url.href);`,
    "index.html": page(leafEntrypoint),
    "leaf.ts": 'console.log("p-8");'
  });
  const server = Bun.spawn([process.execPath, "server.ts"], { cwd: root, stdout: "ignore", stderr: "inherit" });
  try {
    let url = "";
    await checkEventually(async () => {
      url = await Bun.file(join(root, "server-url")).text();
      assert.ok(url);
    });

    async function checkCss(expected: RegExp, absent?: RegExp) {
      await checkEventually(async () => {
        const html = await fetch(url, { signal: AbortSignal.timeout(1_000) });
        assert.equal(html.status, 200);
        const stylesheet = /<link[^>]*href="([^"]+\.css)"/.exec(await html.text())?.[1];
        assert.ok(stylesheet, "Bun should expose the bundled CSS route");
        const response = await fetch(new URL(stylesheet, url), { signal: AbortSignal.timeout(1_000) });
        assert.equal(response.status, 200);
        const css = await response.text();
        assert.match(css, /[.]p-4\s*[{]/);
        assert.match(css, expected);
        if (absent) assert.doesNotMatch(css, absent);
      });
    }
    const old = /[.]p-8\s*[{]/;
    const replacement = /[.]flex\s*[{]/;
    await checkCss(old, replacement);

    // Bun reloads the stylesheet when the HTML route changes. Do not assert
    // that JS-only HMR invokes the virtual stylesheet loader.
    await writeFile(join(root, "index.html"), page(""));
    await checkCss(/[.]p-4\s*[{]/, old);
    // The old file can be safely removed once Bun no longer imports it.
    await rm(join(root, "leaf.ts"));

    await writeFile(join(root, "leaf.ts"), 'console.log("flex");');
    await writeFile(join(root, "index.html"), page(leafEntrypoint));
    await checkCss(replacement, old);
  } finally {
    server.kill();
    await server.exited;
    await rm(root, { recursive: true, force: true });
  }
}, 15_000);

async function checkEventually(check: () => Promise<void>): Promise<void> {
  const until = Date.now() + 3_000;
  for (;;) {
    try {
      await check();
      return;
    } catch (error) {
      if (Date.now() >= until) throw error;
      await Bun.sleep(25);
    }
  }
}

test("does not require bundler entrypoints in Bun's serve lifecycle", () => {
  type SetupBuild = Parameters<NonNullable<ReturnType<typeof windrust>["setup"]>>[0];
  let onEnd: (() => void) | undefined;
  const build = {
    config: {},
    onStart() {},
    onResolve() {},
    onLoad() {},
    onEnd(callback: () => void) {
      onEnd = callback;
    }
  } as unknown as SetupBuild;

  windrust({ native: FakeNativeCompiler }).setup(build);
  assert.ok(onEnd);
  assert.doesNotThrow(() => onEnd?.());
});

test("recovers after an incremental diagnostic and handles graph creation/removal", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./a.ts"; import "./b.ts"; import "windrust";',
    "a.ts": 'export const classes = "p-4";',
    "b.ts": 'export const classes = "flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler, debug: true });
  const debugErrors: string[] = [];
  const originalError = console.error;
  console.error = (...values: unknown[]) => debugErrors.push(values.join(" "));
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.p-4/);
    assert.match(first.css, /\.flex/);

    await writeFile(join(root, "a.ts"), 'export const classes = "utility-error";');
    let failure: unknown;
    try {
      await build(root, plugin, "entry.ts");
    } catch (error) {
      failure = error;
    }
    assert.ok(failure);
    assert.match(debugErrors.join("\n"), /Bun HMR keeps the last successful bundle/);

    await writeFile(join(root, "a.ts"), 'export const classes = "p-8";');
    await writeFile(join(root, "entry.ts"), 'import "./a.ts"; import "./c.ts"; import "windrust";');
    await writeFile(join(root, "c.ts"), 'export const classes = "grid";');
    const recovered = await build(root, plugin, "entry.ts");
    assert.equal(recovered.result.success, true, JSON.stringify(recovered.result.logs));
    assert.match(recovered.css, /\.p-8/);
    assert.match(recovered.css, /\.grid/);
    assert.doesNotMatch(recovered.css, /\.flex/);
  } finally {
    console.error = originalError;
    await rm(root, { recursive: true, force: true });
  }
});

test("ignores fragments, URLs, and missing assets when pruning the source graph", async () => {
  const poisonedTemplate =
    'const template = \'<a href="#section"><img src="/assets/logo.png">' +
    '<img src="missing.png"><img src="https://cdn.example/x.png"><img src="data:image/png;base64,AAA">\';';
  const root = await makeProject({
    "entry.ts": `import "./used.ts";\nimport "./stale.ts";\nimport "windrust";\n${poisonedTemplate}\n`,
    "used.ts": 'export const classes = "p-4";',
    "stale.ts": 'export const classes = "flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.flex\s*\{/);

    await writeFile(
      join(root, "entry.ts"),
      `import "./used.ts";\nimport "windrust";\n${poisonedTemplate}\n`
    );
    const second = await build(root, plugin, "entry.ts");
    assert.equal(second.result.success, true, JSON.stringify(second.result.logs));
    assert.match(second.css, /\.p-4\s*\{/);
    assert.doesNotMatch(second.css, /\.flex\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("prunes unreachable modules despite real HTML fragment and asset references", async () => {
  const root = await makeProject({
    "index.html":
      '<link rel="stylesheet" href="windrust">' +
      '<a href="#section">section</a>' +
      '<img src="logo.png" alt="">' +
      '<img src="https://cdn.example/x.png" alt="">' +
      '<img src="data:image/png;base64,AAA" alt="">' +
      '<main class="p-4"></main>',
    "logo.png": "fake-png-bytes",
    "entry.ts": 'import "./used.ts";\nimport "./stale.ts";\nimport "windrust";\n',
    "used.ts": 'export const classes = "grid";',
    "stale.ts": 'export const classes = "flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  const buildAll = async () => {
    const result = await Bun.build({
      entrypoints: [join(root, "index.html"), join(root, "entry.ts")],
      outdir: join(root, "out"),
      plugins: [plugin],
      target: "browser"
    });
    const outputs = await Promise.all(result.outputs.map((artifact) => artifact.text()));
    const css = outputs.find((contents, index) => result.outputs[index].path.endsWith(".css")) ?? "";
    return { result, css };
  };
  try {
    const first = await buildAll();
    assert.equal(first.result.success, true, JSON.stringify(first.result.logs));
    assert.match(first.css, /\.flex\s*\{/);

    await writeFile(join(root, "entry.ts"), 'import "./used.ts";\nimport "windrust";\n');
    const second = await buildAll();
    assert.equal(second.result.success, true, JSON.stringify(second.result.logs));
    assert.match(second.css, /\.p-4\s*\{/);
    assert.match(second.css, /\.grid\s*\{/);
    assert.doesNotMatch(second.css, /\.flex\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("drops deleted files from the graph and recovers when they return", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./used.ts";\nimport "./doomed.ts";\nimport "windrust";\n',
    "used.ts": 'export const classes = "p-4";',
    "doomed.ts": 'export const classes = "flex";'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const first = await build(root, plugin, "entry.ts");
    assert.match(first.css, /\.flex\s*\{/);

    await rm(join(root, "doomed.ts"), { force: true });
    await writeFile(join(root, "entry.ts"), 'import "./used.ts";\nimport "windrust";\n');
    const second = await build(root, plugin, "entry.ts");
    assert.equal(second.result.success, true, JSON.stringify(second.result.logs));
    assert.match(second.css, /\.p-4\s*\{/);
    assert.doesNotMatch(second.css, /\.flex\s*\{/);

    await writeFile(join(root, "doomed.ts"), 'export const classes = "flex";');
    await writeFile(
      join(root, "entry.ts"),
      'import "./used.ts";\nimport "./doomed.ts";\nimport "windrust";\n'
    );
    const third = await build(root, plugin, "entry.ts");
    assert.equal(third.result.success, true, JSON.stringify(third.result.logs));
    assert.match(third.css, /\.flex\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("extracts classes from imported .htm modules like .html", async () => {
  // NOTE: .htm files reach the adapter through imports. Bun 1.4.0 crashes on
  // Windows when an .htm file is used as a bundler entrypoint, so entries use
  // .html (covered above) while this test pins adapter-level .htm parity.
  const root = await makeProject({
    "entry.ts": 'import "./page.htm";\nimport "windrust";\n',
    "page.htm": '<main class="p-4"></main>'
  });
  const plugin = windrust({ native: FakeNativeCompiler });
  try {
    const { result, css } = await build(root, plugin, "entry.ts");
    assert.equal(result.success, true, JSON.stringify(result.logs));
    assert.match(css, /\.p-4\s*\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

async function makeProject(files: Record<string, string>): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), "windrust-bun-test-"));
  await mkdir(join(root, "out"), { recursive: true });
  for (const [relativePath, content] of Object.entries(files)) {
    await writeFile(join(root, relativePath), content);
  }
  return root;
}

async function build(root: string, plugin: ReturnType<typeof windrust>, entry: string) {
  const result = await Bun.build({
    entrypoints: [join(root, entry)],
    outdir: join(root, "out"),
    plugins: [plugin],
    target: "browser",
    jsx: { runtime: "classic", factory: "h" }
  });
  const outputs = await Promise.all(result.outputs.map((artifact) => artifact.text()));
  const css = outputs.find((contents, index) => result.outputs[index].path.endsWith(".css")) ?? "";
  return { result, css };
}

test("retains cached modules reached through compact imports and re-exports", async () => {
  const root = await makeProject({
    "entry.ts": 'import{classes}from"./barrel.ts"; import "./old.ts"; import "windrust"; console.log(classes);',
    "barrel.ts": 'export{classes}from"./widget.ts";',
    "widget.ts": 'export const classes = "flex";',
    "old.ts": 'export const unused = "p-8";'
  });
  try {
    const entry = join(root, "entry.ts");
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler }), [entry]);
    await hooks.start();
    for (const path of [entry, join(root, "barrel.ts"), join(root, "widget.ts"), join(root, "old.ts")]) {
      await hooks.load(path, "file");
    }
    assert.match(await hooks.css(), /\.flex\{/);
    assert.match(await hooks.css(), /\.p-8\{/);

    await writeFile(entry, 'import{classes}from"./barrel.ts"; import "windrust"; console.log(classes);');
    await hooks.start();
    // Bun may only replay the entry's loader on an incremental rebuild.
    await hooks.load(entry, "file");
    const css = await hooks.css();
    assert.match(css, /\.flex\{/);
    assert.doesNotMatch(css, /\.p-8\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retains sources behind an unobserved intermediate dependency", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./middle.ts"; import "windrust";',
    "middle.ts": 'import "./leaf.ts";',
    "leaf.ts": 'export const utilities = "p-8";'
  });
  try {
    const entry = join(root, "entry.ts");
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler }), [entry]);
    await hooks.start();
    await hooks.load(entry, "file");
    // A previous build loaded the leaf through an intermediate handled by another plugin.
    await hooks.load(join(root, "leaf.ts"), "file");
    assert.match(await hooks.css(), /[.]p-8[{]/);

    await hooks.start();
    await hooks.load(entry, "file");
    assert.match(await hooks.css(), /[.]p-8[{]/);

    await writeFile(entry, 'import "windrust";');
    await hooks.start();
    await hooks.load(entry, "file");
    assert.doesNotMatch(await hooks.css(), /[.]p-8[{]/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retains live cached routes while pruning deleted sources with no entrypoints", async () => {
  const root = await makeProject({
    "cached.ts": 'export const utilities = "p-4";',
    "deleted.ts": 'export const utilities = "p-8";'
  });
  try {
    const cached = join(root, "cached.ts");
    const deleted = join(root, "deleted.ts");
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler }));
    await hooks.start();
    await hooks.load(cached, "file");
    await hooks.load(deleted, "file");
    assert.match(await hooks.css(), /[.]p-8[{]/);

    await rm(deleted);
    // Serve HMR can skip onStart and not replay the unaffected route.
    const rebuilt = await hooks.css();
    assert.match(rebuilt, /[.]p-4[{]/);
    assert.doesNotMatch(rebuilt, /[.]p-8[{]/);

    await writeFile(deleted, 'export const utilities = "flex";');
    await hooks.load(deleted, "file");
    assert.match(await hooks.css(), /[.]flex[{]/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("prunes existing unreachable modules from declared serve entrypoints", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./old.ts"; import "windrust";',
    "old.ts": 'export const utilities = "p-8";'
  });
  try {
    const entry = join(root, "entry.ts");
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler, serveEntrypoints: [entry] }));
    await hooks.start();
    await hooks.load(entry, "file");
    await hooks.load(join(root, "old.ts"), "file");
    assert.match(await hooks.css(), /[.]p-8[{]/);

    await writeFile(entry, 'import "windrust";');
    // The changed importer is replayed without a new onStart event.
    await hooks.load(entry, "file");
    assert.doesNotMatch(await hooks.css(), /[.]p-8[{]/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retains sources for a reachable opaque component and prunes them after it is removed", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./widget.vue"; import "windrust";',
    "widget.vue": '<template><div class="grid" /></template>',
    "indirect.ts": 'export const classes = "p-8";'
  });
  try {
    const entry = join(root, "entry.ts");
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler }), [entry]);
    await hooks.start();
    for (const path of [entry, join(root, "widget.vue"), join(root, "indirect.ts")]) {
      await hooks.load(path, "file");
    }
    assert.match(await hooks.css(), /\.p-8\{/);

    await hooks.start();
    await hooks.load(entry, "file");
    assert.match(await hooks.css(), /\.p-8\{/);

    await writeFile(entry, 'import "windrust";');
    await hooks.start();
    await hooks.load(entry, "file");
    const css = await hooks.css();
    assert.doesNotMatch(css, /\.grid\{/);
    assert.doesNotMatch(css, /\.p-8\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("re-resolves imports whose unchanged importer was not replayed", async () => {
  const root = await makeProject({
    "entry.ts": 'import "./button"; import "windrust";'
  });
  try {
    const entry = join(root, "entry.ts");
    const directoryButton = join(root, "button");
    const previous = join(directoryButton, "index.ts");
    const next = join(root, "button.ts");
    await mkdir(directoryButton);
    await writeFile(previous, 'export const classes = "flex";');
    const hooks = captureHooks(windrust({ native: FakeNativeCompiler }), [entry]);
    await hooks.start();
    await hooks.load(entry, "file");
    await hooks.load(previous, "file");
    assert.match(await hooks.css(), /\.flex\{/);

    // The new module takes precedence, while the importer text and old module stay on disk.
    await writeFile(next, 'export const classes = "grid";');
    await hooks.start();
    await hooks.load(next, "file");
    const css = await hooks.css();
    assert.match(css, /\.grid\{/);
    assert.doesNotMatch(css, /\.flex\{/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("retries initial compiler creation from the next loader", async () => {
  let attempts = 0;
  class IntermittentNativeCompiler extends FakeNativeCompiler {
    public constructor(pretty = false) {
      super(pretty);
      if (++attempts === 1) {
        throw new Error("temporary native loading error");
      }
    }
  }

  const hooks = captureHooks(windrust({ native: IntermittentNativeCompiler }));
  assert.throws(() => hooks.start(), /temporary native loading error/);
  assert.equal(await hooks.css(), "");
  await hooks.start();
  assert.equal(attempts, 2);
});

function captureHooks(plugin: ReturnType<typeof windrust>, entrypoints?: readonly string[]) {
  let onStart: Bun.OnStartCallback | undefined;
  const loaders: Array<{ filter: RegExp; namespace: string; load: Bun.OnLoadCallback }> = [];
  const builder = {
    config: { entrypoints },
    onStart(callback: Bun.OnStartCallback) { onStart = callback; },
    onResolve() {},
    onLoad(options: { filter: RegExp; namespace: string }, callback: Bun.OnLoadCallback) {
      loaders.push({ ...options, load: callback });
    },
    onEnd() {}
  } as unknown as Parameters<typeof plugin.setup>[0];
  plugin.setup(builder);
  assert.ok(onStart);
  const load = (path: string, namespace: string) => {
    const loader = loaders.find((entry) => entry.namespace === namespace && entry.filter.test(path));
    assert.ok(loader, `missing ${namespace} loader for ${path}`);
    return loader.load({ path, namespace, loader: "file", defer: async () => {} });
  };

  return {
    start: onStart,
    load,
    async css(): Promise<string> {
      const result = await load("generated.css", "windrust");
      assert.ok(result && "contents" in result);
      assert.equal(typeof result.contents, "string");
      return result.contents as string;
    }
  };
}
