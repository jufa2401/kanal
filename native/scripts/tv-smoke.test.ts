// Tests of tv-smoke's step and assert logic against a fake `tv` CLI (fake-tv.ts). Nothing here touches a TV: every run
// gets a FakeTv, or a TV_BIN pointing at fake-tv.ts / a path that does not exist.
import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readdirSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { FakeTv, initialState, type FakeOpts } from "./fake-tv";
import {
  APP_ID, buildPlan, classify, defaultOutDir, describeAction, describePlan, evaluate, KEYS, keyExpects,
  PARITY_ITEMS, parseArgs, parseForeground, parseSince, parseStart, renderTable, Runner, satisfied, type Report,
} from "./tv-smoke";

const HERE = import.meta.dir;
const ORIGINAL = "com.webos.app.livetv";
const tmp = () => mkdtempSync(join(tmpdir(), "tv-smoke-test-"));

/** A whole run against the fake, on a virtual clock (sleeps cost nothing) */
async function run(opts: FakeOpts = {}, env: Record<string, string | undefined> = {}) {
  const fake = new FakeTv(initialState({ original: ORIGINAL, ...opts }), { original: ORIGINAL, ...opts });
  let t = 1_800_000_000_000;
  const said: string[] = [];
  const outDir = join(tmp(), "shots");
  const runner = new Runner({
    tv: fake, outDir, maxTitles: 8, env, pollMs: 1000,
    sleep: (ms) => { t += ms; return Promise.resolve(); },
    now: () => t,
    say: (l) => { said.push(l); },
    aborted: () => false,
  });
  const report = await runner.run(buildPlan());
  return { report, fake, said, outDir };
}
const byId = (r: Report, id: string) => r.steps.find((s) => s.id === id)!;

