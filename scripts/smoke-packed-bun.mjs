import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

import { npmCommand } from "./lib/npm.mjs";
import { packCurrentNativePlatform, requireInstalledNativePlatform } from "./lib/packed-native.mjs";

const npm = npmCommand();
const builtNative = process.argv.includes("--built-native");
const root = mkdtempSync(join(tmpdir(), "windrust-packed-bun-"));

try {
  const platform = packCurrentNativePlatform(root, { builtNative });
  const napiTarball = pack("@windrust/napi");
  const nodeTarball = pack("@windrust/node");
  const bunTarball = pack("@windrust/bun");

  execFileSync(npm[0], [...npm.slice(1), "init", "-y"], { cwd: root, stdio: "ignore" });
  execFileSync(
    npm[0],
    [...npm.slice(1), "install", "--ignore-scripts", "--omit=optional", napiTarball, nodeTarball, bunTarball, platform.tarball],
    { cwd: root, stdio: "inherit" }
  );

  requireInstalledNativePlatform(root, platform, { builtNative });
  writeFileSync(join(root, "entry.html"), '<link rel="stylesheet" href="./app.css"><link rel="stylesheet" href="windrust"><main class="flex p-4"></main><template shadowrootmode="open"><section class="bg-indigo-600"></section></template>\n');
  writeFileSync(join(root, "app.css"), '.button { @apply flex p-4; }\n');
  writeFileSync(
    join(root, "smoke.ts"),
    `import "./app.css";
import { windrust } from "@windrust/bun";
const result = await Bun.build({
  entrypoints: ["entry.html"],
  outdir: "dist",
  target: "browser",
  plugins: [windrust()]
});
if (!result.success) throw new Error(JSON.stringify(result.logs));
const outputs = await Promise.all(result.outputs.map((output) => output.text()));
const css = outputs.join("\\n");
if (!css.includes(".flex") || !css.includes(".p-4") || !css.includes(".button") || !css.includes(".bg-indigo-600")) throw new Error(css);
console.log("packed Bun smoke passed");
`
  );
  execFileSync("bun", ["run", "smoke.ts"], { cwd: root, stdio: "inherit" });
} finally {
  rmSync(root, { recursive: true, force: true });
}

function pack(workspace) {
  const output = execFileSync(npm[0], [...npm.slice(1), "pack", "--workspace", workspace, "--pack-destination", root], {
    encoding: "utf8"
  }).trim();
  return join(root, output.split(/\r?\n/).at(-1));
}
