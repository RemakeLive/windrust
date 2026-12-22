# Class DSL Specification

## Purpose and versioning

Utility class names are a versioned language, not opaque strings. The native implementation is
grammar version `2`; its normative production list is in [`CLASS_DSL.ebnf`](https://github.com/RemakeLive/windrust/blob/main/docs/CLASS_DSL.ebnf), and
the exported `windrust-syntax::GRAMMAR_VERSION` constant is the machine-readable value.
Compatibility profiles MAY accept additional spellings, but native semantics MUST remain explicit.

## Candidate structure

```text
candidate       = important, candidate_body | candidate_body, [important] ;
candidate_body  = variant_chain, utility ;
variant_chain   = { variant, ":" } ;
variant         = variant_name, ["-", value], [variant_modifier]
                | "@", value, [variant_modifier]
                | "[", arbitrary_selector, "]"
                | "[", "@", at_rule_name, at_rule_prelude, "]" ;
variant_modifier = "/", identifier ;
utility         = arbitrary_property | [negative], utility_name, [value_part], [modifier] ;
value_part      = "-", value ;
modifier        = "/", value ;
value           = identifier | fraction | arbitrary_value | typed_arbitrary_value
                | custom_property_value | typed_custom_property_value ;
fraction        = digits, "/", digits ;
arbitrary_value = "[", arbitrary_content, "]" ;
typed_arbitrary_value = "[", type_hint, ":", arbitrary_content, "]" ;
custom_property_value = "(", custom_property, ")" ;
typed_custom_property_value = "(", type_hint, ":", custom_property, ")" ;
important       = "!" ;
negative        = "-" ;
```

The canonical native important form is trailing `!`, for example `hover:bg-red-500!`. A leading
`!` remains accepted for migration and is normalized by introspection to the trailing form.
Only one important marker is permitted, at either end of the candidate.
Separators are recognized only at top level. Escaped characters, quotes, parentheses, and nested
brackets remain inside the current token.

## Examples

```text
flex
p-4
-px-2
bg-red-500
bg-red-500/50
hover:bg-red-500
md:hover:bg-red-500/50
w-[37px]
grid-cols-[1fr_2fr]
data-[state=open]:opacity-100
has-[img]:p-4
not-disabled:opacity-50
in-focus:bg-red-500
min-md:grid
max-lg:flex
cq-md/main:grid
cq-max-[30rem]/sidebar:flex
starting:opacity-0
[content-visibility:auto]
[&>*]:p-4
[@supports(display:grid)]:grid
hover:bg-red-500/50!
w-1/2
[color:light-dark(#000,#fff)]
bg-(--brand-color)
text-(length:--text-size)
```

## AST and semantic obligations

The parser exposes a borrowed `CandidateAst` and an owned transport form. The AST preserves
important state, author-ordered variants, negative state, values, modifiers, typed arbitrary
values, fractions, custom-property references, and arbitrary properties. Arbitrary selector variants
and arbitrary at-rule variants are distinct structural kinds.

Every parsed field MUST be consumed by semantic resolution. A utility that does not support a
modifier or negative marker MUST return a typed diagnostic; it MUST NOT silently discard the field.

## Escaping and arbitrary values

The shared decoder handles `:`, `/`, `[`, `]`, whitespace, backslash, and quotes. Unescaped
underscores become CSS-token whitespace where appropriate:

```text
[calc(100%_-_2rem)]       -> calc(100% - 2rem)
[url('/what_a_rush.png')] -> url('/what_a_rush.png')
['hello\_world']          -> 'hello_world'
```

Escaped declaration delimiters `\;`, `\{`, and `\}` retain their backslashes during
arbitrary-value decoding. An exclamation mark inside arbitrary content is value content, not
an important marker.

Arbitrary properties are a validated escape hatch:

```text
[content-visibility:auto]
[grid-template-columns:subgrid]
[--app-gap:1rem]
```

Property names, declaration delimiters, control characters, comments, and style-termination
fragments are rejected by semantic validation. The parser accepts structure; the resolver owns CSS
safety and type checking.

Parenthesized values reference custom properties: `bg-(--brand)` emits `var(--brand)` as the utility
value, and a type hint such as `text-(length:--size)` selects the hinted value interpretation.
Custom-property names are restricted to safe identifier characters before emission. Because `var()`
is not valid in media or container query preludes, width variants reject custom-property references
semantically.

## Dynamic strings and extraction

The default compiler is static and MUST NOT execute application code. A string such as
`` `bg-${color}-500` `` is not a complete candidate. Hosts MAY use a separate AST extractor or a
hybrid extraction mode, but extractor output MUST retain byte-accurate spans.

## Variants and ordering

The parser preserves author order. The variant registry assigns deterministic ordering and applies
variants from the inside out. For example, `md:hover:bg-red-500` is not normalized by reordering
the author input. Equal semantic order keys are resolved by a stable candidate hash.

Native relational variants include:

- `has-[<selector>]` and `has-<state>` for `:has(...)` selector matching;
- `not-[<selector>]` and `not-<state>` for `:not(...)` negation;
- `in-[<selector>]` and `in-<state>` for matching inside an ancestor state or selector.

Named relational `<state>` values resolve through the registered pseudo-variant namespace (for
example `not-disabled` or `in-focus`); arbitrary forms use bracketed selectors. Width variants use
`min-<breakpoint>`, `max-<breakpoint>`, `min-[<length>]`, and `max-[<length>]`. Maximum-width
variants use modern CSS range syntax (`width < ...`) so fractional breakpoint subtraction is not
hard-coded. Negative viewport breakpoint values are valid under
[Media Queries Level 4](https://www.w3.org/TR/mediaqueries-4/#false-in-the-negative-range):
a minimum below zero can match, whereas a maximum below zero cannot. WindRust
preserves those values for the browser to evaluate. Container-query variants use `cq-<breakpoint>`, `cq-max-<breakpoint>`, `cq-[<length>]`,
and `cq-max-[<length>]`; appending `/<container-name>` emits a named `@container` query. The compact
`@<breakpoint>/<name>`, `@max-<breakpoint>/<name>`, `@[<length>]/<name>`, and
`@max-[<length>]/<name>` spellings are accepted aliases. Responsive ordering combines the width constraints in a variant chain into an effective
interval: broader intervals sort before narrower intervals, with ascending lower bounds and
descending upper bounds. Statically evaluable `calc()` length expressions using `px`, `rem`, or
`em` participate in that ordering. The `starting` variant wraps rules in `@starting-style`.

## Unknown syntax and diagnostics

The compiler distinguishes scanner false positives, invalid syntax, unresolved utility families,
invalid theme values, unsupported modifiers, unsafe CSS fragments, and unsupported variants.
`explain` and `validate` expose stable diagnostic codes, explanations, and ranked alternatives.

## Stability

The grammar is unstable before `1.0`. Any externally visible syntax change MUST update the EBNF,
fixtures, migration notes, and compatibility report.