describe("pure helpers", () => {
  test("foreground app from luna's reply", () => {
    expect(parseForeground('{\n  "appId": "com.webos.app.home",\n  "returnValue": true\n}')).toBe("com.webos.app.home");
    expect(parseForeground('{"appId": "", "returnValue": true}')).toBeNull();
    expect(parseForeground("nothing")).toBeNull();
  });

  test("log reply: line count and the lines after it", () => {
    expect(parseSince("@@LINES   12\n  1.0 a\n  2.0 b")).toEqual({ total: 12, lines: ["  1.0 a", "  2.0 b"] });
    expect(parseSince("@@LINES 0")).toEqual({ total: 0, lines: [] });
    expect(() => parseSince("sh: not found")).toThrow("unreadable log reply");
  });

  test("the start line: prepared or cold on demand, no label for a live zap or a held title", () => {
  expect(parseStart("  4.0 start: Testprogram ok->picture 940 ms (prepared, fetch 40 ms, load 60 ms, loadCompleted 700 ms)")).toEqual({ title: "Testprogram", label: "prepared", okToPicture: 940, fetch: 40 });
  expect(parseStart("  4.0 start: Testserie: Del 2 ok->picture 1550 ms (cold, fetch 650 ms, load n/a, loadCompleted n/a)")).toEqual({ title: "Testserie: Del 2", label: "cold", okToPicture: 1550, fetch: 650 });
  expect(parseStart("  4.0 start: DR1 ok->picture 925 ms (fetch 25 ms, load 80 ms, loadCompleted 20 ms)")).toBeNull();
  expect(parseStart("  4.0 start: Testserie ok->picture 120 ms (fetch n/a, load n/a, loadCompleted n/a)")).toBeNull();
});

test("a title is encrypted when its address says so", () => {
    expect(classify("https://x/encrypted/y/master.m3u8")).toBe("encrypted");
    expect(classify("https://x/y/master.m3u8")).toBe("clear");
  });

  test("keys imply expectations: hard by name with a count, soft by scancode", () => {
    const e = keyExpects(["RIGHT", "RIGHT", "OK", "GUIDE"]);
    expect(e.map((x) => [x.label, x.min, !!x.soft])).toEqual([
      ["key RIGHT x2 reached the app", 2, false], ["key RIGHT x2 had scancode 79", 2, true],
      ["key OK reached the app", 1, false], ["key OK had scancode 40", 1, true],
      ["key GUIDE reached the app", 1, false], // unmeasured scancode: no soft line
    ]);
  });

  test("evaluate: missing hard line fails, missing soft line warns, forbidden line fails, unknown keys become notes", () => {
    const step = { expect: [{ re: /seek/, label: "seek", min: 1 }, { re: /nice/, label: "nice", soft: true }], forbid: [/boom/] };
    const lines = ["  1.0 key Right (79)", "  2.0 boom", "  3.0 unknown key: scancode 458 keycode 0x0"];
    const r = evaluate(step, lines, ["RIGHT", "RIGHT"]);
    expect(r.status).toBe("FAIL");
    expect(r.problems.join("\n")).toContain("seek: 0 of 1");
    expect(r.problems.join("\n")).toContain("key RIGHT x2 reached the app: 1 of 2");
    expect(r.problems.join("\n")).toContain("unexpected log line: 2.0 boom");
    expect(r.warnings.join("\n")).toContain("nice: 0 of 1");
    expect(r.notes).toEqual(["3.0 unknown key: scancode 458 keycode 0x0"]);

    const ok = evaluate({ expect: [{ re: /seek/, label: "seek" }] }, ["  1.0 seek,\"position\":1 -> {}", "  2.0 key Right (79)"], ["RIGHT"]);
    expect(ok.status).toBe("PASS");
    const warn = evaluate({ expect: [] }, ["  1.0 key Right (80)"], ["RIGHT"]);
    expect(warn.status).toBe("WARN");
    expect(warn.warnings[0]).toContain("scancode 79");
  });

  test("global forbids catch the failures the app logs", () => {
    for (const line of [
      "  1.0 vod 5: Denne titel kan kun ses i DR's egen app.", "  1.0 vod 5: media: error 203", "  1.0 error: boom", "  1.0 grid 7: HTTP 500",
      "  1.0 hlsproxy: AV; playing the address directly", "  1.0 detail /x: HTTP 404", "  1.0 page /x: HTTP 500", "  1.0 media event: {\"error\":{}}",
    ]) expect(evaluate({ expect: [] }, [line], []).status).toBe("FAIL");
    for (const line of ["  1.0 vod 5: Hls https://x", "  1.0 vod 5: continues at 1 ms without loading", "  1.0 page /: 12 rows", "  1.0 detail /x: 0 episodes, 1 rows", "  1.0 page /: the page kept from the last start"])
      expect(evaluate({ expect: [] }, [line], []).status).toBe("PASS");
  });

  test("satisfied ignores soft expectations", () => {
    expect(satisfied([], [{ re: /a/, label: "a", soft: true }])).toBe(true);
    expect(satisfied(["a"], [{ re: /a/, label: "a", min: 2 }])).toBe(false);
  });

  test("args and the dated folder", () => {
    expect(parseArgs(["--dry-run", "--out", "x", "--max-titles", "3"])).toEqual({ dryRun: true, out: "x", maxTitles: 3 });
    expect(() => parseArgs(["--nope"])).toThrow("unknown argument");
    expect(() => parseArgs(["--max-titles", "0"])).toThrow("positive");
    expect(defaultOutDir("/r", new Date(2026, 11, 4, 9, 5, 7))).toBe("/r/target/tv-smoke/2026-12-04_090507");
  });

  test("key runs are written short", () => {
    expect(describeAction({ keys: ["RIGHT", "RIGHT", "RIGHT", "OK"] })).toBe("keys RIGHT x3 OK");
  });
});

