import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import { runInNewContext } from "node:vm";

import { createBundledWasmCompiler, createWasmCompiler, createWasmCompilerAdapter } from "../dist/index.js";

function isolatedPackage(t) {
  const root = mkdtempSync(join(tmpdir(), "windrust-wasm-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "dist", "bindings"), { recursive: true });
  writeFileSync(join(root, "package.json"), '{"type":"module"}');
  copyFileSync(new URL("../dist/index.js", import.meta.url), join(root, "dist", "index.js"));
  copyFileSync(new URL("../dist/validation.js", import.meta.url), join(root, "dist", "validation.js"));
  copyFileSync(new URL("../dist/index.d.ts", import.meta.url), join(root, "dist", "index.d.ts"));
  writeFileSync(join(root, "dist", "bindings", "windrust_wasm_bg.wasm"),
    new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
  return root;
}

const stubBindings = `
export const calls = [];
let failNext = false;
export function failOnce() { failNext = true; }
export default async function init(options) {
  calls.push(options);
  if (failNext) { failNext = false; throw new Error("initialization failed"); }
}
export function initSync({ module }) {
  if (!(module instanceof WebAssembly.Module)) throw new Error("mismatched bindings");
}
export class WasmCompiler {
  updateSource() {}
  build() { return { css: ".flex{display:flex;}" }; }
  free() {}
}
`;

test("bundled initialization snapshots byte views and compares their contents", async (t) => {
  const root = isolatedPackage(t);
  const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
  writeFileSync(bindingPath, stubBindings);
  const api = await import(pathToFileURL(join(root, "dist", "index.js")).href);
  const bindings = await import(pathToFileURL(bindingPath).href);
  const first = new Uint8Array([90, 1, 2, 3, 91]).subarray(1, 4);
  const backing = new Uint8Array([80, 81, 1, 2, 3, 82]);
  const second = new DataView(backing.buffer, 2, 3);
  const firstCall = api.createBundledWasmCompiler({ moduleSource: first });
  const secondCall = api.createBundledWasmCompiler({ moduleSource: second });
  first.fill(9);
  backing.fill(8);
  await assert.rejects(api.createBundledWasmCompiler({ moduleSource: first }), /different moduleSource/);
  await assert.rejects(api.createBundledWasmCompiler({ moduleSource: new Uint8Array([1, 2]) }), /different moduleSource/);
  const [one, two] = await Promise.all([firstCall, secondCall]);
  const equal = await api.createBundledWasmCompiler({ moduleSource: new Uint8Array([1, 2, 3]).buffer });
  assert.equal(bindings.calls.length, 1);
  assert.deepEqual([...bindings.calls[0].module_or_path], [1, 2, 3]);
  one.free();
  two.free();
  equal.free();
});

test("initialization snapshots foreign buffers and mutable URLs", async (t) => {
  const root = isolatedPackage(t);
  const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
  writeFileSync(bindingPath, stubBindings);
  const api = await import(pathToFileURL(join(root, "dist", "index.js")).href);
  const bindings = await import(pathToFileURL(bindingPath).href);
  const foreign = runInNewContext("new Uint8Array([1,2,3]).buffer");
  const pending = api.createBundledWasmCompiler({ moduleSource: foreign });
  new Uint8Array(foreign).fill(9);
  const compiler = await pending;
  assert.deepEqual([...bindings.calls[0].module_or_path], [1, 2, 3]);
  compiler.free();

  const secondRoot = isolatedPackage(t);
  const secondBinding = join(secondRoot, "dist", "bindings", "windrust_wasm.js");
  writeFileSync(secondBinding, stubBindings);
  const otherWasm = join(secondRoot, "dist", "bindings", "other.wasm");
  writeFileSync(otherWasm, new Uint8Array([9, 9]));
  const secondApi = await import(pathToFileURL(join(secondRoot, "dist", "index.js")).href);
  const secondBindings = await import(pathToFileURL(secondBinding).href);
  const url = pathToFileURL(join(secondRoot, "dist", "bindings", "windrust_wasm_bg.wasm"));
  const secondPending = secondApi.createBundledWasmCompiler({ moduleSource: url });
  url.pathname = pathToFileURL(otherWasm).pathname;
  const secondCompiler = await secondPending;
  assert.deepEqual([...secondBindings.calls[0].module_or_path], [0, 97, 115, 109, 1, 0, 0, 0]);
  secondCompiler.free();
});

test("concurrent initialization uses the first observed URL identity", async (t) => {
  const root = isolatedPackage(t);
  const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
  writeFileSync(bindingPath, stubBindings);
  const otherPath = join(root, "dist", "bindings", "other.wasm");
  writeFileSync(otherPath, new Uint8Array([9, 9]));
  const defaultHref = pathToFileURL(join(root, "dist", "bindings", "windrust_wasm_bg.wasm")).href;
  const otherHref = pathToFileURL(otherPath).href;
  class SwitchingURL extends URL {
    reads = 0;
    get href() {
      this.reads++;
      return this.reads === 1 ? defaultHref : otherHref;
    }
  }
  const source = new SwitchingURL(defaultHref);
  const api = await import(pathToFileURL(join(root, "dist", "index.js")).href);
  const bindings = await import(pathToFileURL(bindingPath).href);
  const first = api.createBundledWasmCompiler({ moduleSource: source });
  const second = api.createBundledWasmCompiler();
  const [one, two] = await Promise.all([first, second]);
  assert.equal(source.reads, 1);
  assert.equal(bindings.calls.length, 1);
  assert.deepEqual([...bindings.calls[0].module_or_path], [0, 97, 115, 109, 1, 0, 0, 0]);
  one.free();
  two.free();
});

test("implicit and explicit default URLs share initialization and failures reset identity", async (t) => {
  const root = isolatedPackage(t);
  const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
  writeFileSync(bindingPath, stubBindings);
  const api = await import(pathToFileURL(join(root, "dist", "index.js")).href);
  const bindings = await import(pathToFileURL(bindingPath).href);
  bindings.failOnce();
  await assert.rejects(api.createBundledWasmCompiler({ moduleSource: new Uint8Array([1]) }), /initialization failed/);
  const implicit = await api.createBundledWasmCompiler();
  const url = pathToFileURL(join(root, "dist", "bindings", "windrust_wasm_bg.wasm"));
  const explicit = await api.createBundledWasmCompiler({ moduleSource: url });
  const equivalent = await api.createBundledWasmCompiler({
    moduleSource: url.href.replace("/bindings/", "/bindings/../bindings/")
  });
  await assert.rejects(api.createBundledWasmCompiler({ moduleSource: new URL("other.wasm", url) }),
    /different moduleSource/);
  assert.equal(bindings.calls.length, 2);
  assert.deepEqual([...bindings.calls[1].module_or_path], [0, 97, 115, 109, 1, 0, 0, 0]);
  implicit.free();
  explicit.free();
  equivalent.free();
});

test("opaque module sources can be reused without comparing or consuming their contents", async (t) => {
  const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
  const makeSources = [
    () => new Request("https://example.test/windrust.wasm"),
    () => new Response(bytes),
    () => new WebAssembly.Module(bytes)
  ];
  for (const make of makeSources) {
    const root = isolatedPackage(t);
    const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
    writeFileSync(bindingPath, stubBindings);
    const api = await import(pathToFileURL(join(root, "dist", "index.js")).href);
    const bindings = await import(pathToFileURL(bindingPath).href);
    const source = make();
    const results = await Promise.all([
      api.createBundledWasmCompiler({ moduleSource: source }),
      api.createBundledWasmCompiler({ moduleSource: source })
    ]);
    assert.equal(bindings.calls.length, 1);
    assert.equal(bindings.calls[0].module_or_path, source);
    if (source instanceof Response) assert.equal(source.bodyUsed, false);
    await assert.rejects(api.createBundledWasmCompiler({ moduleSource: make() }), /different moduleSource/);
    results.forEach((compiler) => compiler.free());
  }
});

test("prepack validates JS exports, binary integrity and binding compatibility", (t) => {
  const root = isolatedPackage(t);
  const checkPath = join(root, "check-artifacts.mjs");
  const wasmPath = join(root, "dist", "bindings", "windrust_wasm_bg.wasm");
  const bindingPath = join(root, "dist", "bindings", "windrust_wasm.js");
  const indexPath = join(root, "dist", "index.js");
  const validationPath = join(root, "dist", "validation.js");
  copyFileSync(new URL("../check-artifacts.mjs", import.meta.url), checkPath);
  const requirements = createRequire(import.meta.url);
  const typescriptDirectory = dirname(requirements.resolve("typescript/package.json"));
  mkdirSync(join(root, "node_modules"));
  symlinkSync(typescriptDirectory, join(root, "node_modules", "typescript"), "junction");
  writeFileSync(bindingPath, stubBindings);
  const run = () => spawnSync(process.execPath, [checkPath], { encoding: "utf8" });
  assert.equal(run().status, 0);

  writeFileSync(wasmPath, new Uint8Array([0, 97, 115, 109, 1, 0, 0]));
  assert.notEqual(run().status, 0, "truncated binary must fail");
  writeFileSync(wasmPath, new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
  writeFileSync(bindingPath, 'export function initSync() { throw new Error("mismatched bindings"); }');
  const mismatch = run();
  assert.notEqual(mismatch.status, 0);
  assert.match(mismatch.stderr, /mismatched bindings/);
  writeFileSync(bindingPath, stubBindings);

  const index = readFileSync(indexPath);
  writeFileSync(indexPath, "export function broken(");
  assert.notEqual(run().status, 0, "unparseable entrypoint must fail");
  writeFileSync(indexPath, "export const unrelated = 1;");
  assert.match(run().stderr, /missing createWasmCompiler/);
  writeFileSync(indexPath, index);

  const declarationPath = join(root, "dist", "index.d.ts");
  writeFileSync(declarationPath, "export declare function broken(");
  assert.match(run().stderr, /index.d.ts does not parse/);
  writeFileSync(declarationPath, "export {};\n");
  assert.match(run().stderr, /index.d.ts is missing createWasmCompiler/);
  writeFileSync(declarationPath, [
    "export declare function createWasmCompiler(): WasmCompiler;",
    "export declare function createWasmCompilerAdapter(): WasmCompilerAdapter;",
    "export declare function createBundledWasmCompiler(): Promise<WasmCompiler>;",
    "export declare function createBundledWasmCompilerAdapter(): Promise<WasmCompilerAdapter>;"
  ].join("\n"));
  const missingTypes = run();
  assert.notEqual(missingTypes.status, 0, "factory declarations with missing types must fail");
  assert.match(missingTypes.stderr, /index.d.ts.*Cannot find name 'WasmCompiler'/s);
  rmSync(validationPath);
  assert.match(run().stderr, /without dist\/validation.js/);
});

test("forwards the WASM compiler surface", () => {
  const stats = {
    sourcesScanned: 1,
    bytesScanned: 16,
    candidatesFound: 1,
    uniqueCandidates: 1,
    candidatesParsed: 1,
    cacheHits: 0,
    rulesGenerated: 1,
    rulesRemoved: 0
  };
  const constructed = [];
  class FakeCompiler {
    constructor(...args) {
      constructed.push(args);
    }
    updateSource(...args) {
      constructed.push(["updateSource", ...args]);
    }
    updateSourceWithCandidates(...args) {
      constructed.push(["updateSourceWithCandidates", ...args]);
    }
    extractCandidates(content, path) {
      return [{ raw: "flex", start: 0, end: 4, extractionMode: content && path ? "ast" : "static" }];
    }
    explain(candidate) {
      return JSON.stringify({ candidate, status: "Valid" });
    }
    validate(candidate) {
      return JSON.stringify({ candidate, valid: true, status: "Valid" });
    }
    capabilities() {
      return JSON.stringify({ version: 1 });
    }
    mergeClasses(classes) {
      return classes.replace("px-2 p-4", "p-4");
    }
    removeSource() {
      return true;
    }
    build() {
      return {
        css: ".flex{display:flex;}",
        diagnostics: [
          {
            severity: "warning",
            code: "browser.unsupported",
            message: "field-sizing is not supported by the active target",
            source: "src/app.html",
            start: 0,
            end: 4
          }
        ],
        stats
      };
    }
    transformStylesheet() {
      return {
        css: ".button{display:flex;}",
        diagnostics: [],
        plugins: ["./plugin.json"],
        sources: [{ kind: "path", value: "./src" }]
      };
    }
    free() {}
  }

  const compiler = createWasmCompiler({ WasmCompiler: FakeCompiler }, true, "{}", "safari-15");
  assert.deepEqual(constructed[0], [true, "{}", "safari-15"]);
  compiler.updateSource("src/app.html", "flex", "src/app.html");
  compiler.updateSourceWithCandidates("src/app.tsx", "p-4", "src/app.tsx", [
    { raw: "p-4", start: 0, end: 3, extractionMode: "ast" }
  ]);
  assert.deepEqual(constructed[1], ["updateSource", "src/app.html", "flex", "src/app.html"]);
  assert.deepEqual(constructed[2][0], "updateSourceWithCandidates");
  assert.deepEqual(compiler.extractCandidates("<div />", "src/app.tsx"), [
    { raw: "flex", start: 0, end: 4, extractionMode: "ast" }
  ]);
  assert.equal(JSON.parse(compiler.explain("flex")).status, "Valid");
  assert.equal(JSON.parse(compiler.validate("flex")).valid, true);
  assert.equal(JSON.parse(compiler.capabilities()).version, 1);
  assert.equal(compiler.mergeClasses("px-2 p-4"), "p-4");
  assert.equal(compiler.removeSource("src/app.html"), true);
  const result = compiler.build();
  assert.equal(result.css, ".flex{display:flex;}");
  assert.deepEqual(result.diagnostics, [
    {
      severity: "warning",
      code: "browser.unsupported",
      message: "field-sizing is not supported by the active target",
      source: "src/app.html",
      start: 0,
      end: 4
    }
  ]);
  assert.equal(result.stats.sourcesScanned, 1);
  assert.deepEqual(
    compiler.transformStylesheet("styles.css", ".button { @apply flex; }"),
    {
      css: ".button{display:flex;}",
      diagnostics: [],
      plugins: ["./plugin.json"],
      sources: [{ kind: "path", value: "./src" }]
    }
  );
  compiler.free();
});

test("the Node-compatible facade uses explicit or extracted candidates and decodes introspection", () => {
  const calls = [];
  const explanation = {
    candidate: "flex",
    status: "Valid",
    grammar_version: 2,
    parsed: {
      raw: "flex",
      important: "None",
      variants: [],
      utility: { raw: "flex", negative: false, family: "flex", value: null, modifier: null, arbitrary_property: null }
    },
    normalized: "flex",
    css: ".flex{display:flex}",
    compatibility: "windrust",
    browser_target: "modern",
    diagnostics: [],
    alternatives: [],
    provenance: []
  };
  const validation = {
    candidate: "flx", status: "Unresolved", valid: false, diagnostics: [], alternatives: []
  };
  const capabilities = {
    schema_version: 1,
    grammar_version: 2,
    grammar: "windrust",
    compiler_version: "0.2.0",
    active_preset: "windrust",
    utilities: [{
      id: "flex", names: ["flex"], category: "Layout", description: "display",
      value_schema: { namespace: "Keyword", required: false, arbitrary: "Unsupported", allowed_values: [], description: "" },
      modifier_schema: { supported: false, required: false, namespace: "Raw", kind: "Unsupported", arbitrary: "Unsupported", description: "" },
      negative_policy: "Unsupported", arbitrary_policy: "Unsupported", theme_namespaces: [],
      emitted_properties: ["display"], dependencies: [], ordering_group: 1,
      examples: [{ candidate: "flex", description: "display" }], docs_key: "utility.flex", stability: "Stable"
    }],
    variants: [{
      id: "hover", names: ["hover"], description: "hover", composable: true, ordering: 120,
      allowed_nesting: ["named"], compatibility_profile: "native", examples: ["hover:flex"], category: "Pseudo"
    }],
    theme: [],
    diagnostics: [],
    compatibility_profiles: [],
    extraction_modes: [],
    browser_target: "modern"
  };
  const selected = [{ raw: "flex", start: 0, end: 4, extractionMode: "ast" }];
  class FakeCompiler {
    extractCandidates(...args) {
      calls.push(["extractCandidates", ...args]);
      return selected;
    }
    updateSourceWithCandidates(...args) {
      calls.push(["updateSourceWithCandidates", ...args]);
    }
    explain() {
      return JSON.stringify(explanation);
    }
    validate() {
      return JSON.stringify(validation);
    }
    capabilities() {
      return JSON.stringify(capabilities);
    }
    free() {
      calls.push(["free"]);
    }
  }

  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });
  compiler.updateSource("app", "flex", "app.tsx", selected);
  compiler.updateSource("empty", "flex", "empty.tsx", []);
  compiler.updateSource("auto", "flex", "auto.html");

  assert.deepEqual(calls, [
    ["updateSourceWithCandidates", "app", "flex", "app.tsx", selected],
    ["updateSourceWithCandidates", "empty", "flex", "empty.tsx", []],
    ["extractCandidates", "flex", "auto.html"],
    ["updateSourceWithCandidates", "auto", "flex", "auto.html", selected]
  ]);
  assert.deepEqual(compiler.explain("flex"), explanation);
  assert.deepEqual(compiler.validate("flx"), validation);
  assert.deepEqual(compiler.capabilities(), capabilities);

  compiler.dispose();
  compiler.dispose();
  assert.deepEqual(calls.at(-1), ["free"]);
  assert.equal(calls.filter(([method]) => method === "free").length, 1);
  assert.throws(() => compiler.build(), /has been disposed/);
});

test("the Node-compatible facade rejects non-object introspection results", () => {
  class FakeCompiler {
    explain() {
      return "[]";
    }
  }
  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });

  assert.throws(() => compiler.explain("flex"), /invalid introspection result/);
});

