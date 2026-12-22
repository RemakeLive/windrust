import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { validateNativeBinary, packedFiles } from "../validate-package-content.mjs";
import { npmCommand } from "./npm.mjs";

const nativeRoot = fileURLToPath(new URL("../../packages/windrust-napi/", import.meta.url));
const targets = {
  "darwin:arm64": "darwin-arm64",
  "darwin:x64": "darwin-x64",
  "linux:x64": "linux-x64-gnu",
  "win32:x64": "win32-x64-msvc"
};

export function packCurrentNativePlatform(destination, { builtNative = false, platform = process.platform, arch = process.arch } = {}) {
  const target = targets[`${platform}:${arch}`];
  if (!target) {
    throw new Error(`Packed native smoke does not support ${platform}/${arch}`);
  }

  const platformDirectory = join(nativeRoot, "npm", target);
  const root = JSON.parse(readFileSync(join(nativeRoot, "package.json"), "utf8"));
  const metadata = JSON.parse(readFileSync(join(platformDirectory, "package.json"), "utf8"));
  const binary = `${root.napi.binaryName}.${target}.node`;
  const directory = builtNative ? join(destination, "platform") : platformDirectory;
  const source = join(builtNative ? nativeRoot : platformDirectory, binary);
  const stat = statSync(source, { throwIfNoEntry: false });
  if (!stat?.isFile() || stat.size === 0) {
    throw new Error(`Missing nonempty ${source}. Build this platform or assemble its release artifact before smoke testing.`);
  }
  if (builtNative) {
    mkdirSync(directory);
    copyFileSync(join(platformDirectory, "package.json"), join(directory, "package.json"));
    copyFileSync(join(platformDirectory, "README.md"), join(directory, "README.md"));
    copyFileSync(source, join(directory, binary));
  }

  const [npm, ...prefix] = npmCommand();
  const output = execFileSync(npm, [...prefix, "pack", "--json", "--ignore-scripts", "--pack-destination", destination], {
    cwd: directory,
    encoding: "utf8"
  });
  const files = packedFiles(output);
  validateNativeBinary(root, metadata, target, files);
  if (files.filter(({ path }) => path.endsWith(".node")).length !== 1) {
    throw new Error(`${metadata.name} must contain exactly one native binary`);
  }
  const tarball = join(destination, `${metadata.name.slice(1).replace("/", "-")}-${metadata.version}.tgz`);
  if (!statSync(tarball, { throwIfNoEntry: false })?.isFile()) {
    throw new Error(`${metadata.name} did not produce a tarball`);
  }
  return { tarball, binary, packageName: metadata.name };
}

export function requireInstalledNativePlatform(project, { packageName, binary }, { builtNative = false } = {}) {
  const binding = join(project, "node_modules", packageName, binary);
  const stat = statSync(binding, { throwIfNoEntry: false });
  if (!stat?.isFile() || stat.size === 0) {
    throw new Error(`${packageName} did not install ${binary}`);
  }
  // Exercise the separately packed platform addon through the published loader.
  const root = join(project, "node_modules", "@windrust", "napi");
  const bundled = readdirSync(root).filter((name) => name.endsWith(".node"));
  if (bundled.length && !builtNative) {
    throw new Error("@windrust/napi release root must not contain native binaries");
  }
  for (const name of bundled) rmSync(join(root, name), { force: true });
}
