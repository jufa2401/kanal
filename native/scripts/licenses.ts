// Third-party licence inventory and notices for the two shipped apps, from the crates each binary is built from.
//
//   bun scripts/licenses.ts tv --write             regenerate ../THIRD-PARTY-NOTICES-tv.txt      (the TV app, armv7)
//   bun scripts/licenses.ts desktop --write        regenerate ../THIRD-PARTY-NOTICES-desktop.txt (macOS, Linux and Windows)
//   bun scripts/licenses.ts tv-dist --write        ... -tv-dist.txt: the TV app's distribution build (no H.264 decoder)
//   bun scripts/licenses.ts desktop-dist --write   ... -desktop-dist.txt: the desktop distribution build (Cisco's OpenH264)
//   bun scripts/licenses.ts all --write|--check    every variant
//   bun scripts/licenses.ts <app> --check     fail when the committed file is stale or a licence is not GPL-3.0-compatible
//   bun scripts/licenses.ts <app> --list      print the inventory (crate, version, SPDX expression)
//   bun scripts/licenses.ts fetch-missing     fetch the licence files of crates that ship none (licenses/upstream/)
//
// The crate set is `cargo tree -e normal` for the shipped targets (build scripts, dev-dependencies and proc-macros are
// not in the binaries, so they are left out). Each crate's licence and NOTICE files come from its package in
// ~/.cargo/registry; crates whose package ships none use licenses/upstream/<owner>__<repo>/ (fetch-missing). The
// non-crate parts (OpenH264, SDL3, the C++ runtime) are in licenses/components-<app>.txt (hand-written) and
// licenses/sdl3-bundled.txt (scripts/sdl3-notices.ts). Needs cargo (no compiling: cargo tree and cargo metadata only).
//
// Each app has a local and a distribution variant, which differ in the scrub preview's H.264 decoder (docs/h264-variants.md):
// the cargo features its tree is read with, and the hand-written parts. In header-<app>.txt and components-<app>.txt a
// block between "#if <variants>" and "#endif" (variants: source, cisco, none; comma-separated, "!" negates) is kept for
// the matching variants only, a "## Title" line becomes the next numbered heading ("3. Title" with its rule), and
// "#include <file>" inserts licenses/<file> as it is (Cisco's binary licence).
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";

const root = resolve(import.meta.dir, "..");
const repo = resolve(root, "..");
type H264 = "source" | "cisco" | "none";
interface AppSpec { dir: string; targets: string[]; root: string; out: string; base: "tv" | "desktop"; features: string[]; h264: H264 }
const tvTargets = ["armv7-unknown-linux-gnueabi"], deskTargets = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"];
const apps: Record<"tv" | "tv-dist" | "desktop" | "desktop-dist", AppSpec> = {
  tv: { dir: root, targets: tvTargets, root: "kanal-tv", out: "THIRD-PARTY-NOTICES-tv.txt", base: "tv", features: [], h264: "source" },
  // bun scripts/package.ts --dist: no H.264 decoder (Cisco's ARM Linux library needs glibc 2.34, webOS 5 has 2.28)
  "tv-dist": { dir: root, targets: tvTargets, root: "kanal-tv", out: "THIRD-PARTY-NOTICES-tv-dist.txt", base: "tv", features: ["--no-default-features", "--features", "sdl3"], h264: "none" },
  desktop: { dir: join(repo, "desktop"), targets: deskTargets, root: "kanal", out: "THIRD-PARTY-NOTICES-desktop.txt", base: "desktop", features: [], h264: "source" },
  // desktop/scripts/remote-build.sh --dist + bundle.sh --dist: Cisco's OpenH264, downloaded by the user at run time
  "desktop-dist": { dir: join(repo, "desktop"), targets: deskTargets, root: "kanal", out: "THIRD-PARTY-NOTICES-desktop-dist.txt", base: "desktop", features: ["--no-default-features", "--features", "h264-cisco"], h264: "cisco" },
};
type App = keyof typeof apps;

