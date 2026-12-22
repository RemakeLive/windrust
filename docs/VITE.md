# Vite integration

Use `@windrust/vite` to generate CSS during development and production builds. The plugin
runs the native compiler in Vite's process. The browser receives CSS.

This example uses Vue 3. You need Vite 5 through 8, a compatible `@vitejs/plugin-vue`,
and the native packages from [JavaScript setup](./JAVASCRIPT_SETUP.md). Use Node.js 24
for the checkout. In an existing project, check your Vite version's Node requirements too.

## Add the plugin

For a fresh project with the WindRust packages installed, add Vue and Vite. Skip this step
when working in a subdirectory of a built checkout or an existing Vite and Vue app.

```sh
npm install vue@3
npm install --save-dev vite@8 @vitejs/plugin-vue@6
```

Save this as `vite.config.mjs`. In an existing app, add `windrust()` to the existing plugins.

```js
import vue from "@vitejs/plugin-vue";
import { windrust } from "@windrust/vite";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [vue(), windrust()]
});
```

Create `index.html` in the same directory.

```html
<!doctype html>
<html lang="en">
  <head><title>WindRust with Vue</title></head>
  <body>
    <div id="app"></div>
    <script type="module" src="/main.js"></script>
  </body>
</html>
```

## Import the stylesheets

In `main.js`, import the generated stylesheet once. The `app.css` import
loads an authored file with an [`@apply` recipe](./APPLY.md).

```js
import { createApp } from "vue";
import App from "./App.vue";
import "./app.css";
import "virtual:windrust.css";

createApp(App).mount("#app");
```

Create `app.css` for the button.

```css
.button { @apply flex p-4 hover:bg-red-500; }
```

Create `App.vue` with two static utilities on the container.

```vue
<template>
  <main class="grid gap-4">
    <p>Save your changes?</p>
    <button class="button">Save</button>
  </main>
</template>
```

## Verify the integration

Run `npx vite` in the example directory and open the URL it prints. Inspect the container
for `display: grid` and `gap: 1rem`. The button should have `1rem` padding and turn red on
hover. Change `gap-4` to `gap-8` and save to test an update. Stop the dev server and run
`npx vite build` to inspect the generated CSS in `dist/assets/`.

From the [built workspace root](./JAVASCRIPT_SETUP.md#build-from-a-checkout), run
`npm run smoke:vite` for a standalone check of HTML, Vue, and authored CSS. A successful
run prints `Vite build smoke passed`.

In the current checkout, the plugin retains its compiler between watch builds.
Closing the watcher or completing a non-watch build disposes it permanently; create a
new plugin instance for a later build.

## Find a missing utility

- **No generated rules** — check the virtual import. If you set `virtualModuleId`, the
  import must match it exactly. There is no physical `virtual:windrust.css` to create.
- **A Vue component is missing** — the plugin discovers `.vue` files below Vite's root
  at build start, skipping hidden directories, `node_modules`, the public directory, and
  the build output directory. Other supported source files enter through Vite transforms.
  The optional `include` array of regular expressions replaces the default source filter.
- **Only a dynamic class is missing** — write complete class names in each branch, such as
  `:class="active ? 'grid' : 'flex'"`. The extractor can follow static top-level constants
  and simple local helpers in Vue script setup. It cannot infer arbitrary runtime strings.
- **An edit fails** — read the diagnostic in Vite's log, fix the source or stylesheet, and
  save again. The plugin updates changed sources, removes deleted entries on watcher
  notifications, and invalidates the virtual stylesheet on supported hot updates.

To customize the theme, pass [configuration text](./CONFIGURATION.md) to the plugin,
for example `windrust({ config: "@theme { --spacing-card: 1.125rem; }" })`.
Authored CSS can use `@apply`, but stylesheet `@plugin` and `@source` directives
fail with diagnostics. Merge declarative plugin definitions into the compiler
config and import source files for discovery, or use the CLI for those stylesheet
directives.
See the [adapter reference](./ADAPTERS.md) for lifecycle details.
