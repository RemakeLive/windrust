# How WindRust finds classes

WindRust reads source files at build time. It looks for complete class names in places such as
an HTML `class` attribute, then resolves each candidate against the active theme and registries.
It never runs the application. A condition can change at runtime as long as the possible class
names are visible at build time.

## Choose between complete classes

Consider a Vue badge whose color depends on whether a room is full. Interpolating part of a
class name leaves WindRust without a complete candidate.

```vue
<template>
  <span :class="`bg-${tone}-500`">Room status</span>
</template>
```

For a few known choices, write out the alternatives. Save this version as `RoomStatus.vue`.

```vue
<script setup lang="ts">
defineProps<{ full: boolean }>()
const badge = "inline-flex rounded-full px-3 py-1 text-sm"
const tone = (full: boolean) => full ? "bg-red-50" : "bg-gray-100"
</script>

<template>
  <span :class="[badge, tone(full)]">
    {{ full ? "Room full" : "Seats available" }}
  </span>
</template>
```

Run `windrust build --pretty RoomStatus.vue`. The result includes the shared badge styles and
**both** background colors. Vue selects the current color when it renders. The extractor can
follow top-level `<script setup>` constants and string returns from simple local helpers used in
class bindings. It cannot predict the result of an arbitrary imported formatter.

## Pass changing values through CSS

For a continuous value like a percentage, a list of classes is unnecessary. Keep one class
literal and set a CSS custom property at runtime.

```vue
<script setup lang="ts">
defineProps<{ percent: number }>()
</script>

<template>
  <div class="h-2 overflow-hidden rounded-full bg-gray-100" aria-hidden="true">
    <div class="h-full w-(--progress) bg-blue-500" :style="{ '--progress': percent + '%' }"></div>
  </div>
</template>
```

WindRust generates `width: var(--progress)` once. Vue supplies the percentage, including its
unit. This decorative bar assumes the actual progress is also shown as text. See
[utilities](./UTILITIES.md) for typed custom properties and other value forms.

## Match the source format

The [native CLI](./CLI.md) uses the file extension to choose an extractor. Give template files their
usual extension. Prefer quoted class lists or ordinary strings whose class names are written out as source text.

| Input | Examples the CLI can read |
| --- | --- |
| HTML and HTM | `class="grid gap-4"`, `class=p-4` |
| Vue | `:class="{ 'font-bold': active }"`, `v-bind:class="['grid', 'gap-4']"` |
| Svelte | `class:flex={wide}` |
| Astro | `class:list={['p-4', active && 'font-bold']}` |
| JSX and TSX | `className={active ? "p-4" : "p-2"}` |
| JavaScript and TypeScript | Recognized helper calls such as `clsx("flex", active && "font-bold")` |
| CSS | Authored stylesheet directives such as [`@apply`](./APPLY.md) |

In JavaScript-family files the SWC extractor understands helpers including `clsx`, `classnames`,
`cn`, `cva`, `tv`, `twJoin` and `twMerge`. It accounts for imports and local bindings. For
example, a parameter named `clsx` can hide the imported helper.

```tsx
import clsx from "clsx"

export function Session({ selected }: { selected: boolean }) {
  return (
    <li className={clsx("p-4", selected && "font-bold", { "bg-gray-100": selected })}>
      Opening remarks
    </li>
  )
}
```

Here `p-4`, `font-bold` and `bg-gray-100` all reach the compiler. A string in a `title`
attribute or a call to an unrelated function is not a reliable way to request CSS.
`twJoin` and `twMerge` from `tailwind-merge` accept strings and arrays of class values,
not class dictionaries. To use an object of conditional classes, pass it through `clsx`
first, for example `twMerge("p-4", clsx({ "font-bold": selected }))`.
Use complete class names in JavaScript source. The SWC extractor can split a literal at
whitespace escapes, but skips literals containing other JavaScript escapes or line continuations
rather than reporting a class whose spelling does not match its source span.

Static HTML-like class attributes also support named and numeric character references.
For example, <code>class="p&amp;#45;4&amp;Tab;hover&amp;colon;bg-red-500"</code> generates
the same two classes as <code>class="p-4 hover:bg-red-500"</code>. Diagnostics retain
offsets into the original encoded bytes. The generic text scanner does not interpret HTML
references; JSX/JavaScript expressions and interactive editor hover are unaffected.

## Include extra sources with the CLI

A directory input is recursive. The CLI skips nested directories such as `node_modules`,
`dist`, `build` and `target`, and excludes the requested output file. Add a specific source
path for a shared component library. For classes that come from a CMS, list the known options
with `@source inline(...)` in an authored stylesheet.

```css
/* styles/app.css */
@source "../shared/components";
@source inline("bg-red-50 bg-gray-100 font-bold");
```

```bash
mkdir -p dist
windrust build src --stylesheet styles/app.css --project-root . -o dist/app.css
```

The CLI resolves the directory relative to `styles/app.css`. Both directives disappear from
the output. The example restricts directive targets to the current project. Negated `@source`
forms are unsupported. See [configuration](./CONFIGURATION.md) for path handling and
[adapters](./ADAPTERS.md) for host-specific discovery.

## Trace a missing rule

1. Run `windrust explain 'bg-red-50'` with the same `--config` as the build if you use one.
   This checks whether the [utility or variant](./REFERENCE.md) resolves in isolation.
2. Run `windrust build --pretty --stats RoomStatus.vue` on just the component. Check the
   generated CSS and the candidate counts. If a valid class is missing, put the complete
   name in a static `class` attribute to isolate extraction from resolution.
3. If the isolated component works, check the original build inputs. For [Vite](./VITE.md),
   check the project root and the entry import of `virtual:windrust.css`. For a class used
   only in `@apply`, look under the authored selector in the output.