describe("the plan", () => {
  const plan = buildPlan();
  test("ids are unique, keys and PARITY tags exist", () => {
    expect(new Set(plan.map((s) => s.id)).size).toBe(plan.length);
    for (const s of plan) {
      for (const p of s.parity) expect(PARITY_ITEMS[p], `${s.id}: ${p}`).toBeDefined();
      for (const a of s.actions) if ("keys" in a) for (const k of a.keys) expect(KEYS[k], `${s.id}: ${k}`).toBeDefined();
    }
  });
  test("every step but the last of a group of players ends where the next one expects (no step ends with an unsafe Back)", () => {
    // Back at Forside's top exits the app: a step that ends with BACK must be followed by a step that starts with RED
    // or by a step that needs a player or detail page
    for (const [i, s] of plan.entries()) {
      for (const actions of [s.actions, ...(s.onePress ? [s.onePress] : [])]) {
        const last = actions.filter((a) => "keys" in a).at(-1);
        if (!last || !("keys" in last) || last.keys.at(-1) !== "BACK") continue;
        const next = plan[i + 1];
        const first = next?.actions.find((a) => "keys" in a);
        // BACK after BACK: the first closed a menu of the player that is still open
        const safe = !next || next.needsVod || next.hunt || (first && "keys" in first && ["RED", "BACK"].includes(first.keys[0]));
        expect(safe, `${s.id} ends with BACK`).toBeTruthy();
      }
    }
  });
  test("a step that backs out of a player and its detail page has a variant for a title one press of OK started (Back at Forside exits the app)", () => {
    const backs = (a: (typeof plan)[number]["actions"]) => a.flatMap((x) => ("keys" in x ? x.keys : [])).filter((k) => k === "BACK").length;
    const leaving = plan.filter((s) => backs(s.actions) === 2 && s.needsVod && s.after?.vodUp === false);
    expect(leaving.map((s) => s.id)).toEqual(["vod-leave", "vod-leave-2", "vod-leave-3", "vod-leave-4"]);
    for (const s of leaving) expect(backs(s.onePress ?? []), s.id).toBe(1);
  });
  test("the hunts: first any, then the other kind, the other way to start, and one straight after the move", () => {
    const hunts = plan.filter((s) => s.hunt).map((s) => [s.id, s.hunt!.want, !!s.hunt!.quick]);
    expect(hunts).toEqual([["title-first", "any", false], ["title-second", "other", false], ["title-path", "path", false], ["title-quick", "any", true]]);
  });
  test("the dry run lists every step and says it does not touch the TV", () => {
    const text = describePlan(plan, { maxTitles: 8, env: {} });
    expect(text).toContain("the TV is not contacted");
    for (const s of plan) expect(text).toContain(`${s.id}:`);
    expect(text).toContain("skipped: needs TV_SMOKE_HOLD_OK");
    expect(describePlan(plan, { maxTitles: 8, env: { TV_SMOKE_HOLD_OK: "x" } })).toContain("runs: needs TV_SMOKE_HOLD_OK");
  });
  test("docs/tv-test.md names every step and every PARITY item", () => {
    const doc = readFileSync(resolve(HERE, "../docs/tv-test.md"), "utf8");
    expect(plan.filter((s) => !doc.includes(`\`${s.id}\``)).map((s) => s.id)).toEqual([]);
    expect(Object.keys(PARITY_ITEMS).filter((tag) => !doc.includes(`\`${tag}\``))).toEqual([]);
    // PARITY_ITEMS = exactly the checklist bullets (a bullet runs to the next bullet, blank line or heading) that say "pending TV test"
    const parity = readFileSync(resolve(HERE, "../PARITY.md"), "utf8").split("\n");
    const pending: number[] = [];
    parity.forEach((l, i) => {
      if (!l.startsWith("- [")) return;
      let end = i + 1;
      while (end < parity.length && parity[end].trim() !== "" && !parity[end].startsWith("- ") && !parity[end].startsWith("#")) end++;
      if (parity.slice(i, end).join(" ").includes("pending TV test")) pending.push(i + 1);
    });
    expect(Object.values(PARITY_ITEMS).map((p) => p.line).sort((x, y) => x - y)).toEqual(pending);
  });
});

