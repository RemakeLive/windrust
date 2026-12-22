import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

import { nodeExecutable, spawnEnv } from "./lib/exec.mjs";
import { npmCommand } from "./lib/npm.mjs";

const repositoryRoot = resolve(import.meta.dirname, "..");
const npm = npmCommand();
const strict = process.argv.includes("--strict");
const results = [];
let failures = 0;

function pass(label) {
  results.push({ status: "PASS", label });
  console.log(`PASS ${label}`);
}

function skip(label, reason, options = {}) {
  results.push({ status: "SKIP", label, reason, lenient: options.lenient ?? false });
  console.log(`SKIP ${label} (${reason})`);
}

function fail(label, output) {
  failures += 1;
  results.push({ status: "FAIL", label });
  console.error(`FAIL ${label}`);
  const details = output.trim();
  if (details) {
    console.error(details.split(/\r?\n/).slice(-30).join("\n"));
  }
}

function commandAvailable(command, args = ["--version"]) {
  const result = spawnSync(command, args, { cwd: repositoryRoot, stdio: "ignore" });
  return result.error === undefined && result.status === 0;
}

function run(label, command, args, options = {}) {
  if (options.when && !options.when()) {
    skip(label, options.skipReason ?? `${command} is unavailable`, { lenient: options.lenient ?? false });
    return false;
  }

  const result = spawnSync(command, args, {
    cwd: options.cwd ?? repositoryRoot,
    encoding: "utf8",
    env: spawnEnv(options.env ?? process.env),
    stdio: ["ignore", "pipe", "pipe"]
  });
  if (result.error?.code === "ENOENT") {
    skip(label, `${command} is not installed`);
    return false;
  }
  if (result.status === 0) {
    pass(label);
    return true;
  }
  fail(label, `${result.stdout ?? ""}${result.stderr ?? ""}`);
  return false;
}

function runNpm(label, args, options = {}) {
  return run(label, npm[0], [...npm.slice(1), ...args], options);
}

function runReleaseNpm(label, args, options = {}) {
  if (!npmReady) {
    skip(label, "clean npm install failed");
    return false;
  }
  return runNpm(label, args, options);
}

function runJsTask(label, task, options = {}) {
  if (!npmReady) {
    skip(label, "clean npm install failed");
    return false;
  }
  return run(label, nodeExecutable(), [join(repositoryRoot, "scripts", "js-tasks.mjs"), task], options);
}

function runWorkspaceScript(label, scriptName, packageName, options = {}) {
  if (!npmReady) {
    skip(label, "clean npm install failed");
    return false;
  }
  return run(
    label,
    nodeExecutable(),
    [join(repositoryRoot, "scripts", "run-workspace.mjs"), scriptName, packageName],
    options
  );
}

function currentPlatformLabel() {
  const labels = {
    "win32:x64": "Windows x64",
    "linux:x64": "Linux x64",
    "darwin:arm64": "macOS ARM64",
    "darwin:x64": "macOS x64"
  };
  return labels[`${process.platform}:${process.arch}`];
}

