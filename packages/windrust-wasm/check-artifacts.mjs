import { readFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import ts from "typescript";

for (const path of [
  "dist/index.js",
  "dist/index.d.ts",
  "dist/validation.js",
  "dist/bindings/windrust_wasm.js",
  "dist/bindings/windrust_wasm_bg.wasm"
]) {
  const artifact = statSync(new URL(path, import.meta.url), { throwIfNoEntry: false });
  if (!artifact?.isFile() || artifact.size === 0) {
    throw new Error(
      `Cannot pack @windrust/wasm without ${path}. Build the package and run build:bindings after compiling windrust-wasm.`
    );
  }
}

const factories = [
  "createWasmCompiler", "createWasmCompilerAdapter",
  "createBundledWasmCompiler", "createBundledWasmCompilerAdapter"
];
const api = await import("./dist/index.js");
for (const name of factories) {
  if (typeof api[name] !== "function") {
    throw new Error(`Cannot pack @windrust/wasm: dist/index.js is missing ${name}`);
  }
}
const declarationPath = "dist/index.d.ts";
const declarations = ts.createSourceFile(declarationPath, readFileSync(new URL(declarationPath, import.meta.url), "utf8"), ts.ScriptTarget.Latest);
if (declarations.parseDiagnostics.length) {
  throw new Error(`Cannot pack @windrust/wasm: ${declarationPath} does not parse`);
}
const declaredFactories = new Set(declarations.statements.flatMap((statement) =>
  ts.isFunctionDeclaration(statement) && statement.name &&
    statement.modifiers?.some((modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword)
    ? [statement.name.text] : []
));
for (const name of factories) {
  if (!declaredFactories.has(name)) {
    throw new Error(`Cannot pack @windrust/wasm: ${declarationPath} is missing ${name}`);
  }
}
// Checking only the declaration syntax and export names misses truncations that
// leave the factories intact but drop one of the types their signatures use.
const declarationFile = fileURLToPath(new URL(declarationPath, import.meta.url));
const program = ts.createProgram([declarationFile], {
  noEmit: true,
  strict: true,
  module: ts.ModuleKind.NodeNext,
  target: ts.ScriptTarget.ES2022,
  types: []
});
const diagnostics = ts.getPreEmitDiagnostics(program);
if (diagnostics.length) {
  throw new Error(
    `Cannot pack @windrust/wasm: ${declarationPath} has invalid types: ` +
      ts.flattenDiagnosticMessageText(diagnostics[0].messageText, "\n")
  );
}
const module = new WebAssembly.Module(readFileSync(new URL("dist/bindings/windrust_wasm_bg.wasm", import.meta.url)));
const bindings = await import("./dist/bindings/windrust_wasm.js");
bindings.initSync({ module });
const compiler = new bindings.WasmCompiler(false);
try {
  compiler.updateSource("check", "flex");
  if (!compiler.build().css.includes("display:flex")) {
    throw new Error("Cannot pack @windrust/wasm: compiler smoke test did not produce flex CSS");
  }
} finally {
  compiler.free();
}
