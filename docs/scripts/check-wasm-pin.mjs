import { readFileSync } from "node:fs";

const repository = "https://github.com/RemakeLive/windrust";
const [latestTag] = process.argv.slice(2);
const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const lock = JSON.parse(readFileSync(new URL("../package-lock.json", import.meta.url), "utf8"));
const name = "@windrust/wasm";
const dependency = pkg.devDependencies?.[name];
const pin = /^https:\/\/github\.com\/RemakeLive\/windrust\/releases\/download\/v(\d+\.\d+\.\d+)\/windrust-wasm-\1\.tgz$/.exec(dependency ?? "");
if (!pin) throw new Error(`${name} must pin an official stable WindRust release tarball`);
const version = pin[1];
const artifact = lock.packages?.[`node_modules/${name}`];
if (lock.packages?.[""]?.devDependencies?.[name] !== dependency ||
    artifact?.version !== version || artifact?.resolved !== dependency || !artifact.integrity) {
  throw new Error(`Docs package-lock.json does not match ${name} v${version}; regenerate it before building.`);
}
if (latestTag && latestTag !== `v${version}`) {
  throw new Error(`Docs use WindRust v${version}, but ${latestTag} is the latest published stable release. Update package.json and package-lock.json to ${repository}/releases/tag/${latestTag}.`);
}
console.log(`Docs WASM tarball pin and lock agree on v${version}`);
