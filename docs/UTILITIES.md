# Styling with utilities

A utility is a class that sets one or more CSS declarations. Start with the layout, add spacing,
then style the content. This meeting reminder uses the default `windrust` theme.

```html
<article class="flex items-center justify-between gap-4 rounded-lg bg-gray-100 p-4">
  <strong class="text-lg font-semibold text-gray-900">Design review</strong>
  <time class="whitespace-nowrap text-sm" datetime="14:00">2 PM</time>
</article>
```

Save the markup as `meeting.html` and run `windrust build --pretty meeting.html` to inspect the
generated CSS. The [CLI quickstart](./GETTING_STARTED.md) covers installation. To try a smaller
example in your browser, paste `flex items-center gap-4` into the [playground](./PLAYGROUND.md).
For a list of registered names, see the [utility and variant reference](./REFERENCE.md).

## Choose a layout

Use `flex` to align items along a row or column. In the example, `items-center` centers the two
children vertically and `justify-between` puts the remaining space between them. The `gap-4`
keeps a minimum gap even when the title wraps.

Use `grid` to align content across several rows. Here the dates share a column as wide as the
longest date, and the descriptions share the rest.

```html
<dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2">
  <dt>9 AM</dt>
  <dd class="m-0">Introductions</dd>
  <dt>10:30 AM</dt>
  <dd class="m-0">Project updates</dd>
</dl>
```

The underscore in `[auto_1fr]` represents a space in the CSS value. A literal space in the class
attribute would split the utility in two. For equal tracks, `grid-cols-2` creates two columns
and `col-span-2` lets one child occupy both.

## Size and space elements

The same number can mean different things in different utility families. Under the native theme,
`4` in `p-4` names a spacing token, while `4` in `grid-cols-4` counts columns.

| Goal | Utility | Result with the native theme |
| --- | --- | --- |
| Add space inside a box | `p-4` | `padding: 1rem` |
| Pad the left and right edges | `px-2` | `0.5rem` on each side |
| Pad the start of a line in either writing direction | `ps-2` | `padding-inline-start: 0.5rem` |
| Pull an element up | `-mt-2` | A negative top margin of `0.5rem` |
| Separate grid columns | `gap-x-4` | `column-gap: 1rem` |
| Size a square icon | `size-6` | Width and height of `1.5rem` |
| Take half of the available width | `w-1/2` | `width: 50%` |
| Limit the length of a line | `max-w-prose` | `max-width: 65ch` |

Use `w-full max-w-prose mx-auto` together for a centered reading column. A maximum width only
limits growth, so the column can still shrink on a small screen.

## Set type and color

The value selects the meaning of `text-*`. For example, `text-lg` sets the font size to
`1.125rem`, `text-gray-900` sets the foreground to `#111827`, and `text-center` sets alignment.
All three can appear on the same element.

```html
<p class="rounded-md bg-blue-500/50 p-4 text-center text-lg leading-relaxed text-gray-900">
  Doors open at 8:45 AM.
</p>
```

The `/50` modifier makes only the background color half opaque. Use `opacity-50` to fade the
entire element, including its text and children.

The native palette includes all 22 classic color families with shades 50–950, plus
black, white, transparent, current and inherit. For a project color used in many
places, add a token to a separate `windrust.css` configuration file.

```css
@theme {
  --color-ink: #172554;
}
```

Replace `text-gray-900` in the reminder with `text-ink` and build with the same config you
use to inspect the candidate.

```bash
windrust explain --config windrust.css text-ink
windrust build --config windrust.css --pretty meeting.html
```

The token also makes `bg-ink` and `border-ink` available. See [configuration](./CONFIGURATION.md)
for token namespaces and [compatibility](./COMPATIBILITY.md) for the versioned theme presets.

## Choose where a value comes from

| When you know the value | Example | CSS effect |
| --- | --- | --- |
| A theme token already fits | `w-full` | `width: 100%` |
| A single layout needs an exact measurement | `w-[37rem]` | `width: 37rem` |
| The browser computes the value | `w-[calc(100%_-_2rem)]` | `width: calc(100% - 2rem)` |
| Application state supplies the value | `w-(--progress)` | `width: var(--progress)` |
| A property needs an explicit type | `text-(length:--size)` | `font-size: var(--size)` |
| You want to name the CSS property directly | `[content-visibility:auto]` | `content-visibility: auto` |

Set runtime variables on the element or an ancestor. The class stays complete in the source,
so [extraction](./EXTRACTION.md) can find it. Bracketed values and properties still pass through
validation. The [class syntax specification](./CLASS_DSL_SPEC.md) explains escaping and type hints.

## Resolve competing declarations

The order of words in an HTML class attribute does not control the cascade. With `p-2 p-4`,
swapping the words leaves the generated stylesheet unchanged. Pick one padding value per state,
or use a [variant](./VARIANTS.md) such as `p-2 md:p-4` to change it at a breakpoint.

For an intentional important declaration, append `!` to the candidate, as in `p-4!`.
Inside a CSS recipe, [`@apply`](./APPLY.md) preserves the written order within the same variant
context. See [component recipes](./RECIPES.md) for examples.
