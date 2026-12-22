# Testing Strategy

## Rust verification

A bare `cargo test` selects the whole virtual workspace. Use `cargo test --locked -p windrust-syntax`
or another explicit package for a focused loop. The workspace test command includes the compiler
conformance cases and property tests, including those in the stylesheet crate.

CI checks the same workspace on two independent compiler paths. The minimum supported
Rust job pins 1.88.0 and runs Cargo directly. The Forge job pins its host toolchain and
verifies the downloaded backend archive against the per-platform SHA-256 values in
[the setup action](https://github.com/RemakeLive/windrust/blob/main/.github/actions/forge/action.yml) before extracting it.
The action selects the binary from the [Forge v0.2.2 release](https://github.com/0xtlt/forge/releases/tag/v0.2.2).
Review the upstream source and archive checksums together on upgrades. The checksum
establishes the artifact identity. It cannot establish what code the upstream built.

The workflow passes `--locked` to preserve Cargo.lock and disables fallback to LLVM
for Forge code-generation builds. The stable test job restores Forge's compiled-unit
store, keyed by the pinned toolchain and lockfile. Only successful trusted main pushes
save it; benchmark measurements retain `--no-store`. The separate packaging job
uses `forge package --locked --workspace`, which still verifies the normalized package
contents with Cargo. The Rust 1.88 lane remains independent.
Formatting uses the toolchain's rustfmt directly.

Linux builds its native binding once and the Bun suite uses that verified artifact.
The macOS 26 Apple Silicon runner builds both macOS targets and tests the matching
Node architecture (Intel through Rosetta), installing architecture-appropriate npm
dependencies separately. Ordinary pull requests and main-branch pushes do not queue
macOS or assemble all four platform packages. They still run the Linux, Windows,
Bun, WASM, and other independent checks.

For macOS validation before a release, run **Native macOS smoke** from GitHub Actions
or use `gh workflow run macos-smoke.yml --ref <branch>` once the workflow is on the
default branch. Choose the branch you want to test. See [#339](https://github.com/RemakeLive/windrust/issues/339)
for manual macOS validation. A manual run does not publish a release or supply its artifacts.

On a version-tag push, CI requires the release-tag checks and runs the same macOS
workflow. Release assembly and attestation still require fresh, verified artifacts
for both macOS targets from that tag's CI run, along with Linux, Windows, and WASM.

To reproduce the independent checks with the same Rust version as Forge, run these
commands from a clean checkout.

```sh
cargo +1.100.1 fmt --all -- --check
cargo +1.100.1 clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo +1.100.1 test --locked --workspace --all-features
cargo +1.100.1 package --locked --workspace
```

## Test pyramid

### Unit tests

Use for:

- scanner edge cases,
- parser grammar,
- theme resolution,
- utility lowering,
- variant transforms,
- ordering keys,
- escaping,
- cache behavior.

### Snapshot/golden tests

Use for:

- CSS output,
- diagnostics,
- serialized AST/IR,
- fixture projects.

Snapshots must be deterministic.

### Integration tests

Test full compilation from source input to CSS.

Representative fixtures should include:

- HTML,
- JSX/TSX,
- Vue-like templates,
- Svelte-like templates,
- mixed files,
- duplicate candidates,
- arbitrary values,
- variant chains.

### Adapter conformance tests

All adapters should run the same semantic fixture suite.

If Node and Vite produce different CSS for the same compiler version/config/input, that is a bug.

## Scanner tests

Include:

- Unicode,
- escaped punctuation,
- long tokens,
- malformed brackets,
- comments/strings,
- template literals,
- pathological input,
- false positives.

## Parser tests

Use table-driven tests.

For each candidate:

```text
input
expected AST or expected error
```

## Fuzzing

Fuzz:

- scanner,
- candidate parser,
- arbitrary-value parser,
- CSS escaping/serialization.

Core property:

> User-controlled input must not panic or violate memory safety.

## Property tests

Useful properties:

- parse/serialize internal forms are deterministic,
- scanning the same bytes always returns the same spans,
- output ordering is independent of candidate insertion order,
- incremental result equals clean full rebuild result.

The last property is especially important.

## Differential incremental test

For random edit sequences:

```text
incremental_output(edit sequence)
==
full_rebuild(final sources)
```

This should become a permanent regression suite.

## Performance tests

Benchmarks are not correctness tests, but major regressions should be visible in CI or scheduled benchmark jobs.

## Fixture policy

Keep small focused fixtures in git.

Large benchmark corpora may be generated or stored separately if repository size becomes a concern.

## Error tests

Diagnostics should test:

- stable code,
- message,
- source span,
- help text when relevant.

Avoid snapshotting volatile absolute paths or timing.