describe("a full run against the fake TV", () => {
  test("everything passes; hold-OK is skipped without TV_SMOKE_HOLD_OK", async () => {
    const { report, fake, outDir } = await run();
    const bad = report.steps.filter((s) => s.status !== "PASS").map((s) => `${s.id} ${s.status}: ${[...s.problems, ...s.warnings].join("; ")}`);
    expect(bad).toEqual(["hold-ok SKIP: not automated: needs TV_SMOKE_HOLD_OK (see docs/tv-test.md); do it by hand"]);
    expect(report.steps.length).toBe(buildPlan().length);
    // screenshots in the dated folder, one per step at least, and the report next to them
    const files = readdirSync(outDir);
    expect(files).toContain("report.md");
    expect(files).toContain("kanal-tv.log");
    expect(files.filter((f) => f.endsWith(".png")).length).toBeGreaterThanOrEqual(report.steps.length - 1);
    expect(existsSync(join(outDir, "01-launch-forside.png"))).toBe(true);
    // the app started once, then the original is back in front
    expect(report.originalApp).toBe(ORIGINAL);
    expect(fake.s.fg).toBe(ORIGINAL);
    expect(fake.s.running).toBe(false);
    expect(report.teardown?.errors).toEqual([]);
    expect(report.teardown?.restored).toContain(`${ORIGINAL} is in front`);
    expect(report.appVersion).toBe("0.7.4");
  });

  test("the title hunt skips a tile that is no title, then finds a clear and an encrypted one (OK on the tile plays them)", async () => {
    const { report } = await run();
    expect(byId(report, "title-first").notes[0]).toContain("clear title 1001 (1 tiles skipped: tile 1: OK started nothing and opened no detail page)");
    expect(byId(report, "title-first").notes[0]).toContain("one press of OK on the tile, prepared, ok->picture 940 ms");
    expect(byId(report, "title-second").notes[0]).toContain("encrypted title 1002");
    expect(byId(report, "title-second").problems).toEqual([]);
  });

  test("both ways to start are covered: a series opens its page first, a single title plays from the tile", async () => {
    const { report } = await run();
    // title-first / title-second: one press; title-path: the series' detail page and Afspil
    expect(byId(report, "title-path").status).toBe("PASS");
    expect(byId(report, "title-path").notes[0]).toContain("clear title 1003");
    expect(byId(report, "title-path").notes[0]).toContain("the detail page's Afspil");
    // and the Backs after each leave the right number of screens: the app is still running at the end
    for (const id of ["vod-leave", "vod-leave-2", "vod-leave-3", "vod-leave-4"]) expect(byId(report, id).status, id).toBe("PASS");
    expect(byId(report, "live-section").status).toBe("PASS");
  });

  test("every start line says prepared or cold: rested on the tile it is prepared, straight after the move it is cold", async () => {
    const { report, outDir } = await run();
    expect(byId(report, "title-quick").notes[0]).toContain("one press of OK on the tile, cold, ok->picture 1650 ms");
    expect(byId(report, "title-quick").status).toBe("PASS");
    const md = readFileSync(join(outDir, "report.md"), "utf8");
    expect(md).toContain("## Start timing");
    expect(md).toContain("| `title-first` | OK on the tile | rested | prepared | 940 ms | 40 ms |");
    expect(md).toContain("| `title-quick` | OK on the tile | just moved | cold | 1650 ms | 750 ms |");
    expect(md).toContain("prepared: 940 ms on average over 3; cold: 1650 ms on average over 1");
    expect(report.starts.map((t) => [t.step, t.path, t.label])).toEqual([
      ["title-first", "one-press", "prepared"], ["title-second", "one-press", "prepared"], ["title-path", "detail", "prepared"], ["title-quick", "one-press", "cold"],
    ]);
  });

  test("the app preparing nothing: the start says cold and the step warns that it should have been prepared", async () => {
    const { report } = await run({ noPrepare: true });
    const s = byId(report, "title-first");
    expect(s.status).toBe("WARN");
    expect(s.warnings.join("\n")).toContain("the start was prepared when OK was pressed");
    expect(s.warnings.join("\n")).toContain("its start was prepared");
    expect(s.notes[0]).toContain("cold, ok->picture 1650 ms");
    expect(byId(report, "live-section").status).toBe("PASS");
  });

  test("Indstillinger says open the page: every title goes through the detail page, and the plan still works", async () => {
    const { report } = await run({ openPage: true });
    const bad = report.steps.filter((s) => s.status !== "PASS").map((s) => `${s.id} ${s.status}`);
    expect(bad).toEqual(["title-path SKIP", "vod-leave-3 SKIP", "hold-ok SKIP"]);
    expect(byId(report, "title-first").notes[0]).toContain("the detail page's Afspil, prepared");
    expect(byId(report, "title-path").warnings[0]).toContain("no single title that plays at once");
    expect(byId(report, "title-quick").status).toBe("PASS");
  });

  test("hold-OK runs when a way to hold is given", async () => {
    const { report } = await run({}, { TV_SMOKE_HOLD_OK: "fake-hold" });
    expect(byId(report, "hold-ok").status).toBe("PASS");
  });

  test("report.md has the table, the parity lines, what to look at and the teardown", async () => {
    const { outDir } = await run();
    const md = readFileSync(join(outDir, "report.md"), "utf8");
    expect(md).toContain("| # | Step | Result | PARITY | Detail | Screenshots |");
    expect(md).toContain("`vod-seek`");
    expect(md).toContain("## Look at");
    expect(md).toContain("## Teardown");
    expect(md).toContain(`Foreground app before: ${ORIGINAL}`);
    expect(md).toMatch(/Result: \d+ pass, 0 warn, 0 fail, 1 skipped/);
  });

  test("the console table lists every step", async () => {
    const { report } = await run();
    const t = renderTable(report.steps);
    for (const s of report.steps) expect(t).toContain(s.id);
  });

  test("a media server that never says loadCompleted fails the title step, and the run goes on", async () => {
    const { report, fake } = await run({ noLoadCompleted: true });
    const s = byId(report, "title-first");
    expect(s.status).toBe("FAIL");
    expect(s.problems.join("\n")).toContain("loadCompleted, play accepted: 0 of 1");
    expect(s.problems.join("\n")).toContain("picture reported: 0 of 1");
    expect(byId(report, "live-section").status).toBe("FAIL");
    expect(byId(report, "guide").status).toBe("PASS");
    expect(fake.s.fg).toBe(ORIGINAL);
  });

  test("logged out: Afspil opens the login, so the title steps fail or skip with the reason", async () => {
    const { report } = await run({ loggedOut: true });
    expect(byId(report, "title-first").status).toBe("FAIL");
    expect(byId(report, "title-first").problems[0]).toContain("Logged out?");
    expect(byId(report, "vod-seek").status).toBe("SKIP");
    expect(byId(report, "title-second").status).toBe("SKIP");
    // Mit indhold is a soft line: logged out it is the login page, so only a warning
    expect(byId(report, "colour-green").status).toBe("WARN");
  });

  test("when every title is encrypted the second hunt gives up with a skip", async () => {
    const { report } = await run({ allEncrypted: true });
    const s = byId(report, "title-second");
    expect(s.status).toBe("SKIP");
    expect(s.warnings[0]).toContain("no clear title among the first 8 tiles");
    // the title steps ran on the encrypted one through the proxy
    expect(byId(report, "title-first").notes[0]).toContain("encrypted title");
    expect(byId(report, "title-first").status).toBe("PASS");
  });

  test("an unbound GUIDE key fails its step and the scancode shows in the report", async () => {
    const { report, outDir } = await run({ guideUnbound: true });
    expect(byId(report, "key-guide").status).toBe("FAIL");
    expect(byId(report, "key-guide").notes[0]).toContain("unknown key: scancode 458");
    const md = readFileSync(join(outDir, "report.md"), "utf8");
    expect(md).toContain("guide=N");
  });

  test("the app exiting mid-run skips the rest and still restores", async () => {
    const plan = buildPlan();
    const fake = new FakeTv(initialState({ original: ORIGINAL }), { original: ORIGINAL });
    const real = fake.call.bind(fake);
    fake.call = async (args) => {
      const r = await real(args);
      if (args[0] === "keys" && args.includes("PAUSE")) fake.s.log.push("   9.0 leaving", "   9.1 exit");
      return r;
    };
    let t = 0;
    const runner = new Runner({ tv: fake, outDir: join(tmp(), "o"), maxTitles: 8, env: {}, pollMs: 1000, sleep: (ms) => { t += ms; return Promise.resolve(); }, now: () => t, say: () => {}, aborted: () => false });
    const report = await runner.run(plan);
    expect(byId(report, "vod-pause-key").status).toBe("PASS");
    expect(byId(report, "vod-play-key").status).toBe("SKIP");
    expect(byId(report, "vod-play-key").warnings[0]).toContain("the app exited earlier");
    expect(fake.s.fg).toBe(ORIGINAL);
  });
});

