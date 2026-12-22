import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { npmCommand } from "./lib/npm.mjs";

const repositoryRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const nativeRoot = "packages/windrust-napi";
const nativeName = "@windrust/napi";
const nativePlatforms = ["darwin-arm64", "darwin-x64", "linux-x64-gnu", "win32-x64-msvc"];
const packages = [
  { name: nativeName, cwd: nativeRoot, api: "index.d.ts", required: ["index.js"] },
  { name: "@windrust/node", cwd: "packages/windrust-node", api: "dist/index.d.ts" },
  { name: "@windrust/bun", cwd: "packages/windrust-bun", api: "dist/index.js" },
  { name: "@windrust/vite", cwd: "packages/windrust-vite", api: "dist/index.js" },
  {
    name: "@windrust/wasm",
    cwd: "packages/windrust-wasm",
    api: "dist/index.d.ts",
    required: ["dist/bindings/windrust_wasm.js", "dist/bindings/windrust_wasm_bg.wasm"]
  },
  ...nativePlatforms.map((platform) => ({
    name: `${nativeName}-${platform}`,
    cwd: `${nativeRoot}/npm/${platform}`,
    platform
  }))
];

const forbidden = /(^|\/)(?:test|tests|fixtures|node_modules|\.git)(\/|$)|(?:\.log|\.map)$/;

function manifest(cwd) {
  return JSON.parse(readFileSync(join(repositoryRoot, cwd, "package.json"), "utf8"));
}

export function packedFiles(output) {
  const value = JSON.parse(output);
  const results = Array.isArray(value)
    ? value
    : Array.isArray(value?.files)
      ? [value]
      : Object.values(value ?? {});
  const [result] = results;
  if (results.length !== 1 || !Array.isArray(result?.files)) {
    throw new Error("npm pack did not report its package files");
  }
  return result.files.map((entry) => ({
    ...entry,
    path: entry.path.replaceAll("\\", "/").replace(/^\.\//, "")
  }));
}

function requirePackedFile(name, files, path) {
  if (!files.some((entry) => entry.path === path && entry.size > 0)) {
    throw new Error(`${name} does not contain nonempty ${path}`);
  }
}

function expectedNativeBinary(root, platform) {
  return `${root.napi.binaryName}.${platform}.node`;
}

export function validateNativeLinks(root, platforms) {
  for (const { name, version } of platforms) {
    if (version !== root.version || root.optionalDependencies?.[name] !== root.version) {
      throw new Error(`${root.name} must declare ${name}@${root.version} as an optional dependency with the same platform package version. Run npm run prepare:release after assembling all native artifacts.`);
    }
  }
}

export function validateNativeBinary(root, metadata, platform, files) {
  const binary = expectedNativeBinary(root, platform);
  if (metadata.main !== binary || !metadata.files?.includes(binary)) {
    throw new Error(`${metadata.name} must declare ${binary} as its main file and include it in files`);
  }
  requirePackedFile(metadata.name, files, binary);
}

export function validateNativePrepack(root, platforms, hasBundledBinary) {
  if (platforms.some(({ name }) => root.optionalDependencies?.[name] !== undefined)) {
    validateNativeLinks(root, platforms);
    if (hasBundledBinary) throw new Error(`${root.name} release root must not contain native binaries`);
    return;
  }
  if (!hasBundledBinary) {
    throw new Error(`${root.name} has no native binary or assembled optional platform dependencies. Run npm run build:native for a local pack, or assemble all artifacts and run npm run prepare:release for a release pack.`);
  }
}

export function stripReleaseRootBinaries(directory, root, platforms) {
  validateNativeLinks(root, platforms.map(({ metadata }) => metadata));
  for (const { platform, metadata } of platforms) {
    const binary = expectedNativeBinary(root, platform);
    const stat = statSync(join(directory, "npm", platform, binary), { throwIfNoEntry: false });
    validateNativeBinary(root, metadata, platform, stat?.isFile() ? [{ path: binary, size: stat.size }] : []);
  }
  for (const { name } of readdirSync(directory, { withFileTypes: true })) {
    if (name.endsWith(".node")) rmSync(join(directory, name));
  }
}

function validatePackages(args) {
  const root = manifest(nativeRoot);
  const platforms = packages.filter(({ platform }) => platform);
  const platformManifests = platforms.map(({ cwd }) => manifest(cwd));
  if (args.includes("--strip-native-root")) {
    stripReleaseRootBinaries(join(repositoryRoot, nativeRoot), root,
      platforms.map(({ platform }, index) => ({ platform, metadata: platformManifests[index] })));
    return;
  }
  if (args.includes("--native-prepack")) {
    const hasBundledBinary = nativePlatforms.some((platform) => {
      const path = join(repositoryRoot, nativeRoot, expectedNativeBinary(root, platform));
      const stat = statSync(path, { throwIfNoEntry: false });
      return stat?.isFile() && stat.size > 0;
    });
    const isAssembled = platformManifests.some(({ name }) => root.optionalDependencies?.[name] !== undefined);
    const hasAnyRootBinary = isAssembled && readdirSync(join(repositoryRoot, nativeRoot))
      .some((name) => name.endsWith(".node"));
    validateNativePrepack(root, platformManifests, hasBundledBinary || hasAnyRootBinary);
    return;
  }

  const withoutWasm = args.includes("--without-wasm");
  const withoutNativePlatforms = args.includes("--without-native-platforms");
  if (!withoutNativePlatforms) {
    validateNativeLinks(root, platformManifests);
  }

  const npm = npmCommand();
  for (const { name, cwd, api, required, platform } of packages) {
    if (withoutWasm && name === "@windrust/wasm") {
      console.log("Skipping WASM package contents. The WASM build runs its own packed smoke test.");
      continue;
    }
    if (withoutNativePlatforms && platform) {
      continue;
    }
    const metadata = manifest(cwd);
    if (metadata.name !== name || metadata.license !== "MIT OR Apache-2.0") {
      throw new Error(`${name} must declare its package name and repository license`);
    }
    const output = execFileSync(npm[0], [
      ...npm.slice(1), "pack", "--dry-run", "--json", "--ignore-scripts"
    ], { encoding: "utf8", cwd: join(repositoryRoot, cwd) });
    const files = packedFiles(output);
    for (const entry of files) {
      if (forbidden.test(entry.path)) {
        throw new Error(`${name} contains forbidden package content: ${entry.path}`);
      }
    }
    requirePackedFile(name, files, "package.json");
    for (const path of required ?? []) {
      requirePackedFile(name, files, path);
    }
    if (!withoutNativePlatforms && name === nativeName && files.some(({ path }) => path.endsWith(".node"))) {
      throw new Error(`${name} release root must not contain native binaries`);
    }
    if (platform) {
      validateNativeBinary(root, metadata, platform, files);
    }
    if (api) {
      requirePackedFile(name, files, api);
      if (!readFileSync(join(repositoryRoot, cwd, api), "utf8").includes("transformStylesheet")) {
        throw new Error(`${name} does not contain the stylesheet transformation API`);
      }
    }
    console.log(`${name}: ${files.length} files`);
  }
  if (withoutNativePlatforms) {
    console.log("Skipped assembled native platform packages. Validate them after native artifact assembly.");
  }
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  validatePackages(process.argv.slice(2));
}