/** A hand-written part for one variant: its "#if" blocks resolved, its "## Title" headings numbered */
export function variantText(text: string, h264: H264, include: (name: string) => string = (n) => readFileSync(join(root, "licenses", n), "utf8")): string {
  const out: string[] = [];
  const keep: boolean[] = [];
  let n = 0;
  for (const line of text.split("\n")) {
    const m = /^#if\s+(.+)$/.exec(line);
    if (m) {
      const names = m[1].split(",").map((x) => x.trim());
      keep.push(names.some((x) => (x.startsWith("!") ? x.slice(1) !== h264 : x === h264)));
      continue;
    }
    if (/^#endif\s*$/.test(line)) { if (!keep.length) throw new Error("#endif without #if"); keep.pop(); continue; }
    if (keep.some((k) => !k)) continue;
    const inc = /^#include\s+(\S+)\s*$/.exec(line);
    if (inc) { out.push(include(inc[1]).trimEnd()); continue; }
    const h = /^## (.+)$/.exec(line);
    if (h) { const title = `${++n}. ${h[1]}`; out.push(title, "-".repeat(title.length)); continue; }
    out.push(line);
  }
  if (keep.length) throw new Error("#if without #endif");
  return out.join("\n").replace(/\n{3,}/g, "\n\n\n");
}

interface Pkg { name: string; version: string; license: string | null; repository: string | null; manifest_path: string; source: string | null }
const cargoEnv = { ...process.env, PATH: `${process.env.HOME}/.cargo/bin:${process.env.HOME}/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/bin:${process.env.PATH}` };

function sh(cmd: string[], cwd: string): string {
  const r = Bun.spawnSync(cmd, { cwd, env: cargoEnv, stdout: "pipe", stderr: "pipe", maxBuffer: 256 * 1024 * 1024 });
  if (r.exitCode !== 0) throw new Error(`${cmd.join(" ")} (in ${cwd}): ${r.stderr.toString()}`);
  return r.stdout.toString();
}

/** The crates (name@version -> package) the app's binary is built from, over all its shipped targets */
function inventory(app: App): Map<string, Pkg> {
  const a = apps[app];
  const keys = new Set<string>();
  for (const target of a.targets) {
    const tree = sh(["cargo", "tree", "--locked", "-p", a.root, ...a.features, "-e", "normal", "--target", target, "--prefix", "depth", "--no-dedupe", "-f", "{p}"], a.dir);
    // a proc-macro runs in the compiler: it and everything only it needs is not in the binary
    let skipFrom = Infinity;
    for (const line of tree.split("\n")) {
      const m = /^(\d+)(\S+) v(\S+)(.*)$/.exec(line);
      if (!m) continue;
      const depth = Number(m[1]);
      if (depth > skipFrom) continue;
      skipFrom = Infinity;
      if (m[4].includes("(proc-macro)")) { skipFrom = depth; continue; }
      if (/\(\//.test(m[4])) continue; // our own (path) crates
      keys.add(`${m[2]}@${m[3]}`);
    }
  }
  const all = new Map<string, Pkg>();
  for (const target of a.targets) {
    const meta = JSON.parse(sh(["cargo", "metadata", "--format-version", "1", "--locked", ...a.features, "--filter-platform", target], a.dir)) as { packages: Pkg[] };
    for (const p of meta.packages) all.set(`${p.name}@${p.version}`, p);
  }
  const out = new Map<string, Pkg>();
  for (const k of [...keys].sort()) {
    const p = all.get(k);
    if (!p) throw new Error(`${k}: in cargo tree but not in cargo metadata`);
    out.set(k, p);
  }
  return out;
}

// --- licence compatibility with GPL-3.0-only ---
// Every SPDX id below may be combined into a GPL-3.0 work (permissive licences, Apache-2.0 (GPLv3-compatible, not GPLv2),
// MPL-2.0 (section 3.3, used unmodified), CDLA-Permissive-2.0 (data), GPL-3.0 itself).
// bzip2-1.0.6: bzip2's own BSD-style licence (libbz2-rs-sys, the desktop distribution build's .bz2 unpacker).
const compatible = new Set(["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "Unlicense", "CC0-1.0", "0BSD", "BSL-1.0", "bzip2-1.0.6",
  "MPL-2.0", "CDLA-Permissive-2.0", "GPL-3.0-only", "GPL-3.0-or-later", "LLVM-exception"]);
/** Whether an SPDX expression (OR, AND, WITH, parentheses; legacy "/" = OR) can be satisfied with compatible licences only */
export function gplCompatible(expr: string): boolean {
  const tokens = expr.replace(/\(/g, " ( ").replace(/\)/g, " ) ").replace(/\//g, " OR ").split(/\s+/).filter(Boolean);
  let i = 0;
  const primary = (): boolean => {
    const t = tokens[i++];
    if (t === "(") { const v = orExpr(); i++; return v; }
    let ok = compatible.has(t);
    if (tokens[i] === "WITH") { i++; ok = ok && (tokens[i] === "LLVM-exception" || compatible.has(tokens[i])); i++; }
    return ok;
  };
  const andExpr = (): boolean => { let v = primary(); while (tokens[i] === "AND") { i++; v = primary() && v; } return v; };
  const orExpr = (): boolean => { let v = andExpr(); while (tokens[i] === "OR") { i++; v = andExpr() || v; } return v; };
  return orExpr();
}

// --- licence texts ---
const licenceFile = /^(licen[sc]es?|copying|unlicen[sc]e|notice|copyright)([-_. ].*)?$/i;
const skipExt = /\.(rs|toml|json|png|svg|csv|py|sh|c|h)$/i;
const skipDir = /^(tests?|benches|examples?|node_modules|target|\.git|fuzz|testdata|test-data|assets|docs?)$/i;
/** Licence-like files of a package: at its top, and in sub-directories up to three deep (ring's third_party/fiat, openh264-sys2's upstream/) */
function filesIn(dir: string, rel = "", depth = 0): [string, string][] {
  const out: [string, string][] = [];
  if (!existsSync(dir)) return out;
  for (const f of readdirSync(dir).sort()) {
    const p = join(dir, f);
    const name = rel ? `${rel}/${f}` : f;
    if (statSync(p).isDirectory()) {
      if (depth < 3 && !skipDir.test(f)) out.push(...filesIn(p, name, depth + 1));
    } else if (licenceFile.test(f) && !skipExt.test(f) && statSync(p).size < 200_000) {
      out.push([name, readFileSync(p, "utf8")]);
    }
  }
  return out;
}
// Crates whose Cargo.toml names no (or a gone) repository
const repoOverride: Record<string, string> = { "zune-inflate": "https://github.com/etemesi254/zune-image" };
const repoUrl = (p: Pkg): string | null => repoOverride[p.name] ?? p.repository;
const repoParts = (url: string | null): { host: string; owner: string; name: string } | null => {
  const m = url && /(github\.com|gitlab\.redox-os\.org)\/(.+?)\/([^/#?]+)/.exec(url);
  return m ? { host: m[1], owner: m[2].replace(/\//g, "_"), name: m[3].replace(/\.git$/, "") } : null;
};
const repoKey = (p: Pkg): string | null => { const r = repoParts(repoUrl(p)); return r ? `${r.owner}__${r.name}` : null; };
const norm = (t: string): string => t.replace(/\r\n/g, "\n").replace(/[ \t]+$/gm, "").trim();
/**
 * The texts to print for one licence file. The Apache-2.0 terms are the same in every crate (up to whitespace), so they
 * are printed once; what follows them (the appendix, "how to apply") is boilerplate unless a crate filled in its copyright
 * holder, which is then kept as a text of its own.
 */
export function pieces(t: string): string[] {
  const n = norm(t);
  const end = /END OF TERMS AND CONDITIONS/.exec(n);
  if (!end || !/Apache License/i.test(n.slice(0, 200))) return [n];
  const cut = n.indexOf("\n", end.index);
  const terms = n.slice(0, cut < 0 ? n.length : cut).trim();
  const tail = (cut < 0 ? "" : n.slice(cut)).trim();
  // the appendix's own "Copyright [yyyy] [name of copyright owner]" line is a placeholder; any other copyright line is real
  const real = tail.split("\n").filter((l) => /copyright|licensed under/i.test(l) && !/\[(yyyy|name of copyright owner)\]|Copyright \{yyyy\}|replaced with your own|enclosed in the appropriate|identifying information|^\s*"?Licensed under|license notice/i.test(l));
  return real.length ? [terms, tail] : [terms];
}

/** The licence files of one crate: its package's own, or those fetched from its repository */
function textsOf(p: Pkg): { files: [string, string][]; from: "package" | "upstream" | "none" } {
  const own = filesIn(dirname(p.manifest_path));
  if (own.length) return { files: own, from: "package" };
  const key = repoKey(p);
  const up = key ? filesIn(join(root, "licenses/upstream", key)).filter(([n]) => n !== "SOURCES.txt") : [];
  return up.length ? { files: up, from: "upstream" } : { files: [], from: "none" };
}

function titleOf(text: string): string {
  const t = text.trimStart();
  if (/^\s*Apache License\s+Version 2\.0/i.test(t)) return "Apache License, Version 2.0";
  if (/^MIT License/i.test(t) || /Permission is hereby granted, free of charge/i.test(t)) return "MIT licence";
  if (/Mozilla Public License,? (Version|v\.) 2\.0/i.test(t)) return "Mozilla Public License 2.0";
  if (/Redistribution and use in source and binary forms/i.test(t)) return "BSD-style licence";
  if (/Permission to use, copy, modify, and\/or distribute this software for any purpose/i.test(t)) return "ISC licence";
  if (/This is free and unencumbered software released into the public domain/i.test(t)) return "The Unlicense";
  if (/Boost Software License/i.test(t)) return "Boost Software License 1.0";
  if (/zlib License|This software is provided 'as-is'/i.test(t)) return "zlib licence";
  if (/UNICODE LICENSE|Unicode License/i.test(t)) return "Unicode licence";
  if (/Creative Commons|CC0/i.test(t)) return "CC0 1.0";
  return t.split("\n")[0].slice(0, 70);
}

function render(app: App): { text: string; problems: string[] } {
  const a = apps[app];
  const crates = inventory(app);
  const problems: string[] = [];
  const groups = new Map<string, { text: string; users: Set<string> }>();
  const rows: string[] = [];
  for (const [key, p] of crates) {
    const spdx = p.license ?? "(none declared)";
    if (!p.license || !gplCompatible(p.license)) problems.push(`${key}: licence "${spdx}" is not on the GPL-3.0-compatible list`);
    const { files, from } = textsOf(p);
    if (!files.length) problems.push(`${key}: no licence text in its package or licenses/upstream/ (bun scripts/licenses.ts fetch-missing)`);
    const ids: string[] = [];
    for (const [, t] of files) {
      for (const n of pieces(t)) {
        const h = new Bun.CryptoHasher("sha256").update(n.replace(/\s+/g, " ")).digest("hex").slice(0, 12);
        if (!groups.has(h)) groups.set(h, { text: n, users: new Set() });
        groups.get(h)!.users.add(`${p.name} ${p.version}`);
        ids.push(h);
      }
    }
    rows.push(`${p.name} ${p.version}  ${spdx}${from === "upstream" ? "  (licence text from its repository)" : ""}`);
  }
  // numbered texts, most used first
  const ordered = [...groups.entries()].sort((x, y) => y[1].users.size - x[1].users.size || [...x[1].users][0].localeCompare([...y[1].users][0]) || x[0].localeCompare(y[0]));
  const number = new Map(ordered.map(([h], i) => [h, i + 1]));
  const components = variantText(readFileSync(join(root, `licenses/components-${a.base}.txt`), "utf8"), a.h264).trimEnd();
  const sdl3 = a.base === "tv" ? "\n\n" + readFileSync(join(root, "licenses/sdl3-bundled.txt"), "utf8").trimEnd() : "";
  const rule = "=".repeat(78);
  const parts = [
    variantText(readFileSync(join(root, `licenses/header-${a.base}.txt`), "utf8"), a.h264).trimEnd(),
    `${rule}\nPart 1: components that are not Rust crates\n${rule}\n\n${components}${sdl3}`,
    `${rule}\nPart 2: Rust crates (${crates.size}) compiled into the ${a.base === "tv" ? "TV app" : "desktop app"}\n${rule}\n\n` +
      `Crate, version and the licence its authors declare (an SPDX expression: "A OR B" lets the user pick one). The\n` +
      `licence texts, with the copyright lines each crate's authors ship, are in part 3. Generated by native/scripts/licenses.ts.\n\n` + rows.join("\n"),
    `${rule}\nPart 3: licence texts\n${rule}\n\n` + ordered.map(([h, g]) => {
      const users = [...g.users].sort();
      return `[${number.get(h)}] ${titleOf(g.text)}\nUsed by: ${users.join(", ")}\n${"-".repeat(78)}\n${g.text}\n`;
    }).join("\n\n"),
  ];
  return { text: parts.join("\n\n") + "\n", problems };
}

/** fetch-missing: the licence files of crates whose package ships none, from the root of their GitHub repository */
async function fetchMissing(): Promise<void> {
  const names = ["LICENSE", "LICENSE.md", "LICENSE.txt", "LICENSE-MIT", "LICENSE-MIT.md", "LICENSE-APACHE", "LICENSE-APACHE.md", "LICENSE-ZLIB", "LICENSE-ZLIB.md", "LICENCE", "COPYING", "UNLICENSE", "LICENSE-BSD", "LICENSE-2.0.txt"];
  const want = new Map<string, Pkg>();
  for (const app of Object.keys(apps) as App[]) for (const p of inventory(app).values()) if (!filesIn(dirname(p.manifest_path)).length) want.set(repoKey(p) ?? `${p.name}@${p.version}`, p);
  for (const [key, p] of want) {
    const dir = join(root, "licenses/upstream", key);
    if (filesIn(dir).length) continue;
    const r = repoParts(repoUrl(p));
    if (!r) { console.log(`${p.name}: no repository (${p.repository}); add its licence text to licenses/upstream/${key}/ by hand`); continue; }
    const raw = (n: string): string => r.host === "github.com" ? `https://raw.githubusercontent.com/${r.owner}/${r.name}/HEAD/${n}` : `https://${r.host}/${r.owner.replace(/_/g, "/")}/${r.name}/-/raw/HEAD/${n}`;
    const sources: string[] = [];
    mkdirSync(dir, { recursive: true });
    for (const n of names.flatMap((x) => [x, `${x}.txt`])) {
      const url = raw(n);
      const res = await fetch(url);
      if (!res.ok) continue;
      writeFileSync(join(dir, n), await res.text());
      sources.push(`${n}  ${url}`);
    }
    if (sources.length) { writeFileSync(join(dir, "SOURCES.txt"), `Fetched by scripts/licenses.ts fetch-missing for ${p.name} ${p.version}:\n${sources.join("\n")}\n`); console.log(`${key}: ${sources.map((s) => s.split(" ")[0]).join(", ")}`); }
    else console.log(`${key}: NOTHING found at the repository root (${p.repository}); add the text by hand`);
  }
}

async function main(): Promise<void> {
  const [mode, flag] = process.argv.slice(2);
  if (mode === "fetch-missing") { await fetchMissing(); process.exit(0); }
  if (mode === "all" && (flag === "--write" || flag === "--check")) {
    let failed = 0;
    for (const app of Object.keys(apps)) {
      const r = Bun.spawnSync(["bun", import.meta.path, app, flag], { stdout: "inherit", stderr: "inherit" });
      if (r.exitCode !== 0) failed++;
    }
    process.exit(failed ? 1 : 0);
  }
  if (!(mode in apps)) { console.error("usage: bun scripts/licenses.ts <tv|tv-dist|desktop|desktop-dist|all> --write|--check|--list  |  fetch-missing"); process.exit(2); }
  const app = mode as App;
  const outPath = join(repo, apps[app].out);
  if (flag === "--list") {
    for (const [, p] of inventory(app)) console.log(`${p.name} ${p.version}  ${p.license}`);
    process.exit(0);
  }
  const { text, problems } = render(app);
  if (problems.length) { console.error(`licenses (${app}):\n  ` + problems.join("\n  ")); process.exit(1); }
  if (flag === "--write") {
    writeFileSync(outPath, text);
    console.log(`${apps[app].out}: ${(text.length / 1024).toFixed(0)} KB`);
  } else if (flag === "--check") {
    const have = existsSync(outPath) ? readFileSync(outPath, "utf8") : "";
    if (have !== text) {
      const rowsOf = (t: string): Set<string> => new Set(t.split("\n").filter((l) => /^\S+ \d\S*  \S/.test(l)));
      const [h, w] = [rowsOf(have), rowsOf(text)];
      const added = [...w].filter((r) => !h.has(r)), removed = [...h].filter((r) => !w.has(r));
      console.error(`${apps[app].out} is stale (run: bun scripts/licenses.ts ${app} --write in native/).` +
        (added.length || removed.length ? `\n  new: ${added.join("; ") || "-"}\n  gone: ${removed.join("; ") || "-"}` : "\n  (same crates, different texts or headers)"));
      process.exit(1);
    }
    console.log(`${apps[app].out}: up to date`);
  } else {
    console.error("usage: bun scripts/licenses.ts <tv|tv-dist|desktop|desktop-dist|all> --write|--check|--list");
    process.exit(2);
  }
}
if (import.meta.main) await main();
