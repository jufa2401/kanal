#!/usr/bin/env bun
// A fake `tv` CLI for tv-smoke's tests: a tiny model of the TV (foreground app, the native app's screens and the log lines it
// writes), so the plan can be run end to end without any TV. As a CLI it keeps its state in $FAKE_TV_DIR (state.json,
// calls.jsonl); options come from $FAKE_TV_OPTS (JSON). It never opens a socket.
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { APP_ID, KEYS, type Result, type Tv } from "./tv-smoke";

export interface FakeOpts {
  original?: string;
  /** Afspil opens the login instead of playing */
  loggedOut?: boolean;
  /** the media server never answers loadCompleted */
  noLoadCompleted?: boolean;
  /** GUIDE arrives as an unknown scancode */
  guideUnbound?: boolean;
  /** every `keys` call from this one on fails (the TV went away) */
  failKeysFrom?: number;
  /** every title is encrypted */
  allEncrypted?: boolean;
  /** Indstillinger > OK på et afsnit says "Åbn programsiden": OK on any title opens its page (else a single title plays at once) */
  openPage?: boolean;
  /** the app prepares no start when the focus rests (every start is cold) */
  noPrepare?: boolean;
  /** `keys` takes this long (ms, real time: the CLI only) */
  slowKeysMs?: number;
}

export interface FakeState {
  fg: string; running: boolean; mode: string; focus: "menu" | "rows"; menu: number; tile: number; menuOpen: boolean;
  held: number | null; vod: number | null; paused: boolean; ch: number; pos: number; log: string[]; keysCalls: number;
  /** where Back from the player / the login goes: the detail page, or Forside when OK on the tile started it */
  from: "detail" | "browse";
}

export const initialState = (o: FakeOpts = {}): FakeState => ({
  fg: o.original ?? "com.webos.app.home", running: false, mode: "browse", focus: "menu", menu: 0, tile: 0, menuOpen: false,
  held: null, vod: null, paused: false, ch: 0, pos: 12000, log: [], keysCalls: 0, from: "detail",
});

/** The Forside row: a title plays at once (single) or opens a page with episodes (series), a "Se alle" tile opens a grid */
const PATTERN: { kind: "grid" | "single" | "series"; enc: boolean }[] = [
  { kind: "single", enc: false }, { kind: "single", enc: true }, { kind: "series", enc: false }, { kind: "single", enc: false }, { kind: "series", enc: true },
];
const LAST_TILE = 40;
/** Tile 0 is "Se alle"; then the pattern again and again */
const tileAt = (i: number) => (i === 0 ? { kind: "grid" as const, enc: false } : PATTERN[(i - 1) % PATTERN.length]);

const OK = '{"returnValue": true}';
const byButton = new Map(Object.values(KEYS).map((k) => [k.button, k]));
const EXTRA_SCANCODE: Record<string, number> = { GUIDE: 458, LIST: 1056 };

export class FakeTv implements Tv {
  calls: string[][] = [];
  constructor(public s: FakeState = initialState(), public o: FakeOpts = {}) {}

  private put(line: string) { this.s.log.push(`${(this.s.log.length * 0.5).toFixed(3).padStart(8)} ${line}`); }

  private start() {
    this.s.running = true;
    this.s.log = [];
    Object.assign(this.s, { mode: "browse", focus: "menu", menu: 0, tile: 0, menuOpen: false, held: null, vod: null, paused: false, ch: 0 });
    for (const l of ["start 0.7.4 APPID=Some(\"dk.kanal.tv\")", "luna ready as com.webos.media.client.x", "screensaver: registered as kanal", "first frame", "video window 1 placed: true"]) this.put(l);
    this.put("page /: 12 rows");
  }

  private reset() {
    Object.assign(this.s, { mode: "browse", focus: "menu", menu: 0, tile: 0, menuOpen: false, vod: null, paused: false });
    this.put("page /: 12 rows");
  }

  private tune(ch: number) {
    this.s.ch = ch;
    this.put(`zap: DR${ch + 1}`);
    this.load(`_l${ch}`);
    this.put(`start: DR${ch + 1} ok->picture 925 ms (fetch 25 ms, load 80 ms, loadCompleted 20 ms)`);
    this.put(`zap DR${ch + 1}: 900 ms (n 1, median 900)`);
  }

  private load(id: string) {
    this.put(`load (80 ms) -> {"mediaId":"${id}", "returnValue": true}`);
    if (this.o.noLoadCompleted) return;
    this.put(`loadCompleted, play (20 ms): ${OK}`);
    this.put("picture after 400 ms");
  }

