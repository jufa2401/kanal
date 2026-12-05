// Writes native/licenses/sdl3-bundled.txt: the licence notices of the third-party code that webosbrew's SDL3 for webOS
// (the libSDL3.a the TV app links statically) carries inside it, read from the SDL-webOS source at the same pinned tag
// scripts/fetch-sdl3.ts downloads. Run it again when that tag changes:  bun scripts/sdl3-notices.ts
// Which parts end up in libSDL3.a was read from `llvm-ar t libSDL3.a` of the pinned release (libm/, SDL_malloc,
// SDL_stb (stb_image, miniz), yuv_rgb, imKStoUCS, SDL_hidapi, the generated Wayland protocol code).
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
// fetch-sdl3.ts downloads on import, so its pin is read as text
const TAG = /export const TAG = "([^"]+)"/.exec(readFileSync(join(root, "scripts/fetch-sdl3.ts"), "utf8"))![1];
const base = `https://raw.githubusercontent.com/webosbrew/SDL-webOS/${TAG}/`;
const api = `https://api.github.com/repos/webosbrew/SDL-webOS/contents/`;

async function get(path: string): Promise<string> {
  const res = await fetch(base + path);
  if (!res.ok) throw new Error(`${base + path}: HTTP ${res.status}`);
  return await res.text();
}
async function list(dir: string): Promise<string[]> {
  const res = await fetch(`${api}${dir}?ref=${TAG}`, { headers: process.env.GITHUB_TOKEN ? { authorization: `Bearer ${process.env.GITHUB_TOKEN}` } : {} });
  if (!res.ok) throw new Error(`${dir}: HTTP ${res.status}`);
  return ((await res.json()) as { name: string }[]).map((e) => e.name);
}
const indent = (t: string): string => t.trim().split("\n").map((l) => (l.trim() ? "  " + l.trimEnd() : "")).join("\n");
const unxml = (s: string): string => s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
/** The first block comment of a source file that contains `needle`, without its comment markers */
function comment(src: string, needle: string): string {
  for (const m of src.matchAll(/\/\*([\s\S]*?)\*\//g)) {
    if (m[1].includes(needle)) return m[1].split("\n").map((l) => l.replace(/^\s*\* ?/, "")).join("\n").replace(/^=+$/gm, "").trim();
  }
  throw new Error(`no comment with "${needle}"`);
}

const sections: string[] = [];
const add = (title: string, intro: string, text: string): void => {
  sections.push(`${title}\n${"-".repeat(title.length)}\n\n${intro}\n\n${indent(text)}\n`);
};

add("SDL3 itself (zlib licence)", "The library: src/, include/ (all of SDL except the parts below).", await get("LICENSE.txt"));
add("SDL's libm (src/libm)", "SDL's own copy of the FreeBSD msun maths functions (e_*.c, k_*.c, s_*.c).", comment(await get("src/libm/e_atan2.c"), "Sun Microsystems"));
add("stb_image (src/video/stb_image.h)", "Sean Barrett's image decoder, used by SDL_stb.c (public domain or MIT, at the user's choice; the MIT text):",
  (await get("src/video/stb_image.h")).split("ALTERNATIVE A - MIT License")[1].split("ALTERNATIVE B")[0].replace(/^-+$/gm, ""));
add("yuv_rgb (src/video/yuv2rgb)", "Adrien Descamps' YUV to RGB conversion (BSD-3-Clause):", await get("src/video/yuv2rgb/LICENSE"));
add("HIDAPI (src/hidapi)", "Signal 11 Software's HID library, used by SDL's HIDAPI joystick drivers (BSD-style licence chosen):", await get("src/hidapi/LICENSE-bsd.txt"));
add("X11 keysym table (src/events/imKStoUCS.c)", "Keysym to Unicode conversion from the X Window System:", comment(await get("src/events/imKStoUCS.c"), "Permission is hereby granted"));
add("Public domain parts", "src/video/miniz.h is Rich Geldreich's miniz 1.15 (deflate, used by SDL_stb.c to write PNG; Unlicense, public domain); src/stdlib/SDL_malloc.c contains Doug Lea's malloc (dlmalloc 2.8, released to the public domain, CC0); src/stdlib/SDL_murmur3.c is the public domain MurmurHash3 by Austin Appleby. No licence text applies.", "(public domain)");

// The Wayland protocol code (generated C from the .xml files in wayland-protocols/), grouped by identical licence text
const groups = new Map<string, { holders: Set<string>; files: string[] }>();
for (const f of (await list("wayland-protocols")).filter((n) => n.endsWith(".xml")).sort()) {
  const m = /<copyright>([\s\S]*?)<\/copyright>/.exec(await get(`wayland-protocols/${f}`));
  if (!m) continue;
  const lines = unxml(m[1]).trim().split("\n").map((l) => l.trim());
  const holders = lines.filter((l) => /^copyright/i.test(l));
  const body = lines.filter((l) => !/^copyright/i.test(l)).join("\n").trim();
  const g = groups.get(body) ?? { holders: new Set(), files: [] };
  holders.forEach((h) => g.holders.add(h));
  g.files.push(f.replace(/\.xml$/, ""));
  groups.set(body, g);
}
let n = 0;
for (const [body, g] of [...groups].sort((a, b) => b[1].files.length - a[1].files.length)) {
  n++;
  add(`Wayland protocols, licence text ${n} of ${groups.size}`, `Protocols: ${g.files.join(", ")}.`, [...g.holders].join("\n") + "\n\n" + body);
}
const webos = (await list("wayland-protocols/webos")).filter((f) => f.endsWith(".xml")).map((f) => f.replace(/\.xml$/, ""));
add("webOS Wayland protocols", `The descriptions of LG's webOS compositor extensions (${webos.join(", ")}; wayland-protocols/webos) carry no copyright or licence notice in the SDL-webOS source.`, "(none stated)");

const header = `Simple DirectMedia Layer 3 for webOS: third-party notices
==========================================================

The TV app links webosbrew's SDL3 for webOS (https://github.com/webosbrew/SDL-webOS, tag ${TAG}) statically. SDL itself is
under the zlib licence; the parts of libSDL3.a below come from other authors. Generated by native/scripts/sdl3-notices.ts
from that tag's source; do not edit by hand.

`;
mkdirSync(join(root, "licenses"), { recursive: true });
writeFileSync(join(root, "licenses/sdl3-bundled.txt"), header + sections.join("\n\n") + "\n");
console.log(`licenses/sdl3-bundled.txt: ${sections.length} sections (${TAG})`);