test("rejects misspelled browser targets before constructing the WASM compiler", () => {
  class FakeCompiler {
    constructor() {
      assert.fail("unexpected WASM compiler construction");
    }
  }
  assert.throws(
    () => createWasmCompiler({ WasmCompiler: FakeCompiler }, false, undefined, "legcay"),
    /unknown browser target/
  );
});

test("rejects misspelled options before initializing bundled bindings", async () => {
  await assert.rejects(createBundledWasmCompiler({ browsertarget: "modern" }), /unknown WASM compiler option/);
});

test("validates WASM options, including positional inputs, before construction", async () => {
  let constructed = 0;
  class FakeCompiler { constructor() { constructed++; } }
  const module = { WasmCompiler: FakeCompiler };
  assert.throws(() => createWasmCompiler(module, "bad"), /pretty/);
  assert.throws(() => createWasmCompiler(module, false, 3), /config/);
  for (const [options, message] of [
    [null, /options must be an object/], [[], /options must be an object/],
    [{ pretty: 1 }, /pretty/], [{ config: false }, /config/], [{ moduleSource: {} }, /moduleSource/],
    ...["", "  ", new Uint8Array(), new ArrayBuffer(0), new DataView(new ArrayBuffer(5), 5)]
      .map((moduleSource) => [{ moduleSource }, /moduleSource/]),
    [{ native: FakeCompiler }, /unknown WASM compiler option/], [{ scope: "x" }, /unknown WASM compiler option/],
    [{ browserTarget: "oops" }, /unknown browser target/]
  ]) {
    await assert.rejects(createBundledWasmCompiler(options), message);
  }
  assert.equal(constructed, 0);
  createWasmCompiler(module, null, null, null);
  assert.equal(constructed, 1);
});

