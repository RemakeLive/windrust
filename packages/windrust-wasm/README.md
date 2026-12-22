# @windrust/wasm

The package includes WindRust's WebAssembly compiler and its JavaScript bindings.
Use it as an ES module in a browser build. Deno compatibility remains unverified.

```js
import { createBundledWasmCompiler } from "@windrust/wasm";

const compiler = await createBundledWasmCompiler();
try {
  compiler.updateSource("app.html", '<main class="flex p-4"></main>');
  const { css, diagnostics } = compiler.build();
  console.log(css, diagnostics);
} finally {
  compiler.free();
}
```

The loader fetches the binary relative to the generated bindings. Serve the
package assets alongside your application and configure the server to serve
`.wasm` files as `application/wasm`. A bundler can resolve the asset URL from the
bindings. You can also pass a URL, preloaded bytes, or a compiled
`WebAssembly.Module` as `moduleSource` on first initialization.

In Node.js, read the installed asset before calling the factory. Node's
`fetch` does not support local file URLs.

```js
import { readFile } from "node:fs/promises";
import { createBundledWasmCompiler } from "@windrust/wasm";

const modulePath = new URL(import.meta.resolve("@windrust/wasm/module.wasm"));
const compiler = await createBundledWasmCompiler({ moduleSource: await readFile(modulePath) });
try {
  compiler.updateSource("app.html", '<main class="flex"></main>');
  console.log(compiler.build().css);
} finally {
  compiler.free();
}
```

Each factory call creates a separate compiler instance. It shares the initialized
bindings with other instances. Equivalent byte views are matched by content.
Reuse the same Request, Response or WebAssembly.Module object for later calls:
the adapter does not consume request/response bodies or inspect an opaque
compiled module to guess that two source objects are equivalent. Empty
strings and byte buffers are rejected before initialization. The lower-level `createWasmCompiler(module, ...)`
remains available for hosts that initialize their own bindings.

For code shared with `@windrust/node`, use the Node-compatible facade.

```js
import { createBundledWasmCompilerAdapter } from "@windrust/wasm";

const compiler = await createBundledWasmCompilerAdapter();
try {
  compiler.updateSource("app.html", "flex p-4", "app.html", [
    { raw: "p-4", start: 5, end: 8, extractionMode: "static" }
  ]);
  console.log(compiler.explain("p-4").status);
} finally {
  compiler.dispose();
}
```

`updateSource` runs the same host-language extraction as the Node adapter when no
candidate list is supplied. Offsets in explicit lists are UTF-8 byte offsets.
`explain`, `validate`, and `capabilities` return decoded objects with the same
fields as the Node adapter. Use `createWasmCompilerAdapter(module, ...)` with an
already initialized module. Both original factories still return the raw
wasm-bindgen interface with JSON strings, `updateSourceWithCandidates`, and
`free()`.
