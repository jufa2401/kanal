// bun test scripts/licenses.test.ts: the licence-compatibility rule and the notices' own check
import { expect, test } from "bun:test";
import { gplCompatible, pieces, variantText } from "./licenses.ts";

test("SPDX expressions: GPL-3.0-compatible or not", () => {
  for (const ok of ["MIT", "MIT OR Apache-2.0", "MIT/Apache-2.0", "Apache-2.0 WITH LLVM-exception", "Apache-2.0 AND ISC", "(MIT OR Apache-2.0) AND Unicode-3.0",
    "Apache-2.0 OR GPL-2.0-only", "MPL-2.0", "CDLA-Permissive-2.0", "Unlicense OR MIT", "Zlib OR Apache-2.0 OR MIT"]) expect(gplCompatible(ok)).toBe(true);
  for (const bad of ["GPL-2.0-only", "AGPL-3.0-only", "LGPL-2.1-only", "MIT AND GPL-2.0-only", "SSPL-1.0", "LicenseRef-Proprietary", "(MIT OR Apache-2.0) AND CC-BY-NC-4.0", "EUPL-1.2"]) expect(gplCompatible(bad)).toBe(false);
});

test("an Apache-2.0 file is printed as its terms once; a filled-in appendix is kept apart", () => {
  const terms = "Apache License\nVersion 2.0\n\nTERMS\n\nEND OF TERMS AND CONDITIONS\n";
  expect(pieces(terms + "\nAPPENDIX\n   Copyright [yyyy] [name of copyright owner]\n   Licensed under the Apache License").length).toBe(1);
  expect(pieces(terms + "\nCopyright 2020 Someone\n").length).toBe(2);
  expect(pieces("MIT License\n\nCopyright (c) 2020 A\n").length).toBe(1);
});

test("a hand-written part per variant: #if blocks, numbered headings, includes", () => {
  const text = "#if source\n## OpenH264\n\nbuilt in\n#endif\n#if cisco\n## Cisco's\n\n#include x.txt\n#endif\n#if !source\nno source\n#endif\n## Rust\n\nstd";
  const inc = (n: string) => `[${n}]\n`;
  expect(variantText(text, "source", inc)).toBe("1. OpenH264\n-----------\n\nbuilt in\n2. Rust\n-------\n\nstd");
  expect(variantText(text, "cisco", inc)).toBe("1. Cisco's\n----------\n\n[x.txt]\nno source\n2. Rust\n-------\n\nstd");
  expect(variantText(text, "none", inc)).toBe("no source\n1. Rust\n-------\n\nstd");
  expect(() => variantText("#if source\nx", "source", inc)).toThrow();
});

for (const app of ["tv", "tv-dist", "desktop", "desktop-dist"]) {
  test(`THIRD-PARTY-NOTICES-${app}.txt matches the dependency tree`, () => {
    const r = Bun.spawnSync(["bun", "scripts/licenses.ts", app, "--check"], { cwd: import.meta.dir + "/..", stdout: "pipe", stderr: "pipe" });
    expect(r.stderr.toString() + r.stdout.toString()).toContain("up to date");
    expect(r.exitCode).toBe(0);
  }, 120_000);
}