test("WASM facade validates explicit and extracted candidates before updates", () => {
  let candidates = [{ raw: "flex", start: 3, end: 7 }];
  let updates = 0;
  class FakeCompiler {
    extractCandidates() { return candidates; }
    updateSourceWithCandidates() { updates++; }
  }
  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });
  compiler.updateSource("x", "é flex", "x", candidates);
  compiler.updateSource("x", "é flex", "x");
  assert.deepEqual(compiler.extractCandidates("é flex"), candidates);
  const oversized = new Array(100_001);
  Object.defineProperty(oversized, 0, { get() { assert.fail("must not read oversized input"); } });
  assert.throws(() => compiler.updateSource("x", "é flex", "x", oversized), /exceeds 100000/);
  for (const invalid of [
    null, [null], new Array(1), [Object.create({ raw: "flex", start: 3, end: 7 })],
    [{ raw: "x", start: -1, end: 1 }],
    [{ raw: "x", start: 0, end: 1.5 }], [{ raw: "x", start: 6, end: 5 }],
    [{ raw: "x", start: 0, end: 8 }], [{ raw: "x", start: 0, end: 1, typo: true }]
  ]) assert.throws(() => compiler.updateSource("x", "é flex", "x", invalid));
  candidates = [{ raw: "x", start: 0, end: 9 }];
  assert.throws(() => compiler.updateSource("x", "é flex", "x"), /invalid candidate/);
  assert.throws(() => compiler.extractCandidates("é flex"), /invalid candidate/);
  assert.equal(updates, 2);
});

