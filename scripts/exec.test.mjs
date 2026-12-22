import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

import { compactPath, expandArg, spawnEnv, tokenize } from "./lib/exec.mjs";
import { npmCommand } from "./lib/npm.mjs";

test("spawnEnv drops npm_package metadata and oversized values", () => {
  const env = spawnEnv({
    PATH: ["/usr/bin", "/usr/bin", "/opt/bin"].join(delimiter),
    HOME: "/home/dev",
    npm_package_dependencies_foo: "1.0.0",
    npm_config_cache: "/tmp/npm",
    npm_config_registry: "https://registry.npmjs.org/",
    BUN_DEBUG: "1",
    BUN_INSTALL: "/home/dev/.bun",
    HUGE: "x".repeat(20_000)
  });
  assert.equal(env.HOME, "/home/dev");
  assert.equal(env.BUN_INSTALL, "/home/dev/.bun");
  assert.equal(env.npm_config_registry, "https://registry.npmjs.org/");
  assert.equal(env.npm_package_dependencies_foo, undefined);
  assert.equal(env.npm_config_cache, undefined);
  assert.equal(env.BUN_DEBUG, undefined);
  assert.equal(env.HUGE, undefined);
  assert.equal(env.PATH.split(delimiter).filter((part) => part === "/usr/bin").length, 1);
});

test("spawnEnv preserves Windows toolchain search paths and original key spelling", () => {
  const toolchain = Array.from({ length: 70 }, (_, i) => `C:/tool-${i}`).concat("C:/rust/bin").join(";");
  for (const key of ["PATH", "Path"]) {
    const env = spawnEnv({ [key]: toolchain, npm_package_name: "example" }, "win32");
    assert.deepEqual(env, { [key]: toolchain });
  }
});

test("compactPath caps unique entries", () => {
  const parts = Array.from({ length: 80 }, (_, index) => `/p${index}`);
  const compacted = compactPath(parts.join(delimiter));
  assert.equal(compacted.split(delimiter).length, 64);
});

test("tokenize splits on whitespace", () => {
  assert.deepEqual(tokenize("  napi build --release  "), ["napi", "build", "--release"]);
});

test("npmCommand honours npm-cli.js and never runs Bun as npm", () => {
  assert.deepEqual(
    npmCommand({
      npmExecpath: "/usr/lib/node_modules/npm/bin/npm-cli.js",
      platform: "linux",
      node: "/usr/bin/node"
    }),
    ["/usr/bin/node", "/usr/lib/node_modules/npm/bin/npm-cli.js"]
  );
  assert.deepEqual(
    npmCommand({
      npmExecpath: "C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npm-cli.js",
      platform: "win32",
      node: "C:\\Program Files\\nodejs\\node.exe"
    }),
    [
      "C:\\Program Files\\nodejs\\node.exe",
      "C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npm-cli.js"
    ]
  );
  // `bun run` points npm_execpath at the Bun executable; the bundled npm next
  // to the real Node binary is used instead.
  assert.deepEqual(
    npmCommand({
      npmExecpath: "C:\\Users\\dev\\.bun\\bin\\bun.exe",
      platform: "win32",
      node: "C:\\Program Files\\nodejs\\node.exe"
    }),
    [
      "C:\\Program Files\\nodejs\\node.exe",
      "C:\\Program Files\\nodejs\\node_modules\\npm\\bin\\npm-cli.js"
    ]
  );
  // Direct `bun script.mjs` has no Node path; Bun resolves bare `npm` itself.
  // (`null` simulates an unset variable; explicit `undefined` would read the
  // real test-runner environment through the default parameter.)
  assert.deepEqual(
    npmCommand({ npmExecpath: null, platform: "win32", node: "node" }),
    ["npm"]
  );
  assert.deepEqual(
    npmCommand({ npmExecpath: null, platform: "linux", node: "/usr/bin/node" }),
    ["npm"]
  );
});

test("expandArg expands a directory glob without a shell", () => {
  const dir = join(tmpdir(), `windrust-glob-${process.pid}`);
  mkdirSync(join(dir, "test"), { recursive: true });
  writeFileSync(join(dir, "test", "index.test.mjs"), "");
  writeFileSync(join(dir, "test", "native.test.mjs"), "");
  writeFileSync(join(dir, "test", "skip.txt"), "");
  assert.deepEqual(expandArg(dir, "test/*.test.mjs"), [
    "test/index.test.mjs",
    "test/native.test.mjs"
  ]);
});

test("native build calls the N-API CLI with the bounded environment", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "windrust-native-env-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const preload = join(directory, "child.cjs");
  const output = join(directory, "spawn.json");
  writeFileSync(preload, `
    const { writeFileSync } = require("node:fs");
    const childProcess = require("node:child_process");
    const record = (file, args, options) => {
      const { npm_package_test_noise, CARGO_TARGET_DIR } = options.env ?? process.env;
      writeFileSync(process.env.TEST_SPAWN_LOG, JSON.stringify({ file, args, npm_package_test_noise, CARGO_TARGET_DIR }));
      return { status: 0 };
    };
    childProcess.spawnSync = record;
    childProcess.execFileSync = record;
    require("node:module").syncBuiltinESMExports();
  `);
  const result = spawnSync(process.execPath, [
    "--require", preload, fileURLToPath(new URL("./js-tasks.mjs", import.meta.url)),
    "build:native", "--target", "x86_64-unknown-linux-gnu", "--", "-j2"
  ], {
    encoding: "utf8",
    env: {
      ...process.env,
      TEST_SPAWN_LOG: output,
      npm_package_test_noise: "drop",
      CARGO_TARGET_DIR: directory
    }
  });
  assert.equal(result.status, 0, result.stderr);
  const command = JSON.parse(readFileSync(output, "utf8"));
  assert.match(command.args[0], /@napi-rs[\\/]cli[\\/]dist[\\/]cli.js$/);
  assert.deepEqual(command.args.slice(-5), ["--target", "x86_64-unknown-linux-gnu", "--", "--locked", "-j2"]);
  assert.equal(command.CARGO_TARGET_DIR, directory);
  assert.equal(command.npm_package_test_noise, undefined);
});
