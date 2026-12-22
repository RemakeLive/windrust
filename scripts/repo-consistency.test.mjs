import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  packedFiles,
  stripReleaseRootBinaries,
  validateNativeBinary,
  validateNativeLinks,
  validateNativePrepack
} from "./validate-package-content.mjs";
import { requireInstalledNativePlatform } from "./lib/packed-native.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

function readJson(path) {
  return JSON.parse(readFileSync(join(root, path), "utf8"));
}

test("MANIFEST.json matches git-tracked files", () => {
  const manifest = readJson("MANIFEST.json");
  const tracked = execFileSync("git", ["ls-files"], { cwd: root, encoding: "utf8" })
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "" && line !== "MANIFEST.json");
  assert.deepEqual(manifest.files, tracked);
  assert.equal(manifest.file_count, tracked.length);
});

test("N-API generated loader files are pinned to LF line endings", () => {
  for (const path of ["packages/windrust-napi/index.js", "packages/windrust-napi/index.d.ts"]) {
    const attrs = execFileSync("git", ["check-attr", "eol", "--", path], { cwd: root, encoding: "utf8" });
    assert.match(attrs, /eol: lf/, `${path} must keep LF endings so native builds do not dirty Windows checkouts`);
  }
});

test("pack manifest parsing accepts both npm JSON response shapes", () => {
  const files = [{ path: "package.json", size: 48 }];
  assert.deepEqual(packedFiles(JSON.stringify({ files })), files);
  assert.deepEqual(packedFiles(JSON.stringify([{ files }])), files);
  assert.deepEqual(packedFiles(JSON.stringify({ "@windrust/napi@0.1.0": { files } })), files);
  assert.throws(() => packedFiles("{}"), /did not report its package files/);
});

const nativeRoot = {
  name: "@windrust/napi",
  version: "0.1.0",
  napi: { binaryName: "windrust-napi" }
};
const nativeBinary = "windrust-napi.linux-x64-gnu.node";
const linux = {
  name: "@windrust/napi-linux-x64-gnu",
  version: nativeRoot.version,
  main: nativeBinary,
  files: [nativeBinary]
};
const darwin = { name: "@windrust/napi-darwin-arm64", version: nativeRoot.version };

test("native platform validation rejects missing, empty and wrongly named binaries", () => {
  const files = [{ path: "package.json", size: 10 }, { path: "README.md", size: 10 }];
  assert.throws(() => validateNativeBinary(nativeRoot, linux, "linux-x64-gnu", files), /nonempty windrust-napi/);
  assert.throws(
    () => validateNativeBinary(nativeRoot, linux, "linux-x64-gnu", [...files, { path: nativeBinary, size: 0 }]),
    /nonempty windrust-napi/
  );
  const completeFiles = [...files, { path: nativeBinary, size: 64 }];
  assert.doesNotThrow(() => validateNativeBinary(nativeRoot, linux, "linux-x64-gnu", completeFiles));
  assert.throws(
    () => validateNativeBinary(nativeRoot, { ...linux, main: "different.node" }, "linux-x64-gnu", completeFiles),
    /must declare windrust-napi/
  );
});

test("native root packing distinguishes local builds from assembled releases", () => {
  const platforms = [linux, darwin];
  assert.throws(() => validateNativePrepack(nativeRoot, platforms, false), /no native binary/);
  assert.doesNotThrow(() => validateNativePrepack(nativeRoot, platforms, true));
  const partial = { ...nativeRoot, optionalDependencies: { [linux.name]: linux.version } };
  assert.throws(() => validateNativePrepack(partial, platforms, true), /must declare @windrust\/napi-darwin-arm64/);
  const assembled = { ...nativeRoot, optionalDependencies: { [linux.name]: linux.version, [darwin.name]: darwin.version } };
  assert.doesNotThrow(() => validateNativePrepack(assembled, platforms, false));
  assert.throws(() => validateNativePrepack(assembled, platforms, true), /release root must not contain native binaries/);
  assert.throws(() => validateNativeLinks(assembled, [linux, { ...darwin, version: "0.0.9" }]), /same platform package version/);
});

