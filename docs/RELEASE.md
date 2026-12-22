# Release and Versioning

## Versioning

Use semantic versioning.

Before `1.0`, treat minor versions as potentially breaking but document migrations.

After `1.0`:

- patch: bug fixes, no intentional public breakage,
- minor: backward-compatible features,
- major: breaking public API or stabilized grammar changes.

## Version surfaces

Version separately or in a coordinated workspace:

- Rust crates,
- CLI,
- Node/Bun package,
- WASM/Deno package,
- Vite plugin.

The Bun bundler integration uses the package name `@windrust/bun`; it depends on the generic
`@windrust/node` lifecycle adapter and does not publish a second native compiler.

Prefer synchronized core semantic versions to reduce compatibility confusion.

## Protocol compatibility

Bindings/adapters that communicate through serialized data should expose a protocol/schema version.

## Release checklist

- all CI green,
- full test suite,
- adapter conformance suite,
- benchmark comparison,
- changelog,
- migration notes for breaking changes,
- docs match implementation,
- package smoke tests,
- reproducible build checks where practical.

## Artifact validation

The native package uses N-API's platform-package layout. Each advertised target
MUST be built in its native CI job. The CI workflow uploads those artifacts and
assembles them in a separate packaging job. With all four native artifacts in
`packages/windrust-napi`, run the same assembly locally:

```sh
npm exec --offline -- napi artifacts --cwd packages/windrust-napi --output-dir .
npm run prepare:release --workspace=@windrust/napi
npm run validate:packages -- --strip-native-root
```

The first command copies the binaries into the platform packages. The second
updates the optional dependencies in the root package and validates the package
layout. The third command validates the platform copies before removing native
binaries from the release root. CI uploads the prepared npm tarballs and their SHA-256 checksums.

The checkout leaves the platform dependencies for the release preparation step
so `npm ci` can run before the platform packages exist on npm. A local
`npm pack --workspace=@windrust/napi` requires a bundled native build. The
assembled release pack MUST declare all four exact optional dependency versions
and pass validation with no native binary in the root tarball and a nonempty
native binary in each platform tarball.

The WASM package MUST include the binary and web bindings verified by the WASM
CI job. The packaging job downloads those bindings alongside the native
artifacts. To build the equivalent package locally, install the
`wasm32-unknown-unknown` Rust target and the version of `wasm-bindgen` pinned by
CI, then run:

```sh
CARGO_PROFILE_RELEASE_PANIC=abort forge build --locked --no-store -p windrust-wasm --release --target wasm32-unknown-unknown
npm run build --workspace=@windrust/wasm
npm run build:bindings --workspace=@windrust/wasm
npm run smoke:packed-wasm
```

Before publishing, run `cargo package --locked --workspace`,
`npm run validate:packages`, `npm run smoke:packed-node`,
`npm run smoke:packed-bun`, and `npm run smoke:packed-wasm` in a clean
checkout containing the built native and WASM artifacts. The smoke tests MUST
install packed tarballs in separate temporary projects and compile CSS without
workspace symlinks. `@windrust/bun` MUST be packed and installed together with
`@windrust/node`, `@windrust/napi`, and the current platform package. The release smoke tests reject root binaries and load the separately installed
platform binding. Local native builds remove their fallback from the smoke fixture only.
Use `-- --built-native` after the smoke command only for a current-platform build that has
not gone through release assembly.

## Publish a GitHub release

Merge the version updates and changelog into `main` before pushing an annotated tag
of the form `vX.Y.Z`. The tag must match the Rust workspace version and all npm
package versions. The release-tag job is a required gate on every ref but performs
its ancestry and version validation only for tag pushes. That validation covers the
workspace package, every workspace crate, sibling Rust dependency requirements
(including renamed dependencies and target-specific sections), npm package versions,
and every `@windrust/*` dependency specification. The tag workflow requires the Rust,
MSRV, JavaScript, Bun, native, WASM, package and repository checks to pass. The
publishing job validates the uploaded digests, attests the verified npm tarballs and
attaches them with `SHA256SUMS.txt` to the GitHub release.

Release publishing is retryable. If the tag already has a GitHub release, the job
downloads and compares every existing matching asset before uploading any missing
artifacts. A mismatch or download failure stops the job without replacing assets.
Otherwise it creates the release with the verified artifacts. Re-running the workflow
therefore repairs a partial upload without replacing release notes or existing assets.

Verify an individual download with the GitHub CLI.

```sh
gh attestation verify windrust-vite-X.Y.Z.tgz --repo RemakeLive/windrust
```

Once the stable GitHub release and its WASM tarball are published, update
`@windrust/wasm` in `docs/package.json` and regenerate the docs lockfile.
The docs build verifies the pin agrees with the lock, and canonical docs CI
also compares it with GitHub's latest published stable release. Do not point the
docs at a not-yet-published tag during the version bump.

npm registry publication is a separate operation. If publishing there, use the
verified tarballs from that release. The N-API npm lifecycle hook prepares its
package without creating a GitHub release or automatically publishing platform
packages.

## Verify a release locally

Run `npm run release:check -- --strict` in a clean checkout. This verifies
the packaged Cargo sources under the locked dependency graph and treats missed
local prerequisites as failures. Before generating WASM bindings, it compares
`wasm-bindgen --version` with the exact crate pin; a missing pin fails strict
mode and a mismatched or malformed CLI version always stops generation. It
records the other native architectures as CI-only evidence. Use
`npm run release:check` for working-tree feedback.
That mode inspects Rust package contents without verifying a build from those
contents, and reports missing local prerequisites as skips.

When Actions is unavailable, keep the local log with the release candidate and
call out the missing CI evidence. Wait for the tag workflow to succeed before
publishing a GitHub release.

## Changelog categories

- Added
- Changed
- Fixed
- Performance
- Deprecated
- Removed
- Security

## Deprecation

After `1.0`, deprecated APIs should normally survive at least one minor release before removal in a major release.

## Grammar stability

Class DSL syntax is a public API.

A syntax change can be more disruptive than a Rust API change and must be treated accordingly.

## Release channels

Possible future channels:

- stable,
- beta,
- nightly/next.

Do not create channels until there is a concrete user need.
