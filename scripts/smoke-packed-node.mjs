import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { npmCommand } from "./lib/npm.mjs";
import { packCurrentNativePlatform, requireInstalledNativePlatform } from "./lib/packed-native.mjs";

const npm = npmCommand();
const builtNative = process.argv.includes("--built-native");
const root = mkdtempSync(join(tmpdir(), "windrust-packed-smoke-"));
try {
  const platform = packCurrentNativePlatform(root, { builtNative });
  const napiTarball = pack("@windrust/napi");
  const nodeTarball = pack("@windrust/node");

  execFileSync(npm[0], [...npm.slice(1), "init", "-y"], {
    cwd: root,
    stdio: "ignore"
  });
  execFileSync(npm[0], [...npm.slice(1), "install", "--ignore-scripts", "--omit=optional", napiTarball, nodeTarball, platform.tarball], {
    cwd: root,
    stdio: "inherit"
  });
  requireInstalledNativePlatform(root, platform, { builtNative });
  const smoke = `
    import { createCompiler } from "@windrust/node";
    const compiler = createCompiler();
    compiler.updateSource("src/app.html", '<div class="flex p-4"></div>', "src/app.html");
    const result = compiler.build();
    if (!result.css.includes(".flex{display:flex;}") || !result.css.includes(".p-4{padding:1rem;}")) {
      throw new Error(\`packed compiler emitted unexpected CSS: \${result.css}\`);
    }
    const stylesheet = compiler.transformStylesheet(
      "src/app.css",
      ".button { @apply flex p-4; }",
      "src/app.css"
    );
    if (stylesheet.diagnostics.length !== 0 || stylesheet.css !== ".button{display:flex;padding:1rem;}") {
      throw new Error(\`packed stylesheet transform emitted unexpected CSS: \${stylesheet.css}\`);
    }
    console.log("packed Node smoke passed");
  `;
  execFileSync(process.execPath, ["--input-type=module", "-e", smoke], {
    cwd: root,
    stdio: "inherit"
  });
} finally {
  rmSync(root, { recursive: true, force: true });
}

function pack(workspace) {
  const output = execFileSync(npm[0], [...npm.slice(1), "pack", "--workspace", workspace, "--pack-destination", root], {
    encoding: "utf8"
  }).trim();
  return join(root, output.split(/\r?\n/).at(-1));
}