function runWasmGate() {
  if (!commandAvailable("cargo", ["--version"])) {
    skip("WASM runtime smoke", "cargo is not installed");
    return;
  }
  if (!commandAvailable("rustup", ["target", "list", "--installed"])) {
    skip("WASM runtime smoke", "rustup is not installed");
    return;
  }
  const targetList = spawnSync("rustup", ["target", "list", "--installed"], {
    cwd: repositoryRoot,
    encoding: "utf8"
  });
  if (!targetList.stdout.split(/\r?\n/).includes("wasm32-unknown-unknown")) {
    skip("WASM runtime smoke", "wasm32-unknown-unknown target is not installed");
    return;
  }
  const wasmBindgen = spawnSync("wasm-bindgen", ["--version"], { cwd: repositoryRoot, encoding: "utf8" });
  if (wasmBindgen.error !== undefined || wasmBindgen.status !== 0) {
    skip("WASM binding generation and runtime", "wasm-bindgen CLI is not installed");
    return;
  }
  const pin = readFileSync(join(repositoryRoot, "crates/windrust-wasm/Cargo.toml"), "utf8")
    .match(/wasm-bindgen = "=([\d.]+)"/)?.[1];
  if (!pin) {
    if (strict) {
      fail("WASM binding tool version", "crates/windrust-wasm/Cargo.toml does not pin wasm-bindgen exactly");
    } else {
      skip("WASM binding generation and runtime", "wasm-bindgen crate pin is missing");
    }
    return;
  }
  const actual = wasmBindgen.stdout.trim();
  const expected = `wasm-bindgen ${pin}`;
  if (actual !== expected) {
    fail("WASM binding tool version", `wasm-bindgen --version reported ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`);
    return;
  }
  if (!run("WASM Rust build", "cargo", ["build", "--locked", "-p", "windrust-wasm", "--release", "--target", "wasm32-unknown-unknown"], {
    env: { ...process.env, CARGO_PROFILE_RELEASE_PANIC: "abort" }
  })) {
    return;
  }
  if (!runReleaseNpm("WASM binding generation", ["run", "build:bindings", "--workspace=@windrust/wasm"])) {
    return;
  }
  runReleaseNpm("Packed WASM runtime smoke", ["run", "smoke:packed-wasm"]);
}

console.log(`windrust local release check${strict ? " (strict: required skips fail)" : ""}`);
if (strict) {
  const status = spawnSync("git", ["status", "--porcelain"], {
    cwd: repositoryRoot,
    encoding: "utf8"
  });
  if (status.status !== 0 || status.stdout.trim()) {
    console.error("FAIL strict release verification requires a clean Git checkout.");
    process.exit(1);
  }
}

