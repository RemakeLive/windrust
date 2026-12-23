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
as text. It never applies your CSS to the page or sends your input to a server.

In HTML mode, the browser's native HTML parser (`DOMParser`) parses your markup in place:
the editor extracts every `class` attribute in document order and compiles those tokens.
**Open editor** expands the source into a modal editor; inside it, the **HTML** tab shows
the normalized markup and the **Preview** tab renders the parsed markup with the generated
stylesheet inside a sandboxed frame, where scripts stay inert — still without
sending anything to a server. HTML mode accepts markup up to 100,000 characters.

The compiler sorts rules by their cascade order. Reordering the input can leave the output
unchanged. Try `p-4 flex` and `flex p-4`, then remove `flex` to see its rule disappear.
Use underscores for spaces inside arbitrary values.

To work with full source files, use the [CLI](./CLI.md) or a [Vite project](./VITE.md).
For supported names, values and diagnostic codes, open the [compiler reference](./REFERENCE.md).