  /** `from`: the page the title was started on; `rested`: the focus rested on the tile (or Afspil) before OK */
  private startVod(tile: number, from: "detail" | "browse", rested: boolean) {
    const s = this.s;
    s.from = from;
    if (this.o.loggedOut) { s.mode = "login"; return; }
    if (s.held === tile) {
      this.put(`vod 100${tile}: continues at ${s.pos} ms without loading`);
      this.put(`start: Title ${tile} ok->picture 120 ms (fetch n/a, load n/a, loadCompleted n/a)`);
      s.held = null; s.paused = false; s.mode = "vod";
      return;
    }
    const enc = this.o.allEncrypted || tileAt(tile).enc;
    const prepared = rested && !this.o.noPrepare;
    if (prepared) this.put(`prefetch: preparing the start of Title ${tile}`);
    this.put(`vod 100${tile}: Hls https://d.example/${enc ? "encrypted/" : ""}m.m3u8`);
    if (enc) { this.put("hlsproxy: listening on 127.0.0.1:5555"); this.put("hlsproxy: GET /m.m3u8 -> 200 OK 1B 3ms"); }
    this.load(`_m${tile}`);
    this.put(`start: Title ${tile} ok->picture ${prepared ? 940 : 1650} ms (${prepared ? "prepared" : "cold"}, fetch ${prepared ? 40 : 750} ms, load 80 ms, loadCompleted 20 ms)`);
    s.vod = tile; s.mode = "vod"; s.paused = false; s.menuOpen = false;
  }

  /** No key of this `tv keys` call moved the focus yet: it has rested since the call before */
  private rested = true;

  private press(b: string) {
    const s = this.s;
    if (b === "HOME" && s.running && s.fg === APP_ID) { s.fg = "com.webos.app.home"; this.put("sdl event 0x104 window 0"); this.put("app hidden: Visibility {}"); return; }
    if (!s.running || s.fg !== APP_ID) return;
    const k = byButton.get(b);
    if (!k) return;
    const scan = k.scancode ?? EXTRA_SCANCODE[b];
    if (b === "GUIDE" && this.o.guideUnbound) this.put(`unknown key: scancode ${scan} keycode 0x0 (bind it in keys.conf: list=${scan} / guide=${scan})`);
    else this.put(`key ${k.log} (${scan})`);
    const key = Object.entries(KEYS).find(([, v]) => v === k)![0];
    const digit = /^\d$/.test(key) ? Number(key) : -1;
    const rested = this.rested;
    if (["UP", "DOWN", "LEFT", "RIGHT"].includes(key)) this.rested = false;
    if (key === "RED") return this.reset();
    switch (s.mode) {
      case "browse":
        // Back with nothing on top of Forside leaves the app (the plan must never press it there)
        if (key === "BACK") { this.put("leaving"); this.put("exit"); s.running = false; if (s.fg === APP_ID) s.fg = "com.webos.app.home"; return; }
        if (digit === 5) { s.mode = "live"; s.menu = 1; this.tune(0); this.put("video window 1056 120 780 440: true"); return; }
        if (digit >= 1 && digit <= 4) { s.mode = "liveplayer"; s.ch = digit - 1; return; }
        if (digit === 8) { this.put("page /dokumentar: 5 rows"); return; }
        if (digit === 9) { this.put("page /nyheder: 7 rows"); return; }
        if (key === "GREEN") { if (!this.o.loggedOut) this.put("page /mit-indhold: 4 rows"); return; }
        if (key === "YELLOW") { s.mode = "other"; return; }
        if (s.focus === "menu") {
          if (key === "RIGHT") {
            s.menu++;
            if (s.menu === 2) this.put("page /kategorier: 6 rows");
            if (s.menu === 3) this.put("page /ramasjang: 9 rows");
            if (s.menu === 4) this.put("video window 1212 120 624 351: true");
          }
          if (key === "DOWN") s.focus = "rows";
          return;
        }
        if (key === "UP") s.focus = "menu";
        else if (key === "RIGHT") s.tile = Math.min(s.tile + 1, LAST_TILE);
        else if (key === "OK") {
          const tile = tileAt(s.tile);
          if (tile.kind === "single" && !this.o.openPage) this.startVod(s.tile, "browse", rested);
          else if (tile.kind === "grid") s.mode = "grid";
          else { this.put(`detail /program/t${s.tile}: ${tile.kind === "series" ? 8 : 0} episodes, 2 rows`); s.mode = "detail"; }
        }
        return;
      case "grid": if (key === "BACK") s.mode = "browse"; return;
      case "detail":
        if (key === "BACK") s.mode = "browse";
        else if (key === "OK") this.startVod(s.tile, "detail", rested);
        return;
      case "login": if (key === "BACK") s.mode = s.from; return;
      case "vod":
        if (s.menuOpen) { if (key === "BACK") s.menuOpen = false; return; }
        if (key === "DOWN") s.menuOpen = true;
        else if (key === "RIGHT" || key === "LEFT") this.put(`seek,"position":${s.pos += key === "RIGHT" ? 10000 : -10000} -> ${OK}`);
        else if (key === "PAUSE" || (key === "OK" && !s.paused)) { this.put(`pause -> ${OK}`); this.put('media event: {"paused":true}'); s.paused = true; }
        else if (key === "PLAY" || key === "OK") { this.put(`play -> ${OK}`); this.put('media event: {"playing":true}'); s.paused = false; }
        else if (key === "BACK") { this.put(`pause -> ${OK}`); s.held = s.vod; s.mode = s.from; }
        return;
      case "live": if (digit >= 1 && digit <= 4) { s.mode = "liveplayer"; s.ch = digit - 1; } return;
      case "liveplayer":
        if (s.menuOpen) { if (key === "BACK") s.menuOpen = false; return; }
        if (key === "CHUP") this.tune(s.ch + 1);
        else if (key === "CHDOWN") this.tune(Math.max(0, s.ch - 1));
        else if (digit >= 1 && digit <= 4 && digit - 1 !== s.ch) this.tune(digit - 1);
        else if (key === "PAUSE") { this.put(`pause -> ${OK}`); s.paused = true; }
        else if (key === "PLAY" && s.paused) { s.paused = false; this.load(`_r${s.ch}`); }
        else if (key === "DOWN") s.menuOpen = true;
        else if (key === "BACK") s.mode = "live";
        return;
      default: return;
    }
  }

