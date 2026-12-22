# Compiler protocol

Use the `windrust-protocol` Rust library to put a versioned boundary between a host
and the compiler. One `ProtocolSession` holds one project's sources and configuration.
Your host owns message framing, transport and error reporting. For direct in-process
compilation, see [Embed WindRust in Rust](./RUST.md). For editor setup, see
[Editor services](#editor-services).

## Run the same build in v2 and v3

Create a binary crate beside a `windrust` checkout as in the [Rust setup](./RUST.md#compile-in-memory).
This example needs only the following dependency under `[dependencies]`.

```toml
windrust-protocol = { path = "../windrust/crates/windrust-protocol" }
```

Save this as `src/main.rs` and run `cargo run`. Each call to `handle_json` takes
one JSON object as a string and returns one JSON response string on success.

```rust
use windrust_protocol::{ProtocolError, ProtocolSession};

fn main() -> Result<(), ProtocolError> {
    let mut session = ProtocolSession::new();
    for version in [2, 3] {
        let init = format!(r#"{{"type":"initialize","protocolVersion":{version}}}"#);
        for request in [
            init.as_str(),
            r#"{"type":"updateSource","id":"panel","content":"flex"}"#,
            r#"{"type":"build"}"#,
        ] {
            println!("{}", session.handle_json(request)?);
        }
    }
    Ok(())
}
```

Each pass starts with an `initialized` response echoing `protocolVersion`, followed
by `{"type":"updated"}`. The third response contains the complete build.

### Version 2

```json
{
  "type": "build",
  "result": {
    "css": ".flex{display:flex;}",
    "diagnostics": [],
    "stats": {
      "sources_scanned": 1, "bytes_scanned": 4,
      "candidates_found": 1, "unique_candidates": 1,
      "candidates_parsed": 1, "cache_hits": 0,
      "rules_generated": 1, "rules_removed": 0
    }
  }
}
```

### Version 3

```json
{
  "type": "build",
  "result": {
    "css": ".flex{display:flex;}",
    "diagnostics": [],
    "stats": {
      "sourcesScanned": 1, "bytesScanned": 4,
      "candidatesFound": 1, "uniqueCandidates": 1,
      "candidatesParsed": 1, "cacheHits": 0,
      "rulesGenerated": 1, "rulesRemoved": 0
    }
  }
}
```

## Choose a response schema

Both versions use `ProtocolRequest` and the same JSON request keys. Set
`protocolVersion` on `initialize` only. The JSON handler remembers the selection.
Typed Rust callers use the matching method throughout a session.

| Version | Rust method | Response type | Successful validation status in JSON |
| --- | --- | --- | --- |
| `PROTOCOL_VERSION` (2) | `handle` | `ProtocolResponse` | `"Valid"` |
| `PROTOCOL_VERSION_V3` (3) | `handle_v3` | `v3::Response` | `"valid"` |

V2 carries explanation, validation and capability results as `serde_json::Value`.
V3 gives these results dedicated Rust types with camelCase JSON fields, including
`grammarVersion` and `browserTarget`. Build diagnostic suggestions change from
strings in v2 to objects with `replacement` and `reason` in v3.

## Manage a session

Initialize before any other request. Unknown fields are rejected, including extra
fields on operations that take only `type`.

| Request type | Fields and behavior | Response type |
| --- | --- | --- |
| `initialize` | Require `protocolVersion`. Optional `configSource` holds JSON or CSS **text**. Optional `pretty` overrides the configured formatting. Successful initialization clears prior state. | `initialized` |
| `updateSource` | Supply a stable, nonempty `id` and full `content`. Optional `path` is metadata. Reusing the ID replaces the source. | `updated` |
| `build` | Compile all active sources. Check `result.diagnostics` before publishing `result.css`. | `build` |
| `removeSource` | Supply `id`. The `existed` flag indicates whether a source was removed. | `removed` |
| `explain` | Supply `candidate` for CSS, provenance, diagnostics and alternatives. | `explained` |
| `validate` | Supply `candidate` to inspect `result.valid`, status and diagnostics. | `validated` |
| `capabilities` | Retrieve the active [compiler manifest](./CAPABILITIES.md). | `capabilities` |
| `reset` | Clear sources and caches while keeping the current configuration and version. | `reset` |

`explain` and `validate` also accept an optional `compatibility` report label.
Use [configuration](./CONFIGURATION.md) to change the theme or preset.

### Supply extracted candidates

Omit `candidates` to use the generic scanner. When your host already performed
[extraction](./EXTRACTION.md), supply the complete list instead. An empty array
registers no candidates. Each `raw` string MUST equal the UTF-8 byte slice from
`start` inclusive to `end` exclusive. Optional `extractionMode` records how the
host found it and accepts `text`, `static`, `ast` or `hybrid`.
An HTML attribute extractor can additionally supply `"htmlAttribute": true`. The compiler
first checks the original slice, then decodes HTML character references itself. Omit the
flag for text, JavaScript, or existing clients; never pass the decoded string as `raw`.

```json
{
  "type": "updateSource",
  "id": "panel",
  "content": "\"flex\"",
  "candidates": [
    { "raw": "flex", "start": 1, "end": 5, "extractionMode": "static" }
  ]
}
```

## Limits and errors

- Limit each raw JSON request and the combined string fields of each typed
  request to **16 MiB**. Stream readers SHOULD enforce this while framing
  messages. A source update accepts at most **100,000** explicit candidates.
- On the development branch after v0.2.0, a session retains up to **4,096**
  distinct sources and **128 MiB** of update strings, counting IDs, paths,
  content, candidate text and extraction modes. Replacing a source releases its
  old allowance. Removal and reset also free space.
- The handlers return `Err(ProtocolError)` for failures such as invalid JSON,
  missing initialization or an invalid span. A failed initialization leaves the
  previous session intact. On the development branch, calling the wrong typed
  handler after initialization returns `VersionMismatch`.
- A successful request can still report a compilation error. Use diagnostic
  codes for decisions and display messages and help to the user. See
  [Troubleshooting](./TROUBLESHOOTING.md#read-a-diagnostic).

## Editor services

For a custom Rust editor integration, use `windrust_compiler::Compiler` directly.
`completions("fl")` returns matching items with labels and documentation.
`hover("flex")` returns optional information including CSS and provenance.
`preview_class_list("flex p-4")` builds an isolated preview. These calls are
available on the compiler outside the protocol request set.

For editors with Language Server Protocol support, the separate
[`windrust-lsp` executable](./TROUBLESHOOTING.md#editor-completion-hover-and-diagnostics)
speaks LSP over stdio. It provides document diagnostics, completion and hover.
It uses client file-watch notifications where available. With documents open,
one background poll checks unwatched configuration about once a second, including
implicit roots, without making hover, completion or document edits wait for
configuration I/O. A reload invalidates previews and completions for the
changed compiler configuration.
Send compiler protocol requests to `ProtocolSession` and LSP messages to
`windrust-lsp`.