const npmReady = runNpm("Clean npm install", ["ci", "--ignore-scripts", "--no-audit", "--no-fund"]);
run("Rust format", "cargo", ["fmt", "--all", "--", "--check"]);
run("Rust Clippy", "cargo", ["clippy", "--locked", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"]);
run("Rust workspace tests", "cargo", ["test", "--locked", "--workspace", "--all-features"]);
run("Malformed input property tests", "cargo", ["test", "--locked", "malformed", "--workspace", "--all-features"]);
run("Compiler conformance", "cargo", ["test", "--locked", "-p", "windrust-compiler", "--test", "conformance"]);
run("Stylesheet Rust tests", "cargo", ["test", "--locked", "-p", "windrust-stylesheet"]);
run("@apply conformance", "cargo", ["test", "--locked", "-p", "windrust-stylesheet", "--test", "apply_fixtures"]);
run("Rust benchmark", "cargo", ["bench", "--locked", "-p", "windrust-bench"]);
// The lenient local mode can inspect packages from a working tree. Strict releases
// verify the packaged sources under the same locked packaging command as CI.
run("Rust package artifacts", "cargo", [
  "package", "--locked", "--workspace",
  ...(strict ? [] : ["--allow-dirty", "--no-verify"])
]);
run("Rust dependency audit", "cargo", ["audit"], {
  when: () => commandAvailable("cargo-audit", ["--version"]) || commandAvailable("cargo", ["audit", "--version"]),
  skipReason: "cargo-audit is not installed"
});
run("Rust dependency and license policy", "cargo", ["deny", "--locked", "check"], {
  when: () => commandAvailable("cargo-deny", ["--version"]) || commandAvailable("cargo", ["deny", "--version"]),
  skipReason: "cargo-deny is not installed"
});

const msrvAvailable = commandAvailable("cargo", ["+1.88", "--version"]);
run("Rust 1.88 check", "cargo", ["+1.88", "check", "--locked", "--workspace", "--all-targets", "--all-features"], {
  when: () => msrvAvailable,
  skipReason: "Rust 1.88 toolchain is not installed"
});
run("Rust 1.88 tests", "cargo", ["+1.88", "test", "--locked", "--workspace", "--all-features"], {
  when: () => msrvAvailable,
  skipReason: "Rust 1.88 toolchain is not installed"
});

runJsTask("JavaScript lint", "lint");
runJsTask("JavaScript typecheck", "typecheck");
runJsTask("JavaScript build", "build");
runJsTask("JavaScript tests", "test", {
  when: () => commandAvailable("bun", ["--version"]),
  skipReason: "Bun is required for the workspace test suite"
});
runReleaseNpm("JavaScript dependency audit", ["audit", "--audit-level=moderate"]);
runReleaseNpm("JavaScript package-content validation", ["run", "validate:packages", "--", "--without-wasm", "--without-native-platforms"]);

const currentPlatform = currentPlatformLabel();
let currentPlatformEvidence = false;
if (currentPlatform) {
  const nativeBuild = runJsTask("Current-platform native build", "build:native");
  if (nativeBuild) {
    const nodeBuild = runWorkspaceScript("Current-platform Node adapter build", "build", "@windrust/node");
    runWorkspaceScript("Current-platform Bun adapter build", "build", "@windrust/bun");
    const nodeSmoke = runWorkspaceScript("Current-platform native Node smoke", "test:native", "@windrust/node");
    currentPlatformEvidence = nodeBuild && nodeSmoke;
    runReleaseNpm("Vite production smoke", ["run", "smoke:vite"]);
    runReleaseNpm("Packed Node clean-project smoke", ["run", "smoke:packed-node", "--", "--built-native"]);
    runReleaseNpm("Packed Bun clean-project smoke", ["run", "smoke:packed-bun", "--", "--built-native"], {
      when: () => commandAvailable("bun", ["--version"]),
      skipReason: "Bun is not installed"
    });
  }
} else {
  skip(
    "Current-platform native smoke",
    `${process.platform}/${process.arch} is not an advertised target`,
    { lenient: true }
  );
}

for (const [label, platform, arch] of [
  ["Linux x64 native smoke", "linux", "x64"],
  ["Windows x64 native smoke", "win32", "x64"],
  ["macOS ARM64 native smoke", "darwin", "arm64"],
  ["macOS x64 native smoke", "darwin", "x64"]
]) {
  if (platform === process.platform && arch === process.arch) {
    if (currentPlatformEvidence) {
      pass(`${label} (covered by current-platform native smoke)`);
    } else {
      skip(label, "current-platform native smoke did not complete");
    }
  } else {
    skip(label, `requires ${label.replace(" native smoke", "")}`, { lenient: true });
  }
}

runWasmGate();

if (commandAvailable("bun", ["--version"])) {
  const exampleDir = join(repositoryRoot, "examples", "bun");
  run("Bun example dependency install", "bun", ["install", "--cwd", exampleDir, "--frozen-lockfile"]);
  runJsTask("Bun example typecheck", "example-typecheck");
  runJsTask("Bun adapter tests", "test:bun");
  if (npmReady) {
    run("Bun fullstack example verify", "bun", [join(exampleDir, "src", "verify.ts")], { cwd: exampleDir });
    run("Bun fullstack production build", "bun", [join(exampleDir, "src", "production-build.ts")], { cwd: exampleDir });
  } else {
    skip("Bun fullstack example verify", "clean npm install failed");
    skip("Bun fullstack production build", "clean npm install failed");
  }
} else {
  skip("Bun adapter tests", "Bun is not installed");
  skip("Bun fullstack example verify", "Bun is not installed");
  skip("Bun fullstack production build", "Bun is not installed");
}

console.log("");
if (strict) {
  for (const result of results) {
    if (result.status === "SKIP" && !result.lenient) {
      result.status = "FAIL";
      failures += 1;
      console.error(`FAIL ${result.label} (required gate skipped in --strict mode: ${result.reason})`);
    }
  }
}
console.log(`RESULT: ${failures === 0 ? "local checks completed without failures" : `${failures} check(s) failed`}`);
if (results.some((result) => result.status === "SKIP")) {
  console.log("Skipped checks are not release evidence for the skipped surface.");
}
process.exitCode = failures === 0 ? 0 : 1;