describe("cleanup", () => {
  test("the TV going away: the run stops after two broken steps and the cleanup still tries everything", async () => {
    const { report, fake } = await run({ failKeysFrom: 18 });
    expect(report.fatal).toContain("could not talk to the TV");
    expect(report.steps.filter((s) => s.status === "SKIP").length).toBeGreaterThan(10);
    const names = fake.calls.map((c) => c[0]);
    // the cleanup, in order: unload the last media id, close the app, relaunch the original (then check what is in front)
    const iUnload = fake.calls.findIndex((c) => c[1] === "luna://com.webos.media/unload");
    const iClose = fake.calls.findLastIndex((c) => c[0] === "close");
    const iLaunch = fake.calls.findLastIndex((c) => c[0] === "launch");
    expect(byId(report, "title-first").status).toBe("PASS"); // media was loaded before the TV went away
    expect(iUnload).toBeGreaterThan(-1);
    expect(iUnload).toBeLessThan(iClose);
    expect(iClose).toBeLessThan(iLaunch);
    expect(fake.calls[iLaunch].slice(0, 2)).toEqual(["launch", ORIGINAL]);
    expect(report.teardown?.errors.join("\n")).toContain("Red (stop playing)");
    expect(names).toContain("shot");
  });

  test("Ctrl-C: the remaining steps are skipped, media is unloaded, the app closed, the original relaunched", async () => {
    const { report, fake, outDir } = await runInterrupted();
    expect(report.interrupted).toBe(true);
    expect(report.steps.filter((s) => s.status === "SKIP").length).toBeGreaterThan(20);
    expect(fake.s.fg).toBe(ORIGINAL);
    expect(fake.s.running).toBe(false);
    expect(fake.calls.some((c) => c[0] === "luna" && c[1] === "luna://com.webos.media/unload")).toBe(true);
    expect(readFileSync(join(outDir, "report.md"), "utf8")).toContain("**Interrupted**");
  });

  test("a thrown error inside a step does not skip the cleanup", async () => {
    const plan = buildPlan();
    const fake = new FakeTv(initialState({ original: ORIGINAL }), { original: ORIGINAL });
    const real = fake.call.bind(fake);
    let boom = false;
    fake.call = async (args) => {
      if (args[0] === "keys" && args.includes("UP") && !boom) { boom = true; throw new Error("socket exploded"); }
      return real(args);
    };
    let t = 0;
    const runner = new Runner({ tv: fake, outDir: join(tmp(), "o"), maxTitles: 8, env: {}, pollMs: 1000, sleep: (ms) => { t += ms; return Promise.resolve(); }, now: () => t, say: () => {}, aborted: () => false });
    const report = await runner.run(plan);
    expect(byId(report, "vod-osd").status).toBe("FAIL");
    expect(byId(report, "vod-osd").problems[0]).toContain("socket exploded");
    expect(fake.s.fg).toBe(ORIGINAL);
  });

  test("when the TV is unreachable at the start, nothing is launched and nothing relaunched", async () => {
    const fake = new FakeTv(initialState({ original: ORIGINAL }));
    fake.call = (args) => { fake.calls.push(args); return Promise.resolve({ code: 1, out: "", err: "ssh: Connection refused" }); };
    let t = 0;
    const runner = new Runner({ tv: fake, outDir: join(tmp(), "o"), maxTitles: 8, env: {}, pollMs: 1000, sleep: (ms) => { t += ms; return Promise.resolve(); }, now: () => t, say: () => {}, aborted: () => false });
    const report = await runner.run(buildPlan());
    expect(report.fatal).toContain("tv fg failed");
    expect(fake.calls).toEqual([["fg"]]);
    expect(report.teardown?.errors).toEqual([]);
  });

  test("the app was in front before: it is relaunched at the end", async () => {
    const { report, fake } = await run({ original: APP_ID });
    expect(report.originalApp).toBe(APP_ID);
    expect(fake.s.fg).toBe(APP_ID);
    expect(fake.s.running).toBe(true);
  });
});