test("adapter packages declare runtime engines matching the README", () => {
  const readme = readFileSync(join(root, "README.md"), "utf8");
  for (const name of ["node", "vite", "wasm", "napi"]) {
    const pkg = readJson(`packages/windrust-${name}/package.json`);
    assert.equal(pkg.engines?.node, ">=20.0.0", `@windrust/${name} declares Node 20+`);
  }
  const bun = readJson("packages/windrust-bun/package.json");
  assert.equal(bun.engines?.bun, ">=1.4.0", "@windrust/bun declares Bun 1.4+");
  assert.match(readme, /Node\.js\*\* 20\+/, "README declares the Node floor");
  assert.match(readme, /Bun\*\* 1\.4\+/, "README declares the Bun floor");
});

function commandFixture(t) {
  const directory = mkdtempSync(join(tmpdir(), "windrust-release-test-"));
  t.after(() => rmSync(directory, { force: true, recursive: true }));
  return directory;
}

test("packed smoke requires the installed platform package even with a bundled native addon", (t) => {
  const project = commandFixture(t);
  const rootAddon = join(project, "node_modules", nativeRoot.name, nativeBinary);
  const platformAddon = join(project, "node_modules", linux.name, nativeBinary);
  const platform = { packageName: linux.name, binary: nativeBinary };
  mkdirSync(dirname(rootAddon), { recursive: true });
  writeFileSync(rootAddon, "bundled");
  assert.throws(() => requireInstalledNativePlatform(project, platform), /did not install/);
  assert.ok(existsSync(rootAddon));

  mkdirSync(dirname(platformAddon), { recursive: true });
  writeFileSync(platformAddon, "separate");
  assert.throws(() => requireInstalledNativePlatform(project, platform), /release root must not contain native binaries/);
  requireInstalledNativePlatform(project, platform, { builtNative: true });
  assert.ok(!existsSync(rootAddon));
  assert.equal(readFileSync(platformAddon, "utf8"), "separate");
});

test("release assembly strips root binaries only after validating all assembled platform copies", (t) => {
  const root = commandFixture(t);
  const rootAddon = join(root, nativeBinary);
  const platformAddon = join(root, "npm", "linux-x64-gnu", nativeBinary);
  const assembled = { ...nativeRoot, optionalDependencies: { [linux.name]: linux.version } };
  const platforms = [{ platform: "linux-x64-gnu", metadata: linux }];
  writeFileSync(rootAddon, "original");
  assert.throws(() => stripReleaseRootBinaries(root, assembled, platforms), /nonempty/);
  assert.ok(existsSync(rootAddon));
  mkdirSync(dirname(platformAddon), { recursive: true });
  writeFileSync(platformAddon, "separately packed addon");
  stripReleaseRootBinaries(root, assembled, platforms);
  assert.ok(!existsSync(rootAddon));
  assert.equal(readFileSync(platformAddon, "utf8"), "separately packed addon");
});

function wasmBindgenPin() {
  return readFileSync(join(root, "crates/windrust-wasm/Cargo.toml"), "utf8")
    .match(/wasm-bindgen = "=([\d.]+)"/)?.[1];
}

function runReleaseCheck(t, options = {}) {
  const directory = commandFixture(t);
  const preload = join(directory, "commands.cjs");
  const log = join(directory, "commands.jsonl");
  writeFileSync(preload, String.raw`
    const childProcess = require("node:child_process");
    const { appendFileSync } = require("node:fs");
    childProcess.spawnSync = (command, args) => {
      const npm = command === "npm" || args[0]?.endsWith("npm-cli.js");
      const failedInstall = npm && args.includes("ci") && process.env.TEST_FAILED_INSTALL === "1";
      appendFileSync(process.env.TEST_COMMAND_LOG, JSON.stringify([command, ...args]) + "\n");
      const stdout = command === "git" && process.env.TEST_DIRTY === "1"
        ? " M Cargo.toml\n"
        : command === "rustup" ? "wasm32-unknown-unknown\n"
          : command === "wasm-bindgen" ? process.env.TEST_WASM_BINDGEN_OUTPUT : "";
      return { status: failedInstall ? 1 : 0, stdout, stderr: "" };
    };
    require("node:module").syncBuiltinESMExports();
  `);
  const args = ["--require", preload, join(root, "scripts", "release-check.mjs")];
  if (options.strict) args.push("--strict");
  const result = spawnSync(process.execPath, args, {
    cwd: root,
    encoding: "utf8",
    env: {
      ...process.env,
      TEST_COMMAND_LOG: log,
      TEST_DIRTY: Number(Boolean(options.dirty)).toString(),
      TEST_FAILED_INSTALL: Number(Boolean(options.failedInstall)).toString(),
      TEST_WASM_BINDGEN_OUTPUT: options.wasmBindgenOutput ?? `wasm-bindgen ${wasmBindgenPin()}`
    }
  });
  assert.ok(!result.error, result.error?.message);
  assert.ok(result.stdout.startsWith("windrust local release check"), result.stderr);
  const commands = readFileSync(log, "utf8").trim().split("\n").map((row) => JSON.parse(row));
  return { ...result, commands };
}

