// Fetches webosbrew's SDL3 for webOS (the release the `sdl3` build links statically) into native/vendor/sdl3, checked
// against a pinned sha256. Usage: bun scripts/fetch-sdl3.ts   (does nothing when the pinned version is already there)
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const TAG = "release-3.4.16-webos.6";
export const ASSET = "SDL3-3.4.16-webos.6.tar.gz";
export const SHA256 = "f42e5c5e964b376161ca03349d580dd2cedf088c920a10263b5058b97bf25f5f";
const URL = `https://github.com/webosbrew/SDL-webOS/releases/download/${TAG}/${ASSET}`;

const root = resolve(import.meta.dir, "..");
const dir = join(root, "vendor/sdl3");
const stamp = join(dir, ".version");

if (existsSync(stamp) && readFileSync(stamp, "utf8").trim() === SHA256 && existsSync(join(dir, "lib/libSDL3.a"))) {
  console.log(`${dir}: ${TAG} already there`);
  process.exit(0);
}
const res = await fetch(URL);
if (!res.ok) throw new Error(`${URL}: HTTP ${res.status}`);
const data = new Uint8Array(await res.arrayBuffer());
const sha = new Bun.CryptoHasher("sha256").update(data).digest("hex");
if (sha !== SHA256) throw new Error(`${ASSET}: sha256 ${sha}, expected ${SHA256}`);
rmSync(dir, { recursive: true, force: true });
mkdirSync(dir, { recursive: true });
const tgz = join(dir, ASSET);
writeFileSync(tgz, data);
const r = Bun.spawnSync(["/usr/bin/tar", "-xzf", tgz, "-C", dir, "./include", "./lib/libSDL3.a"]);
if (r.exitCode !== 0) throw new Error(`tar: ${r.stderr.toString()}`);
rmSync(tgz);
writeFileSync(stamp, SHA256 + "\n");
console.log(`${dir}: ${TAG} (${sha})`);