/** The fake run again, interrupted after the title step */
async function runInterrupted() {
  const fake = new FakeTv(initialState({ original: ORIGINAL }), { original: ORIGINAL });
  let t = 0;
  let steps = 0;
  const outDir = join(tmp(), "shots");
  const runner = new Runner({
    tv: fake, outDir, maxTitles: 8, env: {}, pollMs: 1000,
    sleep: (ms) => { t += ms; return Promise.resolve(); }, now: () => t,
    say: (l) => { if (l.startsWith("[")) steps++; }, aborted: () => steps > 6,
  });
  const report = await runner.run(buildPlan());
  return { report, fake, outDir };
}

describe("the command line", () => {
  const script = resolve(HERE, "tv-smoke.ts");
  const fakeTv = resolve(HERE, "fake-tv.ts");

  test("--dry-run prints the plan and never starts the tv CLI", async () => {
    const out = join(tmp(), "never");
    const p = Bun.spawn(["bun", script, "--dry-run", "--out", out], { env: { ...process.env, TV_BIN: "/nonexistent/tv-must-not-run" }, stdout: "pipe", stderr: "pipe" });
    const [text, err, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
    expect(err).toBe("");
    expect(code).toBe(0);
    expect(text).toContain("the TV is not contacted");
    expect(text).toContain("finally: save the app log, Red, unload the last media id");
    expect(existsSync(out)).toBe(false);
  });

  test("a bad argument is an error", async () => {
    const p = Bun.spawn(["bun", script, "--wat"], { env: { ...process.env, TV_BIN: "/nonexistent" }, stdout: "pipe", stderr: "pipe" });
    expect(await p.exited).toBe(2);
    expect(await new Response(p.stderr).text()).toContain("unknown argument --wat");
  });

  test("Ctrl-C on the real CLI path: exit 130, and the fake TV saw close + relaunch of the original", async () => {
    const dir = tmp();
    const out = join(dir, "out");
    const env = { ...process.env, TV_BIN: fakeTv, FAKE_TV_DIR: dir, FAKE_TV_OPTS: JSON.stringify({ original: ORIGINAL }) };
    expect(fakeTv).not.toContain("/bin/tv");
    const p = Bun.spawn(["bun", script, "--out", out], { env, stdout: "pipe", stderr: "pipe" });
    const calls = () => (existsSync(join(dir, "calls.jsonl")) ? readFileSync(join(dir, "calls.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l) as string[]) : []);
    for (let i = 0; i < 200 && !calls().some((c) => c[0] === "launch" && c[1] === APP_ID); i++) await Bun.sleep(100);
    expect(calls().some((c) => c[0] === "launch" && c[1] === APP_ID)).toBe(true);
    p.kill("SIGINT");
    const code = await p.exited;
    const stdout = await new Response(p.stdout).text();
    expect(code).toBe(130);
    const all = calls();
    expect(all.filter((c) => c[0] === "close").at(-1)).toEqual(["close", APP_ID]);
    expect(all.findLast((c) => c[0] === "launch")).toEqual(["launch", ORIGINAL]);
    expect(all.at(-1)).toEqual(["fg"]);
    expect(stdout).toContain("cleaning up");
    expect(readFileSync(join(out, "report.md"), "utf8")).toContain("**Interrupted**");
    expect(JSON.parse(readFileSync(join(dir, "state.json"), "utf8")).fg).toBe(ORIGINAL);
  }, 40_000);

  test("a full run through the real spawn path against the fake CLI: exit 0 (hold-OK skipped), report written", async () => {
    const dir = tmp();
    const out = join(dir, "out");
    const env = { ...process.env, TV_BIN: fakeTv, FAKE_TV_DIR: dir, FAKE_TV_OPTS: JSON.stringify({ original: ORIGINAL }), TV_SMOKE_HOLD_OK: "fake-hold", TV_SMOKE_NO_WAIT: "1" };
    const p = Bun.spawn(["bun", script, "--out", out], { env, stdout: "pipe", stderr: "pipe" });
    const [text, code] = await Promise.all([new Response(p.stdout).text(), p.exited]);
    expect(text).toContain("report:");
    expect(code).toBe(0);
    expect(readFileSync(join(out, "report.md"), "utf8")).toMatch(/Result: \d\d pass, 0 warn, 0 fail, 0 skipped/);
    expect(JSON.parse(readFileSync(join(dir, "state.json"), "utf8")).fg).toBe(ORIGINAL);
  }, 120_000);
});