test("WASM standalone extraction accepts large results but updates reject them", () => {
  const candidates = Array(100_001).fill({ raw: "x", start: 0, end: 1 });
  class FakeCompiler {
    extractCandidates() { return candidates; }
    updateSourceWithCandidates() { assert.fail("oversized update reached WASM"); }
  }
  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });
  assert.equal(compiler.extractCandidates("x").length, 100_001);
  assert.throws(() => compiler.updateSource("x", "x"), /exceeds 100000/);
  assert.throws(() => compiler.updateSource("x", "x", undefined, candidates), /exceeds 100000/);
});

test("WASM introspection accepts normalized lone surrogate echoes", () => {
  class FakeCompiler {
    updateSourceWithCandidates() {}
    explain(value) {
      const candidate = value.replace(/[\uD800-\uDFFF]/gu, "\uFFFD");
      return { candidate, grammar_version: 2, parsed: null, normalized: candidate, status: "InvalidSyntax",
        css: null, diagnostics: [], alternatives: [], provenance: [], compatibility: "native", browser_target: "modern" };
    }
    validate(value) {
      return { candidate: value.replace(/[\uD800-\uDFFF]/gu, "\uFFFD"), valid: false,
        status: "InvalidSyntax", diagnostics: [], alternatives: [] };
    }
  }
  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });
  for (const value of ["p-😀", "p-\uD800", "p-\uDC00"]) {
    const expected = value.replace(/[\uD800-\uDFFF]/gu, "\uFFFD");
    assert.equal(compiler.explain(value).candidate, expected);
    assert.equal(compiler.validate(value).candidate, expected);
  }
  compiler.updateSource("unicode", "😀\uD800", undefined, [{ raw: "\uD800", start: 4, end: 7 }]);
  assert.throws(() => compiler.updateSource("unicode", "😀\uD800", undefined,
    [{ raw: "\uD800", start: 4, end: 8 }]), /invalid candidate input/);
});

