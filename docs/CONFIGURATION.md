# Configure a project

Pass a CSS or JSON file to the [CLI](./CLI.md) with `--config`. Use CSS to add design tokens
and simple rules. Choose JSON to select a preset or browser target and define typed utilities.
Keep the configuration file separate from the authored stylesheet you pass to `--stylesheet`.

## Change a color and a spacing step

Save this as `brand.css`.

```css
@theme {
  --color-brand-500: #ca4218;
  --spacing-4: 1.125rem;
}
```

Create `index.html` with `<main class="p-4 bg-brand-500"></main>` and run the build.

```sh
windrust build --config brand.css --pretty index.html
```

The compiler uses your values for the padding and background color.

```css
.p-4 {
  padding: 1.125rem;
}
.bg-brand-500 {
  background-color: #ca4218;
}
```

Use `windrust explain --config brand.css bg-brand-500` to inspect just the new utility.
To explore the standard values, see the [default theme](./REFERENCE.md#theme-tokens).

## CSS-first configuration

Override a color, a base unit and a breakpoint in the same block.

```css
@theme {
  --color-brand-500: oklch(62% 0.2 260);
  --spacing: 0.25rem;
  --breakpoint-md: 48rem;
}
```

The parser produces a typed theme. Numeric spacing values outside the
explicit scale use `var(--spacing, fallback)`, so a project-defined `--spacing` still wins while the
compiled fallback (`0.25rem` or the configured base token) keeps the declaration effective.
`--text-<key>` configures font sizes, and `--font-weight-<key>` can override built-in font
weight utilities such as `font-bold`. The configuration parser accepts plain `@theme` blocks
and reports unsupported modifiers.

The implemented CSS-first subset also accepts `@utility` blocks with one or more deterministic
declarations, plus selector or at-rule `@variant` statements:

```css
@utility content-auto { content-visibility: auto; }
@utility card-composite {
  overflow: hidden;
  border-radius: 0.5rem;
}
@variant theme-midnight (&:where([data-theme="midnight"] *));
```

A single-declaration utility compiles as a static utility; multiple declarations compile as a
composite utility bundle. Neither form evaluates host code.

The same parser validates custom-property names, balanced blocks, comments, and UTF-8 without
executing host code.

Authored stylesheets also support deterministic build-time discovery directives:

```css
@plugin "./windrust.plugin.json";
@source "../src";
@source inline("flex items-center");
```

`@plugin` references another declarative JSON or CSS configuration file. Plugin utilities and
variants are merged in stylesheet then directive order, with later entries replacing same-named
entries. Theme tokens explicitly authored by the plugin and its extensions are overlaid.
A plugin MUST NOT change the project's preset, browser target, or output mode. Plugins MUST NOT
execute host code. `@source` paths are resolved
relative to the stylesheet by the CLI and scanned recursively for candidates. `inline(...)` content
is scanned as an additional in-memory source. Negated `@source` forms are intentionally rejected by
the deterministic extractor. Build directives are compile-time input and are removed from emitted
authored CSS. N-API and WASM stylesheet results expose the parsed plugin/source metadata so host
adapters can apply the same runtime-independent policy without reimplementing directive parsing.

The CLI trusts stylesheet paths by default, including targets in sibling projects. For a build or
watch process that consumes a stylesheet from another author, pass `--project-root DIR` to restrict
`@source`, `@plugin`, and `@reference` targets to existing paths within that directory. The CLI
checks symlink destinations and nested references against the canonical root. Paths explicitly
passed on the command line remain under the caller's control. This policy assumes the filesystem is
under the caller's control while WindRust runs.

The CLI reads at most 64 MiB per source file or authored stylesheet, including referenced stylesheets.
Directive discovery and emission share a stylesheet snapshot. Watch mode reuses it for ordinary
source and config edits, keeps the previous CSS when a stylesheet or its dependencies fail to
build, and watches newly discovered dependencies so repairing them can trigger a rebuild.

## Structured configuration

Save the following as `windrust.json` and use `--config windrust.json` with your build command.

```json
{
  "preset": "windrust",
  "browserTarget": "modern",
  "theme": {
    "spacing": { "4": "1rem" }
  },
  "utilities": {
    "content-center": {
      "type": "static",
      "property": "place-content",
      "value": "center",
      "order": 63
    },
    "scroll-m": {
      "type": "match",
      "declarations": {
        "scroll-margin-top": "calc({{value}} + 1px)",
        "scroll-margin-bottom": "{{value}}"
      },
      "namespace": "length",
      "required": true,
      "negative": true,
      "order": 240
    }
  },
  "variants": {
    "motion-safe": {
      "type": "media",
      "name": "media",
      "prelude": "(prefers-reduced-motion: no-preference)",
      "order": 170
    }
  }
}
```

The native preset is `windrust`. Existing configuration may still use the `utilitycss` alias. The
`tailwind-v4-subset` and `tailwind-v3-subset` profiles load versioned theme baselines before project
overrides; they do not alter native grammar, resolver semantics, ordering,
or compositional CSS output. They MUST NOT be treated as full Tailwind compatibility. Utility and
variant plugin entries are declarative, deterministic, and validated before compilation. The active
preset is included in compiler provenance and capability manifests.

Structured utilities with `"type": "match"` are the declarative equivalent of dynamic utility
registration. Every declaration template MUST contain `{{value}}` in at least one declaration;
the compiler resolves the candidate value through the configured typed namespace, applies the
family's negative-value policy, substitutes the resulting CSS into every template, and validates the
rendered declarations. Supported namespaces are the same typed namespaces accepted by functional
utilities, including `length`, `color`, `number`, `percentage`, `angle`, `duration`, and `raw`.
Arbitrary typed values such as `scroll-m-(length:--offset)` resolve to custom-property references
without evaluating host code.

JSON `composite` and `match` utilities emit their `declarations` in authored order, like CSS
`@utility`. Each property MUST appear only once in a JSON declarations object. Place a shorthand
before a longhand when the longhand should override it.

Structured `spacing` utilities accept `start` and `end` for the logical inline edges
(`inline-start`/`inline-end` and `s`/`e` are aliases). These are margin or padding edges, not
directional gaps.

JSON also exposes the built-in semantic utility kinds below. Every definition takes an `order`
and uses camelCase for its `type` tag.

| Types | Additional fields |
| --- | --- |
| `flex`, `lineClamp`, `dropShadow`, `divideStyleColor`, `sizeBoth`, `objectPosition` | None |
| `filter` | `kind`: `blur`, `brightness`, `contrast`, `grayscale`, `hue-rotate`, `invert`, `opacity`, `saturate`, or `sepia`; optional `backdrop` (defaults to false) |
| `transform` | `operation`: `translate`, `rotate`, or `scale` with optional `-x`/`-y`/`-z`; `skew` with optional `-x`/`-y` |
| `ring` | Optional `offset` or `inset` (both default to false and cannot both be true) |
| `reverse` | `variable`: the custom property to set |
| `borderWidth`, `radiusEdge` | `edge`: a physical or logical spacing edge |
| `space`, `divide` | `edge`: `x` or `y` |
| `gridSpan`, `gridLine` | `row`: true for rows, false for columns; `gridLine` also takes `start` |
| `mask` | An object `kind` with a `type`: `linearPosition`, `radialSize`, `radialPosition`, `conicPosition`, `gradientStop` (fields `gradient`: `linear`/`radial`/`conic`, `stop`: `from`/`to`), or `edgeStop` (fields `edge`: `x`/`y`/`top`/`right`/`bottom`/`left`, `stop`: `from`/`to`) |

`browserTarget` accepts `modern`, `evergreen`, `safari-15`, or `legacy`. The compiler keeps the
generated CSS deterministic and reports unsupported modern features as structured warnings. The
target participates in configuration fingerprints so changing browser policy invalidates cached
semantic results. `safari-15` pins Safari 15.0 (September 2021) as the 15.x series floor; see
[browser support](./COMPATIBILITY.md#browser-support) for the per-feature support table.

JSON and CSS configuration inputs MUST be at most 1 MiB and contain at most 16,384 authored
entries. The entry limit includes theme tokens, utility definitions, declarations within utilities,
and variant definitions. File-based configuration MUST also reference a regular file.

The CLI `watch` command watches the file supplied through `--config` and reloads a valid change
without restarting. If a changed configuration is invalid, the watcher reports the diagnostic and
retains the last valid configuration until the file is fixed.

## Design considerations

The following sections describe design goals and potential extensions. For available options, use the CSS and JSON formats above.

### JavaScript configuration

Core MUST NOT require executing JavaScript.

A Node adapter may offer an optional JS configuration bridge later, but it must resolve JS objects into a plain serialized config before entering core.

### Compiled config

Hot paths should use immutable compiled config.

Example conceptual type:

```rust
pub struct CompiledConfig {
    pub theme: CompiledTheme,
    pub utilities: UtilityRegistry,
    pub variants: VariantRegistry,
    pub features: FeatureSet,
    pub fingerprint: ConfigFingerprint,
}
```

### Fingerprinting

The fingerprint should change when semantic output can change.

It should not depend on unstable memory addresses or unordered serialization.

### Validation

Configuration errors should be detected before compiling many candidates.

Examples:

- duplicate variant name,
- invalid breakpoint,
- invalid token syntax,
- conflicting registry entry,
- unsupported feature combination.

### Extension policy

Extension points should prefer declarative descriptions.

Native Rust extension APIs may be added for embedding use cases.

Cross-runtime plugin APIs should use a versioned protocol if introduced.
