import assert from "node:assert/strict";
import test from "node:test";

import { createCompiler } from "../dist/index.js";

let NativeCompiler;
try {
  ({ Compiler: NativeCompiler } = await import("@windrust/napi"));
} catch (error) {
  throw new Error("Native tests require a loadable @windrust/napi binding. Run npm run build:native first.", { cause: error });
}
assert.equal(typeof NativeCompiler, "function", "@windrust/napi must export a Compiler constructor");

test("native adapter uses SWC extraction for TSX", () => {
  const compiler = createCompiler({ native: NativeCompiler });

  compiler.updateSource(
    "src/Button.tsx",
    'export const Button = () => <button className={clsx("flex", active && "p-4")}/>;',
    "src/Button.tsx"
  );

  const result = compiler.build();
  assert.match(result.css, /\.flex\{display:flex;\}/);
  assert.match(result.css, /\.p-4\{padding:1rem;\}/);
  assert.equal(result.diagnostics.length, 0);
});

test("native adapter compiles declarative shadow template utilities", () => {
  const compiler = createCompiler({ native: NativeCompiler });
  const html = `<!doctype html>
<html><head><style>.legacy-global{margin:0}.legacy-fake::after{content:"<div class=\\"m-99\\">"}</style></head>
<body class="bg-slate-50"><main class="p-4"><template shadowrootmode="open"><section class="flex gap-4 rounded-xl bg-indigo-600 p-4 text-white"><span class="text-slate-200">Scoped</span></section></template></main></body></html>`;

  compiler.updateSource("src/shadow.html", html, "src/shadow.html");
  const result = compiler.build();

  assert.match(result.css, /\.bg-indigo-600\{background-color:#4f46e5;\}/);
  assert.match(result.css, /\.text-slate-200\{color:#e2e8f0;\}/);
  assert.match(result.css, /\.rounded-xl\{border-radius:0\.75rem;\}/);
  assert.match(result.css, /\.bg-slate-50\{background-color:#f8fafc;\}/);
  assert.doesNotMatch(result.css, /legacy/);
  assert.doesNotMatch(result.css, /m-99/);
  assert.equal(result.diagnostics.length, 0);
});

test("native adapter transforms authored @apply CSS", () => {
  const compiler = createCompiler({ native: NativeCompiler });
  const result = compiler.transformStylesheet(
    "src/app.css",
    ".button { @apply flex p-4 hover:bg-red-500 md:p-8; }",
    "src/app.css"
  );

  assert.match(result.css, /\.button\{display:flex;padding:1rem;\}/);
  assert.match(result.css, /\.button:hover\{background-color:#ef4444;\}/);
  assert.match(result.css, /@media \(min-width: 768px\)\{\.button\{padding:2rem;\}\}/);
  assert.equal(result.diagnostics.length, 0);
});

test("native adapter carries CSS-first config, extraction metadata, and browser diagnostics", () => {
  const compiler = createCompiler({
    native: NativeCompiler,
    browserTarget: "safari-15",
    config: `
      @theme {
        --color-brand-600: oklch(55% 0.2 260);
        --spacing-card: 1.125rem;
      }
      @utility glass-panel { background: color-mix(in srgb, white 12%, transparent); }
      @variant theme-midnight (&:where([data-theme="midnight"] *));
    `
  });
  const source = '<section className="glass-panel p-card theme-midnight:bg-brand-600 hover:bg-brand-600/80!" />';
  const candidates = compiler.extractCandidates(source, "src/Probe.tsx");
  assert.ok(candidates.some(candidate => candidate.extractionMode === "ast"));
  compiler.updateSource("src/Probe.tsx", source, "src/Probe.tsx", candidates);

  const result = compiler.build();
  assert.match(result.css, /\.glass-panel\{background:color-mix/);
  assert.match(result.css, /padding:1\.125rem/);
  assert.ok(result.diagnostics.some(diagnostic => diagnostic.code === "browser.unsupported-feature"));

  const explanation = compiler.explain("hover:bg-brand-600/80!");
  assert.equal(explanation.status, "UnsupportedBrowser");
  assert.match(explanation.css, /color-mix/);
  assert.ok(explanation.provenance.length >= 3);

  const validation = compiler.validate("bg-reed-500");
  assert.notEqual(validation.status, "Valid");
  assert.ok(validation.alternatives.some(alternative => alternative.candidate === "bg-red-500"));

  const capabilities = compiler.capabilities();
  assert.equal(capabilities.grammar_version, 2);
  assert.ok(capabilities.utilities.length >= 400);
  assert.equal(capabilities.browser_target, "safari-15");
});

test("rejects oversized raw N-API candidate arrays before reading their elements", () => {
  const compiler = new NativeCompiler();
  const candidates = new Array(100_001);
  Object.defineProperty(candidates, 0, {
    get() {
      assert.fail("an oversized array must not be read");
    }
  });

  assert.throws(
    () => compiler.updateSource("large", "flex", undefined, candidates),
    /exceeds 100000 candidates/
  );
});

test("raw native candidate validation rejects unknown keys and invalid offsets", () => {
  const compiler = new NativeCompiler();
  compiler.updateSource("source", "flex", undefined, [{ raw: "flex", start: 0, end: 4 }]);
  const typo = { start: 0, end: 4, extractionmode: "ast" };
  Object.defineProperty(typo, "raw", {
    enumerable: true,
    get() { assert.fail("unknown keys must be rejected before values are read"); }
  });
  assert.throws(() => compiler.updateSource("source", "flex", undefined, [typo]), /unknown field/);
  for (const value of [-1, 0.5, 4_294_967_296, NaN, Infinity]) {
    assert.throws(() => compiler.updateSource("source", "flex", undefined, [
      { raw: "flex", start: value, end: 4 }
    ]), /u32 integer/);
  }
  for (const candidate of [null, 4, [], undefined]) {
    assert.throws(() => compiler.updateSource("source", "flex", undefined, [candidate]));
  }
  assert.match(compiler.build().css, /\.flex\{/);
});

test("default native loader validates candidates before reading oversized arrays", () => {
  const compiler = createCompiler();
  try {
    compiler.updateSource("source", "flex", "source.html", [{ raw: "flex", start: 0, end: 4 }]);
    assert.match(compiler.build().css, /\.flex\{/);
    assert.throws(() => compiler.updateSource("source", "p-4", "source.html", [
      { raw: "p-4", start: 0, end: 3, extractionmode: "static" }
    ]), /unknown/);
    const oversized = new Array(100_001);
    Object.defineProperty(oversized, 0, {
      get() { assert.fail("an oversized array must not be read"); }
    });
    assert.throws(() => compiler.updateSource("source", "p-4", "source.html", oversized), /exceeds 100000 candidates/);
    assert.match(compiler.build().css, /\.flex\{/);
  } finally {
    compiler.dispose();
  }
});

test("native source budgets permit replacement and reclaim removed slots", () => {
  const compiler = createCompiler();
  try {
    for (let index = 0; index < 4096; index++) {
      compiler.updateSource(`source-${index}`, "", undefined, []);
    }
    assert.throws(() => compiler.updateSource("extra", "", undefined, []), /4096 sources/);
    compiler.updateSource("source-0", "", undefined, []);
    assert.equal(compiler.removeSource("source-0"), true);
    compiler.updateSource("extra", "", undefined, []);
    assert.equal(compiler.removeSource("extra"), true);
  } finally {
    compiler.dispose();
  }
});