test("strict release check verifies clean Cargo packages with the locked dependencies", (t) => {
  const result = runReleaseCheck(t, { strict: true });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.commands[0], ["git", "status", "--porcelain"]);
  assert.deepEqual(result.commands.find(([command, task]) => command === "cargo" && task === "package"),
    ["cargo", "package", "--locked", "--workspace"]);
  const lockable = new Set(["build", "check", "clippy", "package", "test", "bench"]);
  const rust = result.commands.filter(([command, task, ...args]) =>
    command === "cargo" && (lockable.has(task) || lockable.has(args[0])));
  assert.ok(rust.length >= 10);
  for (const command of rust) assert.ok(command.includes("--locked"), command.join(" "));
  assert.ok(rust.some((command) => command.includes("test") && command.includes("malformed")));
});

test("strict release check rejects a dirty checkout before running build commands", (t) => {
  const result = runReleaseCheck(t, { strict: true, dirty: true });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /requires a clean Git checkout/);
  assert.deepEqual(result.commands, [["git", "status", "--porcelain"]]);
});

test("lenient release check skips Bun example smoke when the workspace install fails", (t) => {
  const result = runReleaseCheck(t, { failedInstall: true });
  assert.equal(result.status, 1);
  assert.match(result.stdout, /SKIP Bun fullstack example verify \(clean npm install failed\)/);
  assert.match(result.stdout, /SKIP Bun fullstack production build \(clean npm install failed\)/);
  assert.ok(!result.commands.some(([command, ...args]) =>
    command === "bun" && args.some((arg) => /(?:verify|production-build)\.ts$/.test(arg))));
  assert.deepEqual(result.commands.find(([command, task]) => command === "cargo" && task === "package"),
    ["cargo", "package", "--locked", "--workspace", "--allow-dirty", "--no-verify"]);
});

test("release check builds the native artifact before the Vite smoke", (t) => {
  const supportedTargets = ["win32:x64", "linux:x64", "darwin:arm64", "darwin:x64"];
  if (!supportedTargets.includes(`${process.platform}:${process.arch}`)) {
    return t.skip("Vite's local native smoke requires an advertised native target");
  }
  const result = runReleaseCheck(t);
  assert.equal(result.status, 0, result.stderr);
  const nativeBuild = result.commands.findIndex((args) => args.includes("build:native"));
  const viteSmoke = result.commands.findIndex((args) => args.includes("smoke:vite"));
  assert.ok(nativeBuild >= 0 && viteSmoke > nativeBuild);
});

test("wasm-bindgen crate, lockfile, and build tool versions agree", () => {
  const manifest = readFileSync(join(root, "crates/windrust-wasm/Cargo.toml"), "utf8");
  const lock = readFileSync(join(root, "Cargo.lock"), "utf8");
  const installer = readFileSync(join(root, ".github/actions/linux-rust-tool/action.yml"), "utf8");
  const version = manifest.match(/wasm-bindgen = "=([\d.]+)"/)?.[1];
  assert.ok(version, "the crate requires an exact wasm-bindgen pin");
  assert.equal(lock.match(/name = "wasm-bindgen"\nversion = "([\d.]+)"/)?.[1], version);
  assert.equal(installer.match(/wasm-bindgen\)\s+repository=wasm-bindgen\/wasm-bindgen\s+tag=([\d.]+)/)?.[1],
    version);
});