  call(args: string[]): Promise<Result> {
    return Promise.try(() => this.answer(args));
  }

  private answer(args: string[]): Result {
    this.calls.push(args);
    const s = this.s;
    const [cmd, ...a] = args;
    const ok = (out = ""): Result => ({ code: 0, out, err: "" });
    switch (cmd) {
      case "fg": return ok(`{\n    "appId": "${s.fg}",\n    "returnValue": true\n}`);
      case "launch":
        if (a[0] === APP_ID) {
          if (!s.running) this.start();
          else if (s.fg !== APP_ID) this.put("app shown: Visibility {}");
        }
        s.fg = a[0];
        return ok(OK);
      case "close":
        if (a[0] === APP_ID) s.running = false;
        if (s.fg === a[0]) s.fg = "com.webos.app.home";
        return ok(OK);
      case "keys":
        if (this.o.failKeysFrom !== undefined && ++s.keysCalls >= this.o.failKeysFrom) return { code: 1, out: "", err: "ssh: connect to host 192.0.2.1 port 22: Operation timed out" };
        this.rested = true;
        for (const b of a) this.press(b);
        return ok(a.map((b) => `sent ${b}`).join("\n"));
      case "shot": writeFileSync(a[0], "fake png"); return ok(a[0]);
      case "luna": return ok(OK);
      case "run": {
        const cmdline = a[0];
        const tail = /tail -n \+(\d+)/.exec(cmdline);
        if (cmdline.includes("@@LINES")) return ok(`@@LINES ${s.log.length}${tail ? "\n" + s.log.slice(Number(tail[1]) - 1).join("\n") : ""}`);
        if (cmdline.startsWith("cat ")) return ok(s.log.join("\n"));
        if (cmdline.includes("mediaId")) {
          const ids = [...s.log.join("\n").matchAll(/"mediaId":\s*"([^"]+)"/g)];
          return ok(ids.length ? `"mediaId":"${ids[ids.length - 1][1]}"` : "");
        }
        if (cmdline === "fake-hold") { if (s.running) this.put("key Hold"); return ok(); }
        return { code: 1, out: "", err: `fake tv: unknown command ${cmdline}` };
      }
      default: return { code: 1, out: "", err: `fake tv: unknown subcommand ${cmd}` };
    }
  }
}

if (import.meta.main) {
  const dir = process.env.FAKE_TV_DIR!;
  const opts: FakeOpts = JSON.parse(process.env.FAKE_TV_OPTS ?? "{}");
  const stateFile = join(dir, "state.json");
  const tv = new FakeTv(existsSync(stateFile) ? JSON.parse(readFileSync(stateFile, "utf8")) : initialState(opts), opts);
  const args = process.argv.slice(2);
  appendFileSync(join(dir, "calls.jsonl"), `${JSON.stringify(args)}\n`);
  if (args[0] === "keys" && opts.slowKeysMs) await Bun.sleep(opts.slowKeysMs);
  const r = await tv.call(args);
  writeFileSync(stateFile, JSON.stringify(tv.s));
  if (r.out) console.log(r.out);
  if (r.err) console.error(r.err);
  process.exit(r.code);
}
