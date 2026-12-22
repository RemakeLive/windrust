# @windrust/bun

`@windrust/bun` is the Bun bundler and fullstack integration for `windrust`.
It collects supported source modules through Bun's plugin lifecycle and serves generated CSS from
the virtual `windrust` stylesheet specifier. `config` accepts the same declarative JSON or
CSS-first source supported by the native compiler, while `browserTarget` enables target-aware
diagnostics.

```ts
import { windrust } from "@windrust/bun";

const result = await Bun.build({
  entrypoints: ["src/server.ts"],
  outdir: "dist",
  target: "bun",
  plugins: [windrust({
    config: '@theme { --color-brand-600: oklch(55% 0.2 260); }',
    browserTarget: "modern"
  })]
});

if (!result.success) {
  throw new Error("Bun build failed");
}
```

In Bun fullstack development, configure the plugin in `bunfig.toml`:

```toml
[serve.static]
plugins = ["@windrust/bun"]
```

Then reference the virtual stylesheet from HTML:

```html
<link rel="stylesheet" href="windrust" />
```

The adapter keeps one compiler across Bun build cycles and updates only changed sources. It
retains unchanged modules when Bun omits them from an incremental callback, and removes
deleted files when Bun reloads virtual CSS. To prune existing but unreachable files in serve
mode, supply the complete list of HTML route entrypoints. If an HMR update rebuilds only a
script, Bun may keep serving the cached stylesheet even after a browser refresh. Save an edit
to the HTML route that links `windrust` or restart the dev server to regenerate the CSS.
Imported `.css` files use the native `transformStylesheet` API shared by Node and Vite.

Pass `debug: true` to log build numbers, retained source counts, successful rebuilds, and HMR
failures. Diagnostics include source locations when the source is available.
An invalid incremental build is rejected while Bun keeps the last successful bundle active, so the
development process can recover on the next save.

For fullstack development, the application server should explicitly enable Bun frontend HMR:

```ts
Bun.serve({
  development: { hmr: true, console: true },
  routes: { "/": homepage }
});
```

The default export is a zero-options plugin object for Bun's `bunfig.toml` loader. For custom
options, use the named `windrust(options?)` export. In serve mode, point
`[serve.static].plugins` at a local module:

```toml
[serve.static]
plugins = ["./windrust.plugin.ts"]
```

```ts
// windrust.plugin.ts
import { windrust } from "@windrust/bun";

export default windrust({ serveEntrypoints: ["./index.html", "./about.html"] });
```
