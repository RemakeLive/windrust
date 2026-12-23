---
sidebar: false
aside: false
---

<script setup lang="ts">
import Compiler from './.vizepress/theme/Compiler.vue'
</script>

# CSS playground

Type a space-separated list of utility classes, or switch to **HTML** mode and paste a
markup fragment or a full document. WindRust compiles it locally in your browser.
Try a preset, then change a value or add a [variant](./VARIANTS.md).

<Compiler />

## What runs here

The editor passes your individual class tokens directly to the released
[WebAssembly compiler](./WASM.md) using an extended preset that adds the full slate,
indigo and emerald scales on top of the native one. It shows the resulting stylesheet
as text. It never applies your CSS to the page, and your input is never sent to a server:
compilation runs entirely in your browser. The sandboxed preview is not network-isolated,
though — markup referencing external images or stylesheets can load those resources.
Scripts stay inert under the sandbox.

In HTML mode, candidates are extracted with the core extractor (`extractCandidates`),
the same code the CLI and adapters use, so the playground compiles exactly what the
shipped tooling sees. The preview parses your markup with domq, a Rust HTML parser
compiled to WebAssembly, and renders it in a sandboxed frame with the generated
stylesheet injected into `<head>` and declarative shadow templates. **Open editor**
expands the source into a modal showing source, preview and generated CSS side by side.
HTML mode accepts markup up to 100,000 characters.

The compiler sorts rules by their cascade order. Reordering the input can leave the output
unchanged. Try `p-4 flex` and `flex p-4`, then remove `flex` to see its rule disappear.
Use underscores for spaces inside arbitrary values.

To work with full source files, use the [CLI](./CLI.md) or a [Vite project](./VITE.md).
For supported names, values and diagnostic codes, open the [compiler reference](./REFERENCE.md).
