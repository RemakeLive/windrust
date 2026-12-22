# Cargo workspace

## Workspace

```text
crates/
  windrust-span/
  windrust-diagnostics/
  windrust-scanner/
  windrust-extractor/
  windrust-syntax/
  windrust-theme/
  windrust-css-ir/
  windrust-stylesheet/
  windrust-utilities/
  windrust-variants/
  windrust-merge/
  windrust-compiler/
  windrust-introspect/
  windrust-compat/
  windrust-config/
  windrust-cli/
  windrust-napi/
  windrust-wasm/
  windrust-protocol/
  windrust-swc/
  windrust-lsp/
  windrust-bench/
```

The tree lists every member of the [Cargo workspace](https://github.com/RemakeLive/windrust/blob/main/Cargo.toml).

## Responsibilities

### `windrust-span`

Tiny common types:

- `SourceId`
- `Span`
- line/column helpers if needed.

Should have minimal dependencies.

### `windrust-diagnostics`

Typed diagnostic structures and stable error codes.

### `windrust-scanner`

Fast token/candidate extraction.

No theme or CSS dependencies.

### `windrust-syntax`

Class DSL parser and AST.

No filesystem or JS runtime dependencies.

### `windrust-extractor`

Conservative static extraction for class attributes and framework template literals. The
default `script-extraction` Cargo feature enables SWC-backed class helper calls and Vue script-setup
resolution. Set `default-features = false` on the extractor dependency to use template and text
extraction without SWC. The extractor MUST NOT evaluate user code or own CSS semantics.

### `windrust-theme`

Compiled design-token representation.

### `windrust-css-ir`

Minimal CSS internal representation and serializer.

### `windrust-stylesheet`

Token-aware authored CSS parser and transformer for `@apply`-compatible composition. It delegates
utility and variant semantics to `windrust-compiler` and does not become a dependency of the
compiler facade.

### `windrust-utilities`

Built-in utility registry and lowering.

### `windrust-variants`

Built-in variant registry and transformations.

### `windrust-merge`

Merges conflicting utility classes within the same variant and importance scope. It uses
the syntax, theme, utility registry and CSS IR crates to compare declaration coverage.
Callers can merge a class list without running the compiler or loading a host adapter.

### `windrust-compiler`

High-level compiler facade, caches, incremental indexes.

### `windrust-introspect`

Thin discoverable package boundary for explain, validate, completion, hover, and generated
capability artifacts. It owns no parser or resolver semantics.

### `windrust-compat`

Explicit compatibility profile and conformance-reporting boundary. Compatibility claims remain
scoped and data-backed.

Depends on lower semantic crates.

### `windrust-config`

Configuration parsing/merging/validation.

Keep execution of arbitrary JavaScript out of this crate.

### `windrust-cli`

Filesystem traversal, watch mode, terminal diagnostics.

### `windrust-napi`

Node/Bun native bindings.

No compiler semantics.

### `windrust-wasm`

WebAssembly bindings and conversions between JavaScript and Rust values.

### `windrust-protocol`

Versioned plain-data request/response messages for external hosts. It may depend on the compiler
facade, but MUST NOT expose internal AST or CSS IR implementation details.

Version 2 accepts `{"type":"initialize","protocolVersion":2}` and the optional
`configSource` (declarative JSON or CSS) and `pretty` fields. When present,
`pretty` overrides the config's output mode. Unknown request fields are rejected.
Existing response keys remain unchanged, including snake_case build counters and
introspection payloads. The protocol bounds each JSON request and combined typed
string payload to 16 MiB and permits up to 100,000 explicit candidates per source
update. Stream transports SHOULD enforce the byte limit while framing messages.

Version 3 is opt-in through `{"type":"initialize","protocolVersion":3}`. The initialization
response echoes `protocolVersion: 3` and selects the v3 response schema until the next successful
initialization. Request types and their keys are the same as in v2. Response discriminants remain
`build`, `explained`, `validated`, and `capabilities`. Version 3 uses camelCase field names
throughout those payloads (for example, `sourcesScanned`, `grammarVersion`, `browserTarget`, and
`valueSchema.allowedValues`). Introspection enum values use camelCase, such as `valid` and
`invalidSyntax`. Build diagnostic suggestions are objects with `replacement` and `reason`.
Ranked suggestions in explanations and validations use `candidate`, `score`, and `reason`.

Rust hosts use `ProtocolSession::handle_v3` and `windrust_protocol::v3::Response` for the typed v3
schema. Existing Rust hosts can continue using `ProtocolSession::handle` with `PROTOCOL_VERSION`
(v2). JSON hosts can use either version through `ProtocolSession::handle_json`.

### `windrust-swc`

AST-assisted candidate extractor for JavaScript-family sources. It may depend on SWC crates and
feeds candidates into the same compiler pipeline.

### `windrust-lsp`

Language Server Protocol adapter. It owns editor lifecycle state and delegates extraction and
semantic work to the compiler crates.

### `windrust-bench`

Workloads for source extraction, parsing, cold and incremental builds, introspection, stylesheet
composition, and class merging. The harness depends on the Rust crates it measures. See the
[performance methodology](./PERFORMANCE.md).

## Dependency constraints

Use workspace tooling or CI checks to prevent cycles and upward dependencies.

Ideal dependency shape:

```text
span
diagnostics
  ↑
scanner      syntax      theme      css-ir
   \           |          |          /
    \          |          |         /
      utilities + variants
              ↓
           compiler
          /   |    \
       config cli bindings
```

Exact arrows may vary, but host/runtime dependencies must stay at the edge.

## Split criteria

Create a separate crate when at least one is true:

- it has a distinct dependency profile,
- it should compile in a reduced target,
- it is reusable independently,
- it creates a strong architecture boundary,
- it materially improves compile-time feature isolation.

Do not create crates only for aesthetic symmetry.
