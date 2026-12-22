# Bun integration

Use `@windrust/bun` with Bun 1.4+ to bundle CSS from your HTML and imported modules.
Follow [JavaScript setup](./JAVASCRIPT_SETUP.md) to install the Bun plugin and native
packages, or create the following files in a subdirectory of a built checkout.
Bun loads the native compiler through `@windrust/node` in the same process.

## Link the generated CSS

Create `index.html`. The first link loads an authored stylesheet. The second link,
`href="windrust"`, asks the plugin for the utilities it found in the module graph.

```html
<!doctype html>
<html lang="en">
  <head>
    <title>WindRust with Bun</title>
    <link rel="stylesheet" href="./app.css">
    <link rel="stylesheet" href="windrust">
  </head>
  <body>
    <main class="flex p-4">
      <button class="button">Save</button>
    </main>
  </body>
</html>
```

Save this [recipe](./APPLY.md) in `app.css`. Bun passes imported CSS through WindRust's
stylesheet transform.

```css
.button { @apply p-4 hover:bg-red-500; }
```

## Build static assets

Save the following as `build.ts`. Use the named factory to pass compiler options to
`Bun.build()`.

```ts
import { windrust } from "@windrust/bun";

const result = await Bun.build({
  entrypoints: ["./index.html"],
  outdir: "./dist",
  target: "browser",
  plugins: [windrust({ browserTarget: "modern" })],
  throw: false
});

for (const log of result.logs) console.error(log);
if (!result.success) throw new Error("Bun build failed");
for (const output of result.outputs) console.log(output.path);
```

Run `bun run build.ts` in this directory. Look for `.flex`, `.p-4`, and `.button`
in the CSS emitted under `dist/`. The first two rules come from the HTML and the
button rule comes from `app.css`. If you change the virtual name with
`windrust({ specifier: "utilities" })`, change the HTML link to `href="utilities"` too.
Blank specifiers are rejected.

## Develop with hot reload

Use the same HTML and CSS. To let Bun load the default plugin, add this to
`bunfig.toml` in the example directory.

```toml
[serve.static]
plugins = ["@windrust/bun"]
```

Create `server.ts` beside `index.html`.

```ts
import homepage from "./index.html";

const server = Bun.serve({
  routes: { "/": homepage },
  development: { hmr: true, console: true }
});

console.log(server.url.href);
```

Run `bun --hot server.ts` and open the printed URL. Change the container's `p-4` to
`p-8` and save. Its padding should change from `1rem` to `2rem`. Bun owns hot reload.
The plugin keeps unchanged sources between builds and serves generated CSS in memory.

## Share options and diagnose rebuilds

For a custom theme, create `bun-plugin.ts` and point the plugin list in `bunfig.toml`
to `["./bun-plugin.ts"]`. In `build.ts`, import the default export from that same file
and use it as the only entry in `plugins` to share settings.

```ts
import { windrust } from "@windrust/bun";

export default windrust({
  config: "@theme { --spacing-card: 1.125rem; }",
  browserTarget: "modern",
  debug: true
});
```

- If classes are missing, check that the entrypoint imports the relevant modules.
  The plugin observes files loaded by Bun. It does not scan every file on disk.
- If a rebuild fails, check the debug output for the failed build number and the
  last successful bundle. Fix the reported error and save again. Warnings are logged
  without failing the build.
- If CSS remains after removing an import, check for another reference. The plugin
  drops deleted files when Bun reloads the virtual CSS, even if Bun does not report
  entrypoints. To prune existing but unreachable files in serve mode, pass the full
  route entrypoint list, for
  example `windrust({ serveEntrypoints: ["./index.html", "./about.html"] })`. Paths
  are resolved from the process working directory. Bun's own build entrypoints take
  precedence. The plugin retains existing sources if it cannot trace a complete
  graph, for example when a dependency's loader is owned by another plugin.
  Bun may rebuild a script without running the virtual stylesheet loader. In that
  case a browser refresh can still receive Bun's cached CSS, and the bundler plugin
  has no public hook to invalidate it. Save an edit to the HTML route that links
  `windrust` or restart the dev server to rebuild the stylesheet. This also applies
  when changes add new utility classes, not only when they remove old ones.
- Authored CSS can use `@apply`. Stylesheet `@plugin` and `@source` directives fail
  with diagnostics rather than doing nothing. Merge declarative plugin definitions
  into the compiler config and import source files for discovery, or use the CLI
  for those stylesheet directives.

For a full application, see the [Bun and Preact gallery](https://github.com/RemakeLive/windrust/tree/main/examples/bun).
The [adapter reference](./ADAPTERS.md) describes the build hooks. For direct compiler
calls in a server route, use the [Node.js API](./NODE.md).