test("scoped packages declare public access and npm publishing stays outside GitHub", () => {
  const packages = readdirSync(join(root, "packages")).map((name) => `packages/${name}/package.json`);
  const platformDir = "packages/windrust-napi/npm";
  packages.push(...readdirSync(join(root, platformDir)).map((name) => `${platformDir}/${name}/package.json`));
  for (const file of packages) {
    const pkg = readJson(file);
    assert.equal(pkg.publishConfig?.access, "public", pkg.name);
  }
  const { scripts } = readJson("packages/windrust-napi/package.json");
  assert.equal(scripts.prepublishOnly, scripts["prepare:release"]);
  assert.match(scripts.prepublishOnly, /--no-gh-release --skip-optional-publish$/);
});

test("release-tag validation gates CI jobs without failing non-tag refs", () => {
  const workflow = readFileSync(join(root, ".github/workflows/ci.yml"), "utf8").replaceAll("\r\n", "\n");
  const section = (job) => workflow.match(new RegExp(`\\n  ${job}:\\n([\\s\\S]*?)(?=\\n  [a-z0-9-]+:|$)`))?.[1] ?? "";
  const releaseTag = section("release-tag");
  assert.doesNotMatch(releaseTag, /^    if:/m, "release-tag has no job-level tag condition");
  assert.equal((releaseTag.match(/^        if: github\.event_name == 'push' && github\.ref_type == 'tag'$/gm) ?? []).length, 2);
  assert.match(releaseTag, /Skip release-tag validation outside tag pushes/);
  assert.match(releaseTag, /\[\[ "\$GITHUB_REF_NAME" =~ \^v/);
  assert.match(releaseTag, /git merge-base --is-ancestor HEAD refs\/remotes\/origin\/main/);

  for (const job of ["rust-stable", "rust-package", "rust-msrv", "javascript", "wasm", "native-linux", "native-smoke", "native-macos", "license-validation"]) {
    assert.match(section(job), /^    needs: release-tag$/m, `${job} waits for release-tag`);
  }
  assert.match(section("bun"), /^    needs: \[release-tag, native-linux\]$/m);
  const tagPushOnly = /^    if: github\.event_name == 'push' && github\.ref_type == 'tag'$/m;
  assert.match(section("native-macos"), tagPushOnly, "ordinary CI does not request a macOS runner");
  assert.match(section("native-macos"), /^    uses: \.\/\.github\/workflows\/macos-smoke\.yml$/m);
  assert.match(section("native-package"), tagPushOnly, "full package assembly requires a tag");
  assert.match(section("native-package"), /^    needs: \[native-linux, native-smoke, native-macos, wasm\]$/m);
  assert.doesNotMatch(section("native-package"), /(?:always|cancelled|failure)\(/, "failed native checks still block package assembly");
  const publishNeeds = workflow.match(/  publish-release:[\s\S]*?^    needs: \[([^\]]+)\]$/m)?.[1] ?? "";
  for (const job of ["release-tag", "rust-stable", "rust-package", "rust-msrv", "javascript", "bun", "wasm", "native-package", "license-validation"]) {
    assert.ok(publishNeeds.split(/,\s*/).includes(job), `publish-release needs ${job}`);
  }
});

test("native smoke keeps both macOS architectures and shares the verified Linux binary", () => {
  const workflow = readFileSync(join(root, ".github/workflows/ci.yml"), "utf8").replaceAll("\r\n", "\n");
  const action = readFileSync(join(root, ".github/actions/native-smoke/action.yml"), "utf8").replaceAll("\r\n", "\n");
  const section = (job) => workflow.match(new RegExp(`\\n  ${job}:\\n([\\s\\S]*?)(?=\\n  [a-z0-9-]+:|$)`))?.[1] ?? "";
  const mac = readFileSync(join(root, ".github/workflows/macos-smoke.yml"), "utf8").replaceAll("\r\n", "\n");
  assert.match(mac, /^on:\n  workflow_dispatch:\n  workflow_call:\n/m, "manual and release use the same smoke workflow");
  assert.doesNotMatch(mac, /pull_request|^  push:|attestations:|contents: write/m);
  assert.match(mac, /runs-on: macos-26/);
  assert.match(mac, /target: aarch64-apple-darwin\n          node-arch: arm64\n          binary: windrust-napi\.darwin-arm64\.node/);
  assert.match(mac, /target: x86_64-apple-darwin\n          node-arch: x64\n          binary: windrust-napi\.darwin-x64\.node/);
  assert.equal((mac.match(/uses: \.\/\.github\/actions\/native-smoke/g) ?? []).length, 2);
  assert.equal((mac.match(/uses: \.\/\.github\/actions\/forge/g) ?? []).length, 1);
  assert.match(mac, /id: rosetta\n        if: \$\{\{ !cancelled\(\) && steps\.forge\.outcome == 'success' \}\}/);
  assert.match(mac, /name: Build and smoke-test x64\n        if: \$\{\{ !cancelled\(\) && steps\.rosetta\.outcome == 'success' \}\}/);
  assert.doesNotMatch(mac, /continue-on-error/);
  assert.match(action, /run: npm ci/);
  assert.match(action, /process\.arch !== process\.env\.EXPECTED_ARCH/);
  for (const command of ["test:native", "smoke:packed-node", "smoke:vite"]) {
    assert.ok(action.includes(command), command);
  }
  assert.ok(action.includes("path: packages/windrust-napi/${{ inputs.binary }}"));
  assert.ok(action.indexOf("run: npm run smoke:packed-node") < action.indexOf("id: upload"));
  assert.ok(action.indexOf("id: upload") < action.indexOf("name: Build Vite adapter"));
  assert.match(action, /value: \$\{\{ steps\.upload\.outputs\.artifact-id \}\}/);
  assert.match(action, /id: upload\n      uses: actions\/upload-artifact@/, "upload must keep the implicit success condition");
  assert.doesNotMatch(action, /continue-on-error/);
  assert.match(section("native-linux"), /artifact-id: \$\{\{ steps\.binding\.outputs\.artifact-id \}\}/);
  assert.match(section("bun"), /if: \$\{\{ !cancelled\(\) && needs\.release-tag\.result == 'success' && needs\.native-linux\.outputs\.artifact-id != '' \}\}/);
  assert.doesNotMatch(section("bun"), /build:native/);
  assert.match(section("bun"), /name: windrust-native-x86_64-unknown-linux-gnu/);
  assert.match(section("bun"), /npm run smoke:packed-bun -- --built-native/);
  assert.match(section("rust-package"), /forge package --locked --workspace/);
  assert.doesNotMatch(section("rust-package"), /--no-verify/);
  const stable = section("rust-stable");
  assert.match(stable, /actions\/cache\/restore@/);
  assert.match(stable, /if: github.event_name == 'push' && github.ref == 'refs\/heads\/main'\n        uses: actions\/cache\/save@/);
  assert.match(stable, /forge test --locked --no-store --profile bench/);
});

function workflowRunBlock(stepName) {
  const workflow = readFileSync(join(root, ".github/workflows/ci.yml"), "utf8").replaceAll("\r\n", "\n");
  const step = workflow.indexOf(`- name: ${stepName}`);
  assert.notEqual(step, -1, `${stepName} exists`);
  const run = workflow.indexOf("run: |\n", step);
  assert.notEqual(run, -1, `${stepName} has a literal run block`);
  const lines = workflow.slice(run + "run: |\n".length).split("\n");
  const content = [];
  for (const line of lines) {
    if (line.startsWith("          ")) {
      content.push(line.slice(10));
    } else if (line.trim() === "") {
      content.push("");
    } else {
      break;
    }
  }
  return content.join("\n");
}

function embeddedVersionCheck() {
  const block = workflowRunBlock("Check the version and main ancestry");
  const marker = "python3 - <<'PY'\n";
  const start = block.indexOf(marker);
  const end = block.indexOf("\nPY", start);
  assert.notEqual(start, -1, "embedded Python check exists");
  assert.notEqual(end, -1, "embedded Python check terminates");
  return block.slice(start + marker.length, end);
}

function writeVersionFixture(directory, overrides = {}) {
  const expected = "9.9.9";
  mkdirSync(join(directory, "crates/windrust-a"), { recursive: true });
  mkdirSync(join(directory, "crates/windrust-b"), { recursive: true });
  mkdirSync(join(directory, "packages/windrust-demo"), { recursive: true });
  mkdirSync(join(directory, "packages/windrust-napi/npm/linux-x64-gnu"), { recursive: true });
  writeFileSync(join(directory, "Cargo.toml"), `[workspace]\nmembers = ["crates/windrust-a", "crates/windrust-b"]\n\n[workspace.package]\nversion = "${expected}"\n`);
  writeFileSync(join(directory, "crates/windrust-a/Cargo.toml"), `[package]\nname = "windrust-a"\nversion.workspace = true\n\n[dependencies]\nwindrust-b = { version = "${overrides.sibling ?? expected}", path = "../windrust-b" }\nrenamed = { package = "windrust-b", version = "${expected}", path = "../windrust-b" }\n\n[target.'cfg(unix)'.build-dependencies]\ntarget-renamed = { package = "windrust-b", version = "${expected}", path = "../windrust-b" }\n`);
  writeFileSync(join(directory, "crates/windrust-b/Cargo.toml"), `[package]\nname = "windrust-b"\nversion.workspace = true\n`);
  writeFileSync(join(directory, "packages/windrust-demo/package.json"), JSON.stringify({
    version: overrides.npm ?? expected,
    dependencies: { "@windrust/node": overrides.npmDependency ?? expected },
    devDependencies: { "@windrust/vite": expected },
    optionalDependencies: { "@windrust/napi": expected },
    peerDependencies: { "@windrust/wasm": expected }
  }));
  writeFileSync(join(directory, "packages/windrust-napi/npm/linux-x64-gnu/package.json"), JSON.stringify({ version: expected }));
}

function runEmbeddedVersionCheck(directory) {
  return spawnSync("python3", ["-c", embeddedVersionCheck()], {
    cwd: directory,
    encoding: "utf8",
    env: { ...process.env, GITHUB_REF_NAME: "v9.9.9" }
  });
}

test("embedded release version check accepts matching manifests and reports stale Rust and npm versions", (t) => {
  const python = spawnSync("python3", ["-c", "import tomllib"], { encoding: "utf8" });
  if (python.error || python.status !== 0) return t.skip("python3 is unavailable");

  let directory = commandFixture(t);
  writeVersionFixture(directory);
  assert.equal(runEmbeddedVersionCheck(directory).status, 0);

  directory = commandFixture(t);
  writeVersionFixture(directory, { sibling: "9.9.8" });
  const staleSibling = runEmbeddedVersionCheck(directory);
  assert.equal(staleSibling.status, 1);
  assert.match(staleSibling.stderr.replaceAll("\\", "/"), /crates\/windrust-a\/Cargo\.toml/);
  assert.match(staleSibling.stderr, /dependencies\.windrust-b version is '9\.9\.8', expected '9\.9\.9'/);

  directory = commandFixture(t);
  writeVersionFixture(directory, { npm: "9.9.8" });
  const staleNpm = runEmbeddedVersionCheck(directory);
  assert.equal(staleNpm.status, 1);
  assert.match(staleNpm.stderr.replaceAll("\\", "/"), /packages\/windrust-demo\/package\.json/);
  assert.match(staleNpm.stderr, /version is '9\.9\.8', expected '9\.9\.9'/);

  directory = commandFixture(t);
  writeVersionFixture(directory, { npmDependency: "9.9.8" });
  const staleNpmDependency = runEmbeddedVersionCheck(directory);
  assert.equal(staleNpmDependency.status, 1);
  assert.match(staleNpmDependency.stderr, /dependencies\.@windrust\/node is '9\.9\.8', expected '9\.9\.9'/);
});

test("GitHub release publishing compares existing assets before uploading missing files", (t) => {
  if (process.platform === "win32") return t.skip("the bash harness uses POSIX paths");
  const bash = spawnSync("bash", ["--version"], { encoding: "utf8" });
  if (bash.error || bash.status !== 0) return t.skip("bash is unavailable");
  const script = workflowRunBlock("Publish verified GitHub release");
  assert.match(script, /^set -euo pipefail$/m);
  assert.doesNotMatch(script, /--clobber/);

  for (const scenario of [
    { name: "new", exists: false, assets: [], status: 0, create: true },
    { name: "complete", exists: true, assets: ["a.tgz", "b.tgz", "SHA256SUMS.txt"], status: 0 },
    { name: "partial", exists: true, assets: ["a.tgz"], status: 0, upload: true },
    { name: "conflict after missing", exists: true, assets: ["b.tgz"], status: 1, conflict: true },
    { name: "download failure after missing", exists: true, assets: ["b.tgz"], status: 1, fail: true }
  ]) {
    const directory = commandFixture(t);
    writeFileSync(join(directory, "a.tgz"), "artifact");
    writeFileSync(join(directory, "b.tgz"), "second artifact");
    writeFileSync(join(directory, "SHA256SUMS.txt"), "checksums");
    const remote = join(directory, "remote");
    mkdirSync(remote);
    writeFileSync(join(remote, "a.tgz"), "artifact");
    writeFileSync(join(remote, "b.tgz"), scenario.conflict ? "different" : "second artifact");
    writeFileSync(join(remote, "SHA256SUMS.txt"), "checksums");
    const log = join(directory, "gh.log");
    const harness = `
gh() {
  printf '%s\\n' "$*" >> "$TEST_GH_LOG"
  if [[ "$1" == release && "$2" == view ]]; then
    [[ "$TEST_RELEASE_EXISTS" == 1 ]] || return 1
    printf '%s\\n' "$TEST_ASSETS"
  elif [[ "$1" == release && "$2" == download ]]; then
    [[ "$TEST_DOWNLOAD_FAIL" == 0 ]] || return 1
    local pattern="" dir=""
    while (($#)); do
      case "$1" in
        --pattern) pattern="$2"; shift 2 ;;
        --dir) dir="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    cp -- "$TEST_REMOTE/$pattern" "$dir/$pattern"
  fi
}
${script}
`;
    const result = spawnSync("bash", ["-c", harness], {
      cwd: directory,
      encoding: "utf8",
      env: {
        ...process.env,
        GITHUB_REF_NAME: "v9.9.9",
        GITHUB_REPOSITORY: "owner/windrust",
        TEST_GH_LOG: log,
        TEST_RELEASE_EXISTS: scenario.exists ? "1" : "0",
        TEST_ASSETS: scenario.assets.join("\n"),
        TEST_REMOTE: remote,
        TEST_DOWNLOAD_FAIL: scenario.fail ? "1" : "0"
      }
    });
    assert.equal(result.status, scenario.status, `${scenario.name}: ${result.stderr}`);
    const calls = readFileSync(log, "utf8");
    assert.match(calls, /release view v9\.9\.9 --repo owner\/windrust/);
    assert.equal(calls.includes("release upload v9.9.9"), !!scenario.upload, calls);
    assert.equal(calls.includes("release create v9.9.9"), !!scenario.create, calls);
    if (scenario.upload) assert.match(calls, /release upload .* -- \.\/b\.tgz SHA256SUMS\.txt/);
  }
});

test("release check rejects wrong or malformed wasm-bindgen CLI output before generation", (t) => {
  for (const output of ["wasm-bindgen 0.0.1", "malformed"]) {
    const result = runReleaseCheck(t, { strict: true, wasmBindgenOutput: output });
    assert.equal(result.status, 1, output);
    assert.match(result.stderr, /FAIL WASM binding tool version/);
    assert.ok(!result.commands.some((command) => command.includes("build:bindings")), output);
    assert.ok(!result.commands.some(([command, task, ...args]) =>
      command === "cargo" && task === "build" && args.includes("windrust-wasm")), output);
  }
});

test("the docs WASM pin rejects stale releases and inconsistent lock data", (t) => {
  const directory = commandFixture(t);
  const script = join(directory, "scripts", "check-wasm-pin.mjs");
  mkdirSync(dirname(script));
  writeFileSync(script, readFileSync(join(root, "docs", "scripts", "check-wasm-pin.mjs")));
  const name = "@windrust/wasm";
  const version = "1.2.3";
  const artifact = `https://github.com/RemakeLive/windrust/releases/download/v${version}/windrust-wasm-${version}.tgz`;
  const devDependencies = { [name]: artifact };
  writeFileSync(join(directory, "package.json"), JSON.stringify({ devDependencies }));
  const lock = { packages: { "": { devDependencies }, [`node_modules/${name}`]: {
    version, resolved: artifact, integrity: "sha512-fixture"
  } } };
  writeFileSync(join(directory, "package-lock.json"), JSON.stringify(lock));
  const check = (...args) => spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
  assert.equal(check().status, 0);
  assert.equal(check("v1.2.3").status, 0);
  assert.match(check("v2.0.0").stderr, /latest published stable release/);
  lock.packages[`node_modules/${name}`].version = "1.2.2";
  writeFileSync(join(directory, "package-lock.json"), JSON.stringify(lock));
  assert.match(check().stderr, /does not match/);
});

test("hosted benchmark comparison tolerates noise and gates significant regressions", (t) => {
  const directory = commandFixture(t);
  const baseline = join(directory, "baseline.tsv");
  const current = join(directory, "current.tsv");
  const header = "case\titerations\tsamples\tmedian_ns\tvariance_ns2\n";
  writeFileSync(baseline, `${header}compile\t7\t9\t100\t1\n`);
  const check = (row, ...flags) => {
    writeFileSync(current, header + row + "\n");
    return spawnSync(process.execPath,
      [join(root, "scripts/check-benchmark-regression.mjs"), baseline, current, ...flags],
      { encoding: "utf8" });
  };
  assert.equal(check("compile\t7\t9\t125\t1").status, 0);
  assert.equal(check("compile\t7\t9\t130\t1600").status, 0);
  assert.equal(check("compile\t7\t9\t130\t625").status, 0);
  const regression = check("compile\t7\t9\t130\t1");
  assert.equal(regression.status, 1);
  assert.match(regression.stdout, /compile increased 30\.0%/);
  assert.equal(check("compile\t7\t9\t130\t1", "--acknowledged").status, 0);
  assert.match(check("compile\t8\t9\t130\t1").stderr, /no comparable workloads/);
  assert.match(check("compile\t7\t9\t130\tinvalid").stderr, /Invalid benchmark summary row/);
  assert.match(
    check("compile\t7\t9\t130\t1\ncompile\t7\t9\t131\t1").stderr,
    /Invalid benchmark summary row/
  );
  assert.match(check("compile\t7\t1\t130\t1").stderr, /Invalid benchmark summary row/);
  assert.match(check("compile\t7\t9\t130\t1\textra").stderr, /Invalid benchmark summary row/);

  writeFileSync(current, `case\titerations\tsamples\tmedian_ns\tvariance\ncompile\t7\t9\t130\t1\n`);
  const invalidHeader = spawnSync(process.execPath,
    [join(root, "scripts/check-benchmark-regression.mjs"), baseline, current],
    { encoding: "utf8" });
  assert.match(invalidHeader.stderr, /Invalid benchmark summary header/);
});

test("Bun docs and demo components have no dead hash links", () => {
  for (const segment of ["docs", "components"]) {
    const directory = join(root, "examples/bun/src", segment);
    const files = readdirSync(directory, { recursive: true })
      .filter((file) => /\.tsx?$/.test(file));
    assert.ok(files.length > 0);
    for (const file of files) {
      assert.doesNotMatch(readFileSync(join(directory, file), "utf8"), /href=["']#["']/, file);
    }
  }
});

test("direct adapter tests build generated entrypoints and native coverage is explicit", () => {
  for (const name of ["node", "vite", "bun"]) {
    const { scripts } = readJson(`packages/windrust-${name}/package.json`);
    assert.ok(scripts.pretest?.includes("build"), `@windrust/${name} builds before direct tests`);
  }
  const { scripts } = readJson("packages/windrust-node/package.json");
  assert.match(scripts["test:native"], /test\/native\.test\.mjs/);
  const smoke = readFileSync(join(root, "packages/windrust-node/test/native.test.mjs"), "utf8");
  assert.doesNotMatch(smoke, /\bskip\s*:/);
});

test("the default workspace test builds and tests the Bun package", () => {
  const command = readFileSync(join(root, "scripts/js-tasks.mjs"), "utf8");
  assert.match(command, /const TS_PACKAGES = \[[^\]]*"@windrust\/bun"/);
  assert.match(command, /test\(\) \{[\s\S]*?runEach\("build", TS_PACKAGES\);\s*runEach\("test", TS_PACKAGES\);/);
});

test("the Bun example consumes workspace package exports", () => {
  for (const path of [
    "src/bun-plugin.ts", "src/production-build.ts", "src/verify.ts", "src/lab/compile.ts", "src/lab/CompilerLab.tsx"
  ]) {
    const source = readFileSync(join(root, "examples/bun", path), "utf8");
    assert.match(source, /from "@windrust\/(?:node|bun)"/, path);
    assert.doesNotMatch(source, /packages\/windrust-[^/]+\/src\//, path);
  }
});