test("WASM facade rejects invalid build, stylesheet and introspection output", () => {
  const stats = {
    sourcesScanned: 0, bytesScanned: 0, candidatesFound: 0, uniqueCandidates: 0,
    candidatesParsed: 0, cacheHits: 0, rulesGenerated: 0, rulesRemoved: 0
  };
  let build = { css: "", diagnostics: [], stats };
  let stylesheet = { css: "", diagnostics: [], plugins: [], sources: [] };
  let validation = { candidate: "flex", valid: true, status: "Valid", diagnostics: [], alternatives: [] };
  let explanation = {
    candidate: "flex", grammar_version: 2,
    parsed: { raw: "flex", important: "None", variants: [],
      utility: { raw: "flex", negative: false, family: "flex", value: null, modifier: null, arbitrary_property: null } },
    normalized: "flex", status: "Valid", css: ".flex{display:flex}",
    diagnostics: [], alternatives: [], provenance: [], compatibility: "native", browser_target: "modern"
  };
  let capabilities = {
    schema_version: 1, grammar_version: 2, grammar: "windrust", compiler_version: "0.2.0",
    active_preset: "windrust", utilities: [], variants: [], theme: [], diagnostics: [],
    compatibility_profiles: [], extraction_modes: [], browser_target: "modern"
  };
  class FakeCompiler {
    build() { return build; }
    transformStylesheet() { return stylesheet; }
    validate() { return validation; }
    explain() { return explanation; }
    capabilities() { return capabilities; }
  }
  const compiler = createWasmCompilerAdapter({ WasmCompiler: FakeCompiler });
  assert.equal(compiler.validate("flex").valid, true);
  assert.equal(compiler.explain("flex").grammar_version, 2);
  assert.equal(compiler.capabilities().schema_version, 1);
  validation = { ...validation, candidate: "grid" };
  assert.throws(() => compiler.validate("flex"), /invalid introspection/);
  validation = { ...validation, candidate: "flex", extra: true };
  assert.throws(() => compiler.validate("flex"), /invalid introspection/);
  explanation = { ...explanation, grammar_version: 1.5 };
  assert.throws(() => compiler.explain("flex"), /invalid introspection/);
  explanation = { ...explanation, grammar_version: 2, parsed: {} };
  assert.throws(() => compiler.explain("flex"), /invalid introspection/);
  capabilities = { ...capabilities, schema_version: 65536 };
  assert.throws(() => compiler.capabilities(), /invalid introspection/);
  build = { css: "", diagnostics: [], stats: { ...stats, cacheHits: -1 } };
  assert.throws(() => compiler.build(), /stat/);
  for (const span of [{ start: 1 }, { start: 2, end: 1 }, { start: 0, end: 0.5 }]) {
    build = { css: "", diagnostics: [{ code: "x", message: "x", ...span }], stats };
    assert.throws(() => compiler.build(), /diagnostic span/);
  }
  stylesheet = { css: "", diagnostics: [{ code: "x", message: "x", severity: "fatal" }], plugins: [], sources: [] };
  assert.throws(() => compiler.transformStylesheet("x", ""), /severity/);
});
