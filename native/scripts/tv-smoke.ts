#!/usr/bin/env bun
// tv-smoke: one-command smoke test of the Kanal TV app on an LG TV, driven through a `tv` CLI (TV_BIN) that knows the TV.
//
//   bun native/scripts/tv-smoke.ts --dry-run     print the plan, touch nothing
//   bun native/scripts/tv-smoke.ts               run it (ONLY when a TV test has been asked for)
//   options: --out <dir>  --max-titles <n>   env: TV_BIN (the tv CLI), TV_SMOKE_HOLD_OK (see docs/tv-test.md)
//
// It records the foreground app, launches dk.kanal.tv, walks key sequences over SSAP (`tv keys`), and after each
// step reads the app's log (/tmp/kanal-tv.log on the TV) for the lines that step must have produced, takes a
// screenshot, and writes a pass/fail table plus report.md next to the screenshots. A finally block always unloads media,
// closes the app and relaunches the original foreground app, also on failure and Ctrl-C. Docs: native/docs/tv-test.md.
//
// Since 0.7.2 OK on a single title (episode, film) or on anything in Se videre plays at once ("one-press"); a series still opens
// its detail page first, as does every title when Indstillinger > OK på et afsnit says so. The title hunt takes either way as it
// finds it and notes which; 0.7.4 prepares a start when the focus rests on such a tile, so each start logs `prepared` or `cold`.
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const APP_ID = "dk.kanal.tv";
export const TV_LOG = "/tmp/kanal-tv.log";

// ---------- keys ----------

export interface KeyDef { button: string; log: string; scancode?: number }
const def = (button: string, log: string, scancode?: number): KeyDef => ({ button, log, scancode });
/**
 * Logical key -> the SSAP button `tv keys` sends, the name the app logs (`key Ok (40)`: ui::Key's Debug) and the
 * scancode measured on the CX remote. SSAP buttons go through the same input path, but whether they arrive with the
 * same scancodes is unmeasured: a scancode mismatch is a warning, a missing key line is a failure.
 */
export const KEYS: Record<string, KeyDef> = {
  UP: def("UP", "Up", 82), DOWN: def("DOWN", "Down", 81), LEFT: def("LEFT", "Left", 80), RIGHT: def("RIGHT", "Right", 79),
  OK: def("ENTER", "Ok", 40), BACK: def("BACK", "Back", 482),
  CHUP: def("CHANNELUP", "ChUp", 75), CHDOWN: def("CHANNELDOWN", "ChDown", 78),
  RED: def("RED", "Red", 486), GREEN: def("GREEN", "Green", 487), YELLOW: def("YELLOW", "Yellow", 488), BLUE: def("BLUE", "Blue", 489),
  PLAY: def("PLAY", "Play", 450), PAUSE: def("PAUSE", "Pause", 72),
  // unmeasured in the app (`unknown key:` lines tell the scancode); GUIDE is expected to be `key Guide`
  GUIDE: def("GUIDE", "Guide"), LIST: def("LIST", "List"),
};
for (let d = 0; d <= 9; d++) KEYS[String(d)] = def(String(d), `Digit(${d})`, d === 0 ? 39 : 29 + d);

const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const keyLine = (log: string) => new RegExp(`\\bkey ${esc(log)}(?: \\(|$)`);
const keyScan = (log: string, scancode: number) => new RegExp(`\\bkey ${esc(log)} \\(${scancode}\\)`);

// ---------- steps ----------

export type Action =
  | { keys: string[] }       // logical keys, one `tv keys` call
  | { sleep: number }
  | { shot: string }         // an extra screenshot, named after the label
  | { launch: boolean }      // true: close, then launch the app (fresh log); false: launch again (a relaunch of the running app)
  | { tvKeys: string[] }     // raw SSAP buttons outside the app's key table (HOME)
  | { holdOk: true };        // OK held (needs TV_SMOKE_HOLD_OK)

/**
 * What a hunt looks for: `any` the first title that plays; `other` one of the other kind than the first (encrypted vs clear);
 * `path` one started the way no title was yet (one press of OK on the tile vs the detail page's Afspil). `quick`: the move and the
 * OK go in one `tv keys` call (700 ms apart, so the focus has barely rested and the start is likely cold); else the focus rests
 * REST_MS on the tile before OK, long enough for its start to be prepared.
 */
export interface Hunt { want: "any" | "other" | "path"; moveFirst: boolean; quick?: boolean }
export type Path = "one-press" | "detail";

export interface Expect { re: RegExp; label: string; min?: number; soft?: boolean }

export interface Step {
  id: string;
  title: string;
  /** PARITY.md items this step touches (tags of PARITY_ITEMS) */
  parity: string[];
  /** What a person should look for in the screenshots (the step cannot judge it) */
  look?: string;
  actions: Action[];
  /** Log lines the step must produce; the keys it sends are added automatically */
  expect: Expect[];
  /** Fail when one of these shows up in the step's lines (besides GLOBAL_FORBID) */
  forbid?: RegExp[];
  /** How long to wait for the expected lines after the last action (default 8 s) */
  timeoutMs?: number;
  /** The log is new in this step (the app is started by it) */
  freshLog?: boolean;
  /** Hunt for a title on the focused Forside row (see runHunt) */
  hunt?: Hunt;
  /** The actions instead of `actions` while the title playing was started by one press of OK on a tile (no detail page under the player) */
  onePress?: Action[];
  /** Skipped unless an on-demand title is playing */
  needsVod?: boolean;
  /** Needs a way the runner does not have unless this env var is set */
  needsEnv?: string;
  /** What the runner knows after this step */
  after?: { vodUp?: boolean };
}

/** PARITY.md "pending TV test" bullets (36 bullets carry the 45 mentions): tag -> PARITY.md line and name */
export const PARITY_ITEMS: Record<string, { line: number; name: string }> = {
  "view-stack": { line: 44, name: "View stack + focus model" },
  theme: { line: 45, name: "Theme" },
  images: { line: 46, name: "Image loading + cache" },
  menu: { line: 47, name: "Section menu" },
  keyhelp: { line: 51, name: "Key help overlay, colour keys, GUIDE / LIST / held OK / info panel" },
  toasts: { line: 63, name: "Toasts and network-down handling" },
  screensaver: { line: 69, name: "Screensaver" },
  "fresh-start": { line: 71, name: "Red = freshStart" },
  "hide-unhide": { line: 73, name: "Hide/unhide app" },
  "front-page": { line: 81, name: "Front page rows" },
  grid: { line: 87, name: "Grid view (Se alle)" },
  categories: { line: 88, name: "Category pages (Kategorier, Børn, keys 8/9)" },
  "series-pages": { line: 89, name: "Seasons/series/episode pages" },
  detail: { line: 93, name: "Detail view" },
  episodes: { line: 97, name: "Episode list / seasons" },
  "series-nav": { line: 99, name: "Where am I in the series (Fortsæt, badges, episodes shelf)" },
  vod: { line: 106, name: "VOD playback via media server" },
  "aes-proxy": { line: 109, name: "AES-128 HLS via local proxy" },
  osd: { line: 110, name: "OSD" },
  seek: { line: 112, name: "Seek, pause/play" },
  "player-menu": { line: 119, name: "Player menu" },
  subtitles: { line: 121, name: "Subtitles on the overlay" },
  "hold-paused": { line: 123, name: "Hold paused 60 s after Back" },
  resume: { line: 126, name: "Resume position" },
  "next-episode": { line: 128, name: "Next episode + end card" },
  "report-dr": { line: 130, name: "Reporting the position to DR" },
  related: { line: 132, name: "Related" },
  "live-view": { line: 138, name: "Live view + preview" },
  "live-player": { line: 143, name: "Full-screen live player" },
  "start-over": { line: 147, name: "Start over on live channels" },
  "programme-refresh": { line: 149, name: "Programme ended -> refresh, clock" },
  guide: { line: 151, name: "Guide (EPG grid)" },
  search: { line: 156, name: "Search + on-screen keyboard" },
  login: { line: 164, name: "Device login (code, QR)" },
  "logged-in": { line: 167, name: "Logged in: Mit indhold, Min liste, Se videre, Log ud" },
  "min-liste": { line: 170, name: "Min liste" },
  settings: { line: 178, name: "Indstillinger" },
  "resume-dr": { line: 198, name: "Resume from DR's positions (newer of local and DR)" },
  "related-row": { line: 205, name: "Mere som dette on detail pages" },
};

const rep = (key: string, n: number): string[] => Array(n).fill(key);
const keys = (...k: string[]): Action => ({ keys: k });
const sleep = (ms: number): Action => ({ sleep: ms });
const shot = (label: string): Action => ({ shot: label });
const has = (re: RegExp, label: string, min = 1): Expect => ({ re, label, min });
const soft = (re: RegExp, label: string, min = 1): Expect => ({ re, label, min, soft: true });

const ACCEPTED = /returnValue":\s*true/;
const reLoad = has(/\bload \(\d+ ms\) -> .*returnValue":\s*true/, "load accepted by the media server");
const reLoaded = has(/\bloadCompleted, play \(\d+ ms\): .*returnValue":\s*true/, "loadCompleted, play accepted");
const rePicture = has(/\bpicture after \d+ ms/, "picture reported");
const reVod = /\bvod (\S+): (Hls|Mp4|Ts) (\S+)/;
const reDetail = /\bdetail \S+: \d+ episodes/;
/** An on-demand start: `start: Testprogram ok->picture 940 ms (prepared, fetch 40 ms, load 60 ms, loadCompleted 700 ms)` (a title held loaded, a live zap: no label) */
const reStart = /\bstart: (.+) ok->picture (\d+) ms \((prepared|cold), fetch (\d+) ms, load (\d+ ms|n\/a), loadCompleted (\d+ ms|n\/a)\)/;
export interface StartTiming { title: string; label: "prepared" | "cold"; okToPicture: number; fetch: number }
export function parseStart(line: string): StartTiming | null {
  const m = reStart.exec(line);
  return m ? { title: m[1], label: m[3] as "prepared" | "cold", okToPicture: Number(m[2]), fetch: Number(m[4]) } : null;
}
const accepted = (method: string) => new RegExp(`\\b${method}(?:,"position":\\d+)? -> .*${ACCEPTED.source}`);

/** The menu is Forside Live Kategorier Børn Guide Søg Konto Indstillinger; RED (fresh start) puts the focus on Forside in the menu */
export function buildPlan(): Step[] {
  const toMenu = (n: number): Action[] => [keys("RED"), sleep(3000), keys(...rep("RIGHT", n)), sleep(2500)];
  return [
    {
      id: "launch", title: "Launch the app, Forside loads", parity: ["front-page", "screensaver", "menu"], freshLog: true,
      look: "Forside: menu bar on top, rows of tiles with artwork, no black boxes where pictures should be",
      actions: [{ launch: true }, sleep(8000), shot("forside")],
      expect: [
        has(/\bfirst frame/, "first frame drawn"), has(/\bluna ready as /, "Luna client registered"),
        has(/\bpage \/: \d+ rows/, "Forside page loaded"), has(/\bvideo window \d+ placed: true/, "exported video window placed"),
        soft(/\bscreensaver: registered as /, "screensaver request registered"),
      ],
      timeoutMs: 30000,
    },
    {
      id: "forside-rows", title: "Forside rows: move through rows and tiles", parity: ["front-page", "images", "theme", "view-stack"],
      look: "focus ring and lift on the focused tile, row titles, artwork loaded on tiles within two screens, rows scroll smoothly",
      actions: [keys("DOWN", "RIGHT", "RIGHT"), shot("row1"), keys("DOWN", "DOWN", "RIGHT"), sleep(1500), shot("row3"), keys("DOWN", "DOWN"), sleep(1500), shot("row5")],
      expect: [],
    },
    {
      id: "se-alle", title: "Se alle: open a row's grid, Back", parity: ["grid", "view-stack"],
      look: "grid of tiles under the title, more pages load while scrolling down",
      actions: [keys("RED"), sleep(3000), keys("DOWN"), keys(...rep("RIGHT", 40)), sleep(1000), shot("end-of-row"), keys("OK"), sleep(4000), shot("grid"), keys("DOWN", "DOWN", "DOWN"), sleep(1500), shot("grid-down"), keys("BACK"), sleep(1500)],
      expect: [],
    },
    {
      id: "title-first", title: "The first title found plays: OK on its tile, or the detail page's Afspil (clear or encrypted)", parity: ["detail", "vod", "aes-proxy", "series-pages", "episodes", "view-stack"],
      look: "one-press: the picture starts from the tile; a series: detail page with backdrop, title, meta line, description, Afspil, the episode row and season tabs",
      actions: [keys("RED"), sleep(3000), keys("DOWN"), sleep(1000)],
      expect: [], hunt: { want: "any", moveFirst: false },
    },
    {
      id: "vod-osd", title: "OSD: hides after 5 s, Up shows it with the description", parity: ["osd"], needsVod: true,
      look: "osd-hidden: bare picture (screenshots cannot show the video plane, expect black); osd-text: title, bar, elapsed/duration, keys line, quality tag, description",
      actions: [sleep(7000), shot("hidden"), keys("UP"), sleep(800), shot("text")],
      expect: [],
    },
    {
      id: "vod-seek", title: "Scrub: Right, Right, Left (the target moves 10 s each, one seek after a 1 s rest, then it plays)", parity: ["seek", "osd"], needsVod: true,
      look: "the picture holds, the marker moves with the keyframe card over it (+0:10), then one jump and it plays on",
      actions: [keys("RIGHT", "RIGHT", "LEFT"), sleep(1500), shot("seeked")],
      expect: [has(accepted("seek"), "seek accepted by the media server")],
    },
    {
      id: "vod-pause-key", title: "Pause key (72)", parity: ["seek"], needsVod: true,
      actions: [keys("PAUSE"), sleep(1500), shot("paused")],
      expect: [has(accepted("pause"), "pause accepted"), soft(/\bmedia event: .*paused/, "media server reported paused")],
    },
    {
      id: "vod-play-key", title: "Play key (450)", parity: ["seek"], needsVod: true,
      actions: [keys("PLAY"), sleep(1500), shot("playing")],
      expect: [has(accepted("play"), "play accepted"), soft(/\bmedia event: .*playing/, "media server reported playing")],
    },
    {
      id: "vod-ok-toggle", title: "OK pauses, OK plays", parity: ["seek"], needsVod: true,
      actions: [keys("OK"), sleep(2000), keys("OK"), sleep(1500)],
      expect: [has(accepted("pause"), "pause accepted"), has(accepted("play"), "play accepted")],
    },
    {
      id: "vod-menu-subtitles", title: "Player menu: Undertekster option 2 on, Back closes it", parity: ["player-menu", "subtitles"], needsVod: true,
      look: "menu: Undertekster / (Tilgængelighed) / Afspilning with a check mark; cue: subtitle lines on dark boxes above the bar, readable, in time (the title needs subtitles)",
      actions: [keys("DOWN"), sleep(800), shot("menu"), keys("DOWN", "OK"), sleep(3000), shot("choice"), keys("BACK"), sleep(8000), shot("cue")],
      expect: [],
    },
    {
      id: "vod-back-hold", title: "Back holds the title paused; Afspil again continues without loading", parity: ["hold-paused", "view-stack", "resume"], needsVod: true,
      look: "back on the detail page (Forside after a one-press start); after Afspil (OK on the tile) the picture continues at once (no resume toast, no loading)",
      actions: [keys("BACK"), sleep(2500), shot("detail"), keys("OK"), sleep(3000), shot("continued")],
      expect: [has(accepted("pause"), "Back paused the title"), has(/\bvod \S+: continues at \d+ ms without loading/, "held title resumed without loading")],
      forbid: [/\bload \(/, /\bvod \S+: the held title is gone/],
      timeoutMs: 15000,
    },
    {
      id: "vod-leave", title: "Back out of the player and the detail page", parity: ["view-stack"], needsVod: true,
      actions: [keys("BACK"), sleep(2000), keys("BACK"), sleep(2000), shot("forside")],
      // One press played it from the tile: Forside is under the player, and Back at its top would exit the app
      onePress: [keys("BACK"), sleep(2000), shot("forside")],
      expect: [], after: { vodUp: false },
    },
    {
      id: "title-second", title: "The other kind: an unencrypted / an /encrypted/ title (proxy)", parity: ["detail", "vod", "aes-proxy"],
      look: "the second title's picture runs; an /encrypted/ title plays through the proxy without stutter",
      actions: [], expect: [], hunt: { want: "other", moveFirst: true },
    },
    {
      id: "title-second-seek", title: "Seek and pause on the second title (Range requests through the proxy)", parity: ["aes-proxy", "seek"], needsVod: true,
      actions: [keys("RIGHT", "RIGHT"), sleep(3000), keys("PAUSE"), sleep(1500), keys("PLAY"), sleep(3000), shot("after-seek")],
      expect: [has(accepted("seek"), "seek accepted"), has(accepted("pause"), "pause accepted"), has(accepted("play"), "play accepted")],
      timeoutMs: 15000,
    },
    {
      id: "vod-leave-2", title: "Back out of the second title", parity: ["view-stack"], needsVod: true,
      actions: [keys("BACK"), sleep(2000), keys("BACK"), sleep(2000)],
      onePress: [keys("BACK"), sleep(2000)],
      expect: [], after: { vodUp: false },
    },
    {
      id: "title-path", title: "The other way to start: OK on a tile vs the detail page's Afspil", parity: ["detail", "vod", "view-stack"],
      look: "the title plays whichever way it was started; a series opens its page first, a single title plays from the tile",
      actions: [], expect: [], hunt: { want: "path", moveFirst: true },
    },
    {
      id: "vod-leave-3", title: "Back out of the third title", parity: ["view-stack"], needsVod: true,
      actions: [keys("BACK"), sleep(2000), keys("BACK"), sleep(2000)],
      onePress: [keys("BACK"), sleep(2000)],
      expect: [], after: { vodUp: false },
    },
    {
      id: "title-quick", title: "OK straight after the move: the start is cold or only just prepared", parity: ["vod"],
      look: "the picture starts; the log line says `cold` (or `prepared` when the preparation was quick): the number to compare with the rested starts",
      actions: [], expect: [], hunt: { want: "any", moveFirst: true, quick: true },
    },
    {
      id: "vod-leave-4", title: "Back out of the fourth title", parity: ["view-stack"], needsVod: true,
      actions: [keys("BACK"), sleep(2000), keys("BACK"), sleep(2000)],
      onePress: [keys("BACK"), sleep(2000)],
      expect: [], after: { vodUp: false },
    },
    {
      id: "live-section", title: "Live section: channel list and preview in the box", parity: ["live-view", "fresh-start", "menu"],
      look: "channel list with logos and now/next bars, the preview picture sits in the box (screenshots show black there), shelf of programmes",
      actions: [keys("RED"), sleep(3000), keys("5"), sleep(6000), shot("live")],
      expect: [
        has(/\bzap: \S/, "preview tuned a channel"), reLoad, reLoaded, rePicture,
        has(/\bvideo window 1056 120 780 440: true/, "video window moved into the preview box"),
        soft(/\bpage \/: \d+ rows/, "Forside rebuilt by Red"),
      ],
      timeoutMs: 40000,
    },
    {
      id: "live-player", title: "Number key 1 opens the full-screen live player", parity: ["live-player", "live-view"],
      look: "info bar with channel, programme and progress; picture full screen",
      actions: [keys("1"), sleep(2500), shot("player")],
      expect: [], timeoutMs: 15000,
    },
    {
      id: "live-zap", title: "Zap CH+ CH+ CH-", parity: ["live-player"],
      look: "info bar on every zap, no stuck picture",
      actions: [keys("CHUP"), sleep(5000), shot("ch1"), keys("CHUP"), sleep(5000), keys("CHDOWN"), sleep(5000), shot("ch3")],
      expect: [has(/\bzap: \S/, "three zaps", 3), has(/\bzap \S+: \d+ ms \(n \d+, median \d+\)/, "zap timing noted"), has(/\bpicture after \d+ ms/, "pictures reported", 2)],
      timeoutMs: 30000,
    },
    {
      id: "live-digits", title: "Number keys 3 then 1 zap to channels", parity: ["live-player"],
      actions: [keys("3"), sleep(4000), keys("1"), sleep(4000), shot("digits")],
      expect: [has(/\bzap: \S/, "two zaps", 2)], timeoutMs: 20000,
    },
    {
      id: "live-pause-play", title: "Live: pause, then play goes on at the live edge", parity: ["live-player"],
      look: "paused picture holds; after play it is live again (not minutes behind)",
      actions: [keys("PAUSE"), sleep(3000), shot("paused"), keys("PLAY"), sleep(6000), shot("resumed")],
      expect: [has(accepted("pause"), "pause accepted"), reLoad, rePicture], timeoutMs: 30000,
    },
    {
      id: "live-menu", title: "Live player menu (Down), Back closes it", parity: ["live-player"],
      look: "menu: Undertekster, DR1syn where the channel has it, Se fra start, Gå til programsiden",
      actions: [keys("DOWN"), sleep(800), shot("menu"), keys("BACK"), sleep(800)],
      expect: [],
    },
    {
      id: "live-back", title: "Back from the live player to the Live section", parity: ["live-player", "view-stack"],
      actions: [keys("BACK"), sleep(2500), shot("live-again")],
      expect: [], timeoutMs: 10000,
    },
    {
      id: "categories", title: "Kategorier and Børn sections", parity: ["categories", "menu"],
      look: "category tiles, then the Børn page",
      actions: [keys("RED"), sleep(3000), keys("RIGHT", "RIGHT"), sleep(3500), keys("DOWN"), sleep(1000), shot("kategorier"), keys("UP", "RIGHT"), sleep(3500), keys("DOWN"), sleep(1000), shot("boern")],
      expect: [has(/\bpage \/kategorier: \d+ rows/, "Kategorier page loaded"), has(/\bpage \/ramasjang: \d+ rows/, "Børn page loaded")],
      timeoutMs: 20000,
    },
    {
      id: "number-pages", title: "Keys 8 and 9: Dokumentar and Nyheder pages", parity: ["categories", "keyhelp"],
      actions: [keys("RED"), sleep(3000), keys("8"), sleep(4000), shot("dokumentar"), keys("RED"), sleep(3000), keys("9"), sleep(4000), shot("nyheder")],
      expect: [has(/\bpage \/\S+: \d+ rows/, "two key pages loaded", 2)],
      timeoutMs: 20000,
    },
    {
      id: "guide", title: "Guide section: grid, panel on blue", parity: ["guide", "menu", "keyhelp"],
      look: "time grid with now line, pinned titles, preview in the corner box, panel with Afspil / Se live / Se fra start after Blue",
      actions: [...toMenu(4), keys("DOWN"), sleep(3000), shot("guide"), keys("RIGHT", "RIGHT", "DOWN"), sleep(1500), shot("moved"), keys("BLUE"), sleep(1500), shot("panel")],
      expect: [soft(/\bvideo window 1212 120 624 351: true/, "video window moved into the guide's box")],
      timeoutMs: 20000,
    },
    {
      id: "search", title: "Søg via Yellow: on-screen keyboard, two letters", parity: ["search", "keyhelp"],
      look: "keyboard with æøå, query line, A–Å letters, results as rows after two characters",
      actions: [keys("RED"), sleep(3000), keys("YELLOW"), sleep(2500), shot("keyboard"), keys("OK", "RIGHT", "OK"), sleep(4000), shot("results")],
      expect: [], timeoutMs: 15000,
    },
    {
      id: "konto", title: "Konto section", parity: ["login", "logged-in"],
      look: "logged out: code, dr.dk/aktiver text, QR (scan it with the phone), countdown, Ny kode; logged in: profile name, Mit indhold, Min liste, Se videre, Log ud",
      actions: [...toMenu(6), keys("DOWN"), sleep(4000), shot("konto")],
      expect: [], timeoutMs: 15000,
    },
    {
      id: "indstillinger", title: "Indstillinger section (nothing is changed)", parity: ["settings", "keyhelp"],
      look: "Live-siden, Fjernbetjening, Farveknapper, Undertekster, Tilgængelighed, Kvalitet, Tema, Om",
      actions: [...toMenu(7), keys("DOWN"), sleep(1500), shot("settings-top"), keys("DOWN", "DOWN", "DOWN"), sleep(1000), shot("settings-lower")],
      expect: [],
    },
    {
      id: "colour-green", title: "Green: Mit indhold (login on top when logged out)", parity: ["keyhelp", "logged-in", "login"],
      look: "logged in: the Mit indhold page; logged out: the login page",
      actions: [keys("RED"), sleep(3000), keys("GREEN"), sleep(4000), shot("green")],
      expect: [soft(/\bpage \/mit-indhold: \d+ rows/, "Mit indhold loaded (logged in only)")],
      timeoutMs: 15000,
    },
    {
      id: "key-guide", title: "GUIDE key opens the key help", parity: ["keyhelp"],
      look: "the key help: the remote with the keys for where you are",
      actions: [keys("RED"), sleep(3000), keys("DOWN", "GUIDE"), sleep(2000), shot("help"), keys("RED"), sleep(2500)],
      expect: [], // GUIDE must arrive as `key Guide`; else `unknown key: scancode N` names N for keys.conf
    },
    {
      id: "key-list", title: "LIST key reaches the app (sent on the menu: changes nothing on Min liste)", parity: ["keyhelp"],
      look: "nothing happens on screen; Min liste itself is for hand testing (docs/tv-test.md)",
      actions: [keys("RED"), sleep(3000), keys("LIST"), sleep(2000), shot("list"), keys("RED"), sleep(2500)],
      expect: [], // LIST must arrive as `key List`, see key-guide
    },
    {
      id: "hold-ok", title: "OK held on a tile: the Åbn / Afspil / Tilføj panel", parity: ["keyhelp", "min-liste"], needsEnv: "TV_SMOKE_HOLD_OK",
      look: "panel with Åbn, Afspil, Tilføj til Min liste over the tile",
      actions: [keys("RED"), sleep(3000), keys("DOWN"), sleep(1000), { holdOk: true }, sleep(1500), shot("panel"), keys("RED"), sleep(2500)],
      expect: [has(/\bkey Hold\b/, "held OK became Hold")],
    },
    {
      id: "hide-unhide", title: "Home, then launch again: hidden and shown events", parity: ["hide-unhide"],
      look: "the app is back on Forside after the relaunch, live/preview picture starts again",
      actions: [keys("RED"), sleep(3000), { tvKeys: ["HOME"] }, sleep(4000), shot("home"), { launch: false }, sleep(5000), shot("back")],
      expect: [soft(/\bsdl event 0x10[3-6] /, "SDL application event arrived"), soft(/\bapp hidden: /, "hidden edge seen"), soft(/\bapp shown: /, "shown edge seen")],
      timeoutMs: 15000,
    },
  ];
}

// ---------- the device ----------

export interface Result { code: number; out: string; err: string }
export interface Tv { call(args: string[], timeoutMs?: number): Promise<Result> }

export function parseForeground(out: string): string | null {
  const m = /"appId"\s*:\s*"([^"]*)"/.exec(out);
  return m && m[1] !== "" ? m[1] : null;
}

/** Reply of `L=$(wc -l); echo @@LINES $L; tail -n +K`: the log's line count and the lines from K on */
export function parseSince(out: string): { total: number; lines: string[] } {
  const all = out.split("\n");
  const i = all.findIndex((l) => /^@@LINES\s+\d+/.test(l));
  if (i < 0) throw new Error(`unreadable log reply: ${out.slice(0, 120)}`);
  return { total: Number(/\d+/.exec(all[i])![0]), lines: all.slice(i + 1).filter((l) => l.trim() !== "") };
}

export class Dev {
  constructor(private tv: Tv) {}
  private async need(args: string[], timeoutMs?: number): Promise<string> {
    const r = await this.tv.call(args, timeoutMs);
    if (r.code !== 0) throw new Error(`tv ${args[0]} failed (exit ${r.code})${r.err ? `: ${r.err}` : ""}${r.out ? ` ${r.out.slice(0, 200)}` : ""}`);
    return r.out;
  }
  async foreground(): Promise<string | null> { return parseForeground(await this.need(["fg"])); }
  async launch(id: string): Promise<void> {
    const out = await this.need(["launch", id]);
    if (!ACCEPTED.test(out)) throw new Error(`launch ${id} was not accepted: ${out.slice(0, 200)}`);
  }
  async close(id: string): Promise<void> { await this.need(["close", id]); }
  async keys(buttons: string[]): Promise<void> { await this.need(["keys", ...buttons], 30_000 + buttons.length * 1500); }
  async shot(path: string): Promise<void> {
    await this.need(["shot", path], 60_000);
    if (!existsSync(path)) throw new Error(`tv shot wrote no file at ${path}`);
  }
  async run(cmd: string): Promise<string> { return this.need(["run", cmd]); }
  /** Lines of the app's log from line `from` on (1-based); the whole log when it was restarted below `from` */
  async readSince(consumed: number): Promise<{ total: number; lines: string[] }> {
    const q = (k: number) => `n=$(wc -l < ${TV_LOG} 2>/dev/null || echo 0); echo "@@LINES $n"; tail -n +${k} ${TV_LOG} 2>/dev/null`;
    let r = parseSince(await this.run(q(consumed + 1)));
    if (r.total < consumed) r = parseSince(await this.run(q(1)));
    return r;
  }
  async total(): Promise<number> { return parseSince(await this.run(`n=$(wc -l < ${TV_LOG} 2>/dev/null || echo 0); echo "@@LINES $n"`)).total; }
  async fullLog(): Promise<string> { return this.run(`cat ${TV_LOG} 2>/dev/null || true`); }
  async lastMediaId(): Promise<string | null> {
    const out = await this.run(`grep -o '"mediaId": *"[^"]*"' ${TV_LOG} 2>/dev/null | tail -n 1 || true`);
    return /"mediaId":\s*"([^"]+)"/.exec(out)?.[1] ?? null;
  }
  async unload(mediaId: string): Promise<string> { return this.need(["luna", "luna://com.webos.media/unload", JSON.stringify({ mediaId })]); }
}

export function spawnTv(bin: string, children: Set<{ kill(): void }>): Tv {
  return {
    async call(args, timeoutMs = 60_000) {
      const p = Bun.spawn([bin, ...args], { stdout: "pipe", stderr: "pipe", stdin: "ignore" });
      children.add(p);
      const timer = setTimeout(() => p.kill(), timeoutMs);
      try {
        const [out, err, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
        return { code, out: out.trim(), err: err.trim() };
      } finally {
        clearTimeout(timer);
        children.delete(p);
      }
    },
  };
}

// ---------- evaluation ----------

/** Lines that fail any step */
export const GLOBAL_FORBID: RegExp[] = [
  /\bpanicked at/,
  /^\s*\d+\.\d+ error: /,
  /Failed To Load|AV Type Not Founded|Playing error/,
  /\bmedia event: .*\berror\b/,
  /\bvod \S+: (?!(?:Hls|Mp4|Ts|continues at|the held title is gone)\b)/,
  /\bhlsproxy: .*playing the address directly/,
  /\bgrid \S+: /, /\bguide \S+: /, /\blive schedules: /, /\bsearch "/, /\brow \S+ \(/,
  /\bdetail \S+: (?!\d+ episodes)/, /\bpage \S+: (?!\d+ rows|the page kept)/,
];
/** The app is gone */
export const FATAL = [/\bpanicked at/, /^\s*\d+\.\d+ (?:leaving|exit)$/];

export type Status = "PASS" | "WARN" | "FAIL" | "SKIP";
export interface StepResult {
  id: string; title: string; status: Status; parity: string[]; look?: string;
  problems: string[]; warnings: string[]; notes: string[]; shots: string[]; ms: number;
}

const count = (lines: string[], re: RegExp) => lines.filter((l) => re.test(l)).length;

/** The expectations the keys a step sent imply: every key arrived (hard), with the measured scancode (soft) */
export function keyExpects(sent: string[]): Expect[] {
  const n = new Map<string, number>();
  for (const k of sent) n.set(k, (n.get(k) ?? 0) + 1);
  const out: Expect[] = [];
  for (const [k, c] of n) {
    const d = KEYS[k];
    if (!d || !d.log) continue;
    const label = c > 1 ? `${k} x${c}` : k;
    out.push({ re: keyLine(d.log), min: c, label: `key ${label} reached the app` });
    if (d.scancode !== undefined) out.push({ re: keyScan(d.log, d.scancode), min: c, soft: true, label: `key ${label} had scancode ${d.scancode}` });
  }
  return out;
}

export function satisfied(lines: string[], expects: Expect[]): boolean {
  return expects.every((e) => e.soft || count(lines, e.re) >= (e.min ?? 1));
}

export function evaluate(step: Pick<Step, "expect" | "forbid">, lines: string[], sent: string[]): { status: Status; problems: string[]; warnings: string[]; notes: string[] } {
  const problems: string[] = [];
  const warnings: string[] = [];
  for (const e of [...step.expect, ...keyExpects(sent)]) {
    const got = count(lines, e.re);
    const need = e.min ?? 1;
    if (got >= need) continue;
    (e.soft ? warnings : problems).push(`${e.label}: ${got} of ${need} lines for ${e.re.source}`);
  }
  for (const re of [...GLOBAL_FORBID, ...(step.forbid ?? [])]) {
    const bad = lines.find((l) => re.test(l));
    if (bad) problems.push(`unexpected log line: ${bad.trim()}`);
  }
  const notes = lines
    .filter((l) => /\bunknown key: /.test(l))
    .map((l) => l.trim());
  return { status: problems.length ? "FAIL" : warnings.length ? "WARN" : "PASS", problems, warnings, notes };
}

export function classify(url: string): "encrypted" | "clear" { return url.includes("/encrypted/") ? "encrypted" : "clear"; }

// ---------- the run ----------

export class Aborted extends Error { constructor() { super("interrupted"); } }

export interface Deps {
  tv: Tv;
  outDir: string;
  sleep: (ms: number) => Promise<void>;
  now: () => number;
  say: (line: string) => void;
  aborted: () => boolean;
  env: Record<string, string | undefined>;
  pollMs?: number;
  maxTitles: number;
  /** How long the focus rests on a tile before OK in the hunt (default REST_MS) */
  restMs?: number;
}

/** The focus rests this long on a tile before OK: PREFETCH_MS (400 ms) plus the time the preparation takes (playback info, playlists) */
export const REST_MS = 2500;

export interface Teardown { unloaded: string; closed: string; restored: string; errors: string[] }
export interface Report {
  startedAt: string; outDir: string; originalApp: string | null; appVersion: string | null;
  steps: StepResult[]; teardown: Teardown | null; fatal: string | null; interrupted: boolean;
  /** Every on-demand start the hunts saw, with the way it was started (see the "Start timing" section of report.md) */
  starts: StartRecord[];
}
export interface StartRecord extends StartTiming { step: string; path: Path; quick: boolean }

export class Runner {
  private dev: Dev;
  private sent: string[] = [];
  private shots: string[] = [];
  private shotN = 0;
  private stepNo = 0;
  private stepId = "";
  private vodUp = false;
  private firstClass: "clear" | "encrypted" | null = null;
  /** How the title playing now was started, and every way seen so far */
  private path: Path | null = null;
  private paths = new Set<Path>();
  private starts: StartRecord[] = [];
  private launched = false;
  private appDied: string | null = null;
  private shotErrors: string[] = [];
  private logText = "";

  constructor(private d: Deps) { this.dev = new Dev(d.tv); }

  private guard() { if (this.d.aborted()) throw new Aborted(); }

  /** A sleep that Ctrl-C cuts short (the teardown sleeps with `d.sleep` directly: it must run to the end) */
  private async nap(ms: number) {
    for (let left = ms; left > 0; left -= 250) {
      this.guard();
      await this.d.sleep(Math.min(left, 250));
    }
  }

  private async sendKeys(logical: string[]) {
    this.guard();
    for (const k of logical) if (!KEYS[k]) throw new Error(`unknown key ${k}`);
    this.sent.push(...logical);
    await this.dev.keys(logical.map((k) => KEYS[k].button));
  }

  private async screenshot(label: string) {
    const name = `${String(this.stepNo).padStart(2, "0")}-${this.stepId}${label ? `-${label}` : ""}.png`;
    const path = join(this.d.outDir, name);
    try {
      await this.dev.shot(path);
      this.shots.push(name);
    } catch (e) {
      this.shotErrors.push(`screenshot ${label || this.stepId}: ${(e as Error).message}`);
    }
  }

  private async act(a: Action) {
    this.guard();
    if ("keys" in a) await this.sendKeys(a.keys);
    else if ("sleep" in a) await this.nap(a.sleep);
    else if ("shot" in a) await this.screenshot(a.shot);
    else if ("launch" in a) {
      if (a.launch) {
        this.launched = true;
        await this.dev.close(APP_ID).catch(() => {}); // not running is fine: the log must be new
        await this.dev.launch(APP_ID);
      } else {
        await this.dev.launch(APP_ID); // the app is already running: a relaunch brings it to the front
      }
    } else if ("tvKeys" in a) {
      this.guard();
      await this.dev.keys(a.tvKeys);
    } else if ("holdOk" in a) {
      await this.dev.run(this.d.env.TV_SMOKE_HOLD_OK!);
    }
  }

  /** Wait until `done(lines)` or the timeout; the lines since `consumed` */
  private async poll(consumed: number, done: (lines: string[]) => boolean, timeoutMs: number): Promise<string[]> {
    const t0 = this.d.now();
    for (;;) {
      this.guard();
      const { lines } = await this.dev.readSince(consumed);
      if (done(lines) || this.d.now() - t0 >= timeoutMs) return lines;
      await this.nap(this.d.pollMs ?? 1000);
    }
  }

  private finish(step: Step, status: Status, t0: number, problems: string[] = [], warnings: string[] = [], notes: string[] = []): StepResult {
    return { id: step.id, title: step.title, status, parity: step.parity, look: step.look, problems, warnings: [...warnings, ...this.shotErrors], notes, shots: [...this.shots], ms: this.d.now() - t0 };
  }

  async runStep(step: Step, no: number, total: number): Promise<StepResult> {
    this.stepNo = no;
    this.stepId = step.id;
    this.sent = [];
    this.shots = [];
    this.shotErrors = [];
    const t0 = this.d.now();
    this.d.say(`[${no}/${total}] ${step.id}: ${step.title}`);
    if (this.appDied) return this.finish(step, "SKIP", t0, [], [`the app exited earlier: ${this.appDied}`]);
    if (step.needsEnv && !this.d.env[step.needsEnv]) return this.finish(step, "SKIP", t0, [], [`not automated: needs ${step.needsEnv} (see docs/tv-test.md); do it by hand`]);
    if (step.needsVod && !this.vodUp) return this.finish(step, "SKIP", t0, [], ["no title is playing (an earlier step failed or logged out)"]);
    if (step.hunt?.want === "other" && !this.firstClass) return this.finish(step, "SKIP", t0, [], ["the first title never played, so there is no kind to differ from"]);
    if (step.hunt?.want === "path" && !this.firstClass) return this.finish(step, "SKIP", t0, [], ["the first title never played, so there is no way of starting to differ from"]);
    if (step.hunt) return this.runHunt(step, t0);

    let base = step.freshLog ? 0 : await this.dev.total();
    for (const a of this.path === "one-press" && step.onePress ? step.onePress : step.actions) await this.act(a);
    const need = [...step.expect, ...keyExpects(this.sent)];
    const lines = await this.poll(base, (l) => satisfied(l, need), step.timeoutMs ?? 8000);
    const ev = evaluate(step, lines, this.sent);
    this.noteDeath(lines);
    if (step.after?.vodUp !== undefined) this.vodUp = step.after.vodUp;
    return this.finish(step, ev.status, t0, ev.problems, ev.warnings, ev.notes);
  }

  private noteDeath(lines: string[]) {
    const dead = lines.find((l) => FATAL.some((re) => re.test(l)));
    if (dead) this.appDied = dead.trim();
  }

  /**
   * Tries tiles of the focused Forside row one by one until a title plays: the focus moves to the tile and rests (or, `quick`,
   * the move and OK go together), OK is pressed, and what follows says how the tile starts:
   * - a `vod <id>:` line: one press of OK played it (0.7.2 one-press: a single title, anything in Se videre);
   * - a `detail ...: N episodes` line: the page opened (a series, or the setting says so): OK on Afspil plays it;
   * - neither (a grid, a link, a channel): Back, next tile.
   * `other`: keep looking until the title is of the other kind than the first one found (encrypted vs clear), `path`: until it
   * was started the way no title was yet, at most `maxTitles` tiles; not found is a skip, not a failure. The `start:` line each
   * start logs must say `prepared` or `cold`; where the focus rested on a tile that OK plays, `prepared` is expected (soft).
   */
  private async runHunt(step: Step, t0: number): Promise<StepResult> {
    const hunt = step.hunt!;
    if (hunt.want === "path" && this.paths.has("one-press") && this.paths.has("detail")) {
      return this.finish(step, "SKIP", t0, [], [`both ways to start were seen already (${[...this.paths].join(", ")}): nothing left to look for`]);
    }
    for (const a of step.actions) await this.act(a);
    const tried: string[] = [];
    // Leaves what the tile opened: the player alone when OK played it, else the detail page too
    const leave = async (path: Path) => {
      await this.sendKeys(["BACK"]);
      await this.nap(2000);
      if (path === "detail") {
        await this.sendKeys(["BACK"]);
        await this.nap(2000);
      }
    };
    for (let i = 0; i < this.d.maxTitles; i++) {
      // The mark is before the move: the app's `prefetch: preparing the start` line comes while the focus rests
      const mark = await this.dev.total();
      this.sent = [];
      const move = i > 0 || hunt.moveFirst;
      if (hunt.quick) {
        await this.sendKeys(move ? ["RIGHT", "OK"] : ["OK"]);
      } else {
        if (move) await this.sendKeys(["RIGHT"]);
        await this.nap(this.d.restMs ?? REST_MS);
        await this.sendKeys(["OK"]);
      }
      let lines = await this.poll(mark, (l) => count(l, reVod) > 0 || count(l, reDetail) > 0, 8000);
      let m = lines.map((l) => reVod.exec(l)).find((x) => x);
      let path: Path = "one-press";
      if (!m) {
        if (count(lines, reDetail) === 0) {
          tried.push(`tile ${i + 1}: OK started nothing and opened no detail page`);
          await this.sendKeys(["BACK"]);
          await this.nap(1500);
          continue;
        }
        path = "detail";
        await this.screenshot("detail");
        await this.sendKeys(["OK"]);
        lines = await this.poll(mark, (l) => count(l, reVod) > 0, 12000);
        m = lines.map((l) => reVod.exec(l)).find((x) => x);
        if (!m) {
          await this.screenshot("no-play");
          return this.finish(step, "FAIL", t0, ["Afspil started no playback (no `vod <id>:` line). Logged out? The login page opens first: log in on the phone once, then run again"], [], tried);
        }
      }
      const kind = classify(m[3]);
      const again = hunt.want === "other" ? (kind === this.firstClass ? `is ${kind} too` : "") : hunt.want === "path" && this.paths.has(path) ? `started by ${path} again` : "";
      if (again) {
        tried.push(`tile ${i + 1}: ${m[1]} ${again}`);
        await leave(path);
        continue;
      }
      // Found one: the picture must run, and the start must say how it was prepared
      const rested = path === "one-press" && !hunt.quick;
      const need: Expect[] = [
        reLoad, reLoaded, rePicture,
        has(/\bstart: .+ ok->picture \d+ ms \((?:prepared|cold), fetch /, "start line says prepared or cold"),
        ...(rested
          ? [
              soft(/\bprefetch: preparing the start of /, "the focus rested on the tile: its start was prepared"),
              soft(/\bstart: .+ ok->picture \d+ ms \(prepared, fetch /, "the start was prepared when OK was pressed"),
            ]
          : []),
        ...(kind === "encrypted"
          ? [has(/\bhlsproxy: /, "the proxy served the title"), has(/\bhlsproxy: GET \S+ .*-> 2\d\d /, "the proxy answered a request with 2xx", 1)]
          : []),
        ...keyExpects(this.sent),
      ];
      lines = await this.poll(mark, (l) => satisfied(l, need), 45000);
      await this.nap(2000);
      await this.screenshot(`playing-${kind}`);
      const ev = evaluate({ expect: need }, lines, []);
      const warnings = [...ev.warnings];
      if (kind === "clear" && count(lines, /\bhlsproxy: /) > 0) warnings.push("a title with no /encrypted/ in its address went through the proxy");
      this.noteDeath(lines);
      const timing = lines.map(parseStart).find((x) => x);
      if (timing) this.starts.push({ ...timing, step: step.id, path, quick: !!hunt.quick });
      this.path = path;
      this.paths.add(path);
      if (hunt.want === "any" && !this.firstClass) this.firstClass = kind;
      this.vodUp = ev.status !== "FAIL" || count(lines, /\bvod \S+: (Hls|Mp4|Ts) /) > 0;
      const how = `${path === "one-press" ? "one press of OK on the tile" : "the detail page's Afspil"}${timing ? `, ${timing.label}, ok->picture ${timing.okToPicture} ms` : ""}`;
      return this.finish(step, ev.status, t0, ev.problems, warnings, [`${kind} title ${m[1]} (${tried.length} tiles skipped: ${tried.join("; ") || "none"}); ${how}`, ...ev.notes]);
    }
    if (hunt.want === "other") return this.finish(step, "SKIP", t0, [], [`no ${this.firstClass === "encrypted" ? "clear" : "encrypted"} title among the first ${this.d.maxTitles} tiles (${tried.join("; ")}); try --max-titles or check by hand`]);
    if (hunt.want === "path") {
      const missing = this.paths.has("one-press") ? "series (or other title that opens its page first; Indstillinger > OK på et afsnit > Åbn programsiden does that for every title)" : "single title that plays at once";
      return this.finish(step, "SKIP", t0, [], [`no ${missing} among the first ${this.d.maxTitles} tiles (${tried.join("; ")}); try --max-titles or another row, or check by hand`]);
    }
    return this.finish(step, "FAIL", t0, [`no title started or opened in ${this.d.maxTitles} tiles: ${tried.join("; ")}. Logged out? OK on a title opens the login page first`]);
  }

  /** The finally part: media off, app closed, the original app back. Every action is tried; errors are collected. */
  async teardown(original: string | null): Promise<Teardown> {
    const t: Teardown = { unloaded: "not needed", closed: "not needed", restored: "not needed", errors: [] };
    const attempt = async (what: string, f: () => Promise<string>): Promise<string> => {
      try { return await f(); } catch (e) { t.errors.push(`${what}: ${(e as Error).message}`); return "failed"; }
    };
    if (this.launched) {
      await attempt("save the app's log", async () => {
        this.logText = await this.dev.fullLog();
        writeFileSync(join(this.d.outDir, "kanal-tv.log"), `${this.logText}\n`);
        return "saved";
      });
      // Red = fresh start: the app stops what it plays and leaves the players
      await attempt("Red (stop playing)", async () => { await this.dev.keys([KEYS.RED.button]); await this.d.sleep(1500); return "sent"; });
      t.unloaded = await attempt("unload media", async () => {
        const id = await this.dev.lastMediaId();
        if (!id) return "no media was loaded";
        try { return `unload ${id}: ${(await this.dev.unload(id)).replace(/\s+/g, " ")}`; } catch (e) { return `unload ${id} refused (the app's own client owns it): ${(e as Error).message}`; }
      });
      t.closed = await attempt("close the app", async () => { await this.dev.close(APP_ID); return "closed"; });
    }
    if (this.launched && original) {
      t.restored = await attempt(`relaunch ${original}`, async () => {
        await this.dev.launch(original);
        await this.d.sleep(2500);
        const now = await this.dev.foreground();
        return now === original ? `${original} is in front` : `launched ${original}, but ${now ?? "nothing"} is in front`;
      });
    } else if (this.launched) {
      t.restored = "the foreground app was unknown: nothing relaunched";
    }
    return t;
  }

  async run(plan: Step[]): Promise<Report> {
    const report: Report = { startedAt: new Date(this.d.now()).toISOString(), outDir: this.d.outDir, originalApp: null, appVersion: null, steps: [], teardown: null, fatal: null, interrupted: false, starts: [] };
    let original: string | null = null;
    try {
      mkdirSync(this.d.outDir, { recursive: true });
      original = await this.dev.foreground();
      report.originalApp = original;
      this.d.say(`foreground app: ${original ?? "unknown"}`);
      let infra = 0;
      for (const [i, step] of plan.entries()) {
        this.guard();
        let r: StepResult;
        try {
          r = await this.runStep(step, i + 1, plan.length);
          infra = 0;
        } catch (e) {
          if (e instanceof Aborted || this.d.aborted()) throw new Aborted();
          r = this.finish(step, "FAIL", this.d.now(), [`the run broke: ${(e as Error).message}`]);
          infra++;
        }
        report.steps.push(r);
        this.d.say(`      ${r.status}${r.problems.length ? `: ${r.problems[0]}` : r.warnings.length ? `: ${r.warnings[0]}` : ""}`);
        if (infra >= 2) { report.fatal = "two steps in a row could not talk to the TV: stopped"; break; }
      }
      for (const s of plan.slice(report.steps.length)) report.steps.push({ id: s.id, title: s.title, status: "SKIP", parity: s.parity, problems: [], warnings: ["not run"], notes: [], shots: [], ms: 0 });
    } catch (e) {
      if (e instanceof Aborted) report.interrupted = true;
      else report.fatal = (e as Error).message;
      for (const s of plan.slice(report.steps.length)) report.steps.push({ id: s.id, title: s.title, status: "SKIP", parity: s.parity, problems: [], warnings: [report.interrupted ? "interrupted" : "not run"], notes: [], shots: [], ms: 0 });
    } finally {
      this.d.say("cleaning up: media off, app closed, original app back");
      report.teardown = await this.teardown(original);
      report.appVersion = /\bstart (\S+) APPID/.exec(this.logText)?.[1] ?? null;
      report.starts = this.starts;
      try { writeFileSync(join(this.d.outDir, "report.md"), renderReport(report)); } catch (e) { this.d.say(`report.md not written: ${(e as Error).message}`); }
    }
    return report;
  }
}

// ---------- output ----------

export function describeAction(a: Action): string {
  if ("keys" in a) {
    const runs: string[] = [];
    for (const k of a.keys) {
      const last = runs[runs.length - 1];
      const m = last && /^(.*) x(\d+)$/.exec(last);
      if (last === k) runs[runs.length - 1] = `${k} x2`;
      else if (m && m[1] === k) runs[runs.length - 1] = `${k} x${Number(m[2]) + 1}`;
      else runs.push(k);
    }
    return `keys ${runs.join(" ")}`;
  }
  if ("sleep" in a) return `wait ${a.sleep / 1000}s`;
  if ("shot" in a) return `screenshot ${a.shot}`;
  if ("launch" in a) return a.launch ? "close + launch app" : "launch app again";
  if ("tvKeys" in a) return `SSAP ${a.tvKeys.join(" ")}`;
  return "hold OK (TV_SMOKE_HOLD_OK)";
}

export function describePlan(plan: Step[], opts: { maxTitles: number; env: Record<string, string | undefined> }): string {
  const out: string[] = [
    "tv-smoke plan (dry run: the TV is not contacted)",
    "",
    `0. record the foreground app (tv fg)`,
  ];
  plan.forEach((s, i) => {
    out.push(`${i + 1}. ${s.id}: ${s.title}`);
    if (s.needsEnv) out.push(`     ${opts.env[s.needsEnv] ? "runs" : "skipped"}: needs ${s.needsEnv}`);
    if (s.needsVod) out.push("     only while a title plays");
    if (s.hunt) {
      const goal = { any: "the first title that plays", other: "until its kind differs from the first (encrypted vs clear)", path: "until it starts the other way (OK on the tile vs the detail page's Afspil; skipped when both were seen)" }[s.hunt.want];
      const press = s.hunt.quick ? "move + OK in one call (cold start)" : `move, rest ${REST_MS / 1000}s (the start is prepared), OK`;
      out.push(`     hunt: up to ${opts.maxTitles} tiles of the focused row: ${press}; plays at once, or the page opens and OK on Afspil plays; ${goal}; the start line must say prepared or cold`);
    }
    if (s.actions.length) out.push(`     do: ${s.actions.filter((a) => !("shot" in a)).map(describeAction).join(", ")}`);
    if (s.onePress) out.push(`     after a one-press start instead: ${s.onePress.filter((a) => !("shot" in a)).map(describeAction).join(", ")}`);
    const shots = s.actions.filter((a) => "shot" in a).length;
    const sent = s.actions.flatMap((a) => ("keys" in a ? a.keys : []));
    for (const e of [...s.expect, ...keyExpects(sent).filter((e) => !e.soft)]) out.push(`     expect${e.soft ? " (soft)" : ""}: ${e.label} [${e.min ?? 1}x ${e.re.source}]`);
    out.push(`     screenshots: ${shots + 1}; parity: ${s.parity.join(", ")}`);
  });
  out.push("", `${plan.length + 1}. finally: save the app log, Red, unload the last media id, close ${APP_ID}, relaunch the original app`);
  return out.join("\n");
}

/** The on-demand starts of the hunts, prepared against cold (the point of preparing when the focus rests on a tile) */
export function renderStarts(starts: StartRecord[]): string[] {
  const L = ["## Start timing (ok->picture of each start the hunts made)", "", "| Step | Started by | Focus | Start | ok->picture | fetch | Title |", "|---|---|---|---|---|---|---|"];
  for (const t of starts) L.push(`| \`${t.step}\` | ${t.path === "one-press" ? "OK on the tile" : "Afspil on the page"} | ${t.quick ? "just moved" : "rested"} | ${t.label} | ${t.okToPicture} ms | ${t.fetch} ms | ${cell(t.title)} |`);
  const avg = (l: "prepared" | "cold") => {
    const v = starts.filter((t) => t.label === l);
    return v.length ? `${l}: ${Math.round(v.reduce((a, t) => a + t.okToPicture, 0) / v.length)} ms on average over ${v.length}` : `${l}: none seen`;
  };
  L.push("", `${avg("prepared")}; ${avg("cold")}. One run is a sample, not a measurement: the CDN's own variation is of the same size.`);
  return L;
}

const cell = (s: string) => s.replace(/\|/g, "\\|").replace(/\n/g, " ");

export function renderTable(steps: StepResult[]): string {
  const rows = steps.map((s, i) => [String(i + 1), s.id, s.status, (s.problems[0] ?? s.warnings[0] ?? "").slice(0, 90)]);
  const w = [2, ...[1, 2, 3].map((c) => Math.max(...rows.map((r) => r[c].length), ["step", "result", "detail"][c - 1].length))];
  const line = (r: string[]) => `${r[0].padStart(w[0])}  ${r[1].padEnd(w[1])}  ${r[2].padEnd(w[2])}  ${r[3]}`;
  return [line(["#", "step", "result", "detail"]), ...rows.map(line)].join("\n");
}

export function renderReport(r: Report): string {
  const n = (s: Status) => r.steps.filter((x) => x.status === s).length;
  const L: string[] = [
    "# Kanal TV app: smoke test", "",
    `- Run: ${r.startedAt}`,
    `- App: ${APP_ID} ${r.appVersion ?? "(version unknown)"}`,
    `- Foreground app before: ${r.originalApp ?? "unknown"}`,
    `- Result: ${n("PASS")} pass, ${n("WARN")} warn, ${n("FAIL")} fail, ${n("SKIP")} skipped`,
  ];
  if (r.interrupted) L.push("- **Interrupted** (Ctrl-C): the remaining steps did not run");
  if (r.fatal) L.push(`- **Stopped:** ${r.fatal}`);
  L.push("", "| # | Step | Result | PARITY | Detail | Screenshots |", "|---|------|--------|--------|--------|-------------|");
  r.steps.forEach((s, i) => {
    const detail = [...s.problems, ...s.warnings].join("; ");
    const pics = s.shots.map((f) => `[${f.replace(/\.png$/, "")}](${f})`).join(" ");
    L.push(`| ${i + 1} | ${cell(s.title)} (\`${s.id}\`) | ${s.status} | ${s.parity.map((p) => PARITY_ITEMS[p]?.line ?? p).join(", ")} | ${cell(detail)} | ${pics} |`);
  });
  const looks = r.steps.filter((s) => s.look && s.shots.length);
  L.push("", "## Look at (a step cannot judge these)", "");
  for (const s of looks) L.push(`- **${s.id}**: ${s.look} (${s.shots.map((f) => `[${f}](${f})`).join(", ")})`);
  const notes = r.steps.flatMap((s) => s.notes.map((x) => `- ${s.id}: ${x}`));
  if (notes.length) L.push("", "## Notes", "", ...notes);
  if (r.starts.length) L.push("", ...renderStarts(r.starts));
  const unknown = r.steps.flatMap((s) => s.notes.filter((x) => /unknown key/.test(x)));
  if (unknown.length) L.push("", "Unknown keys: bind LIST / GUIDE with `list=N` / `guide=N` in `keys.conf` in the app's data dir (see docs/lifecycle-keys.md).");
  L.push("", "## Teardown", "");
  if (r.teardown) {
    L.push(`- media: ${r.teardown.unloaded}`, `- app: ${r.teardown.closed}`, `- original app: ${r.teardown.restored}`);
    for (const e of r.teardown.errors) L.push(`- **error** ${e}`);
  } else L.push("- did not run");
  L.push("", "Screenshots do not show the video plane. Items that need eyes or a phone: docs/tv-test.md.", "");
  return L.join("\n");
}

// ---------- main ----------

export function parseArgs(argv: string[]): { dryRun: boolean; out: string | null; maxTitles: number } {
  const o = { dryRun: false, out: null as string | null, maxTitles: 8 };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--dry-run") o.dryRun = true;
    else if (a === "--out") o.out = argv[++i] ?? "";
    else if (a === "--max-titles") o.maxTitles = Number(argv[++i]);
    else throw new Error(`unknown argument ${a} (--dry-run, --out <dir>, --max-titles <n>)`);
  }
  if (o.out === "") throw new Error("--out needs a directory");
  if (!Number.isInteger(o.maxTitles) || o.maxTitles < 1) throw new Error("--max-titles needs a positive number");
  return o;
}

/** native/target/tv-smoke/2026-12-04_153012 (target/ is ignored by git) */
export function defaultOutDir(root: string, d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return join(root, "target/tv-smoke", `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}_${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`);
}

async function main(): Promise<number> {
  const args = parseArgs(process.argv.slice(2));
  const plan = buildPlan();
  if (args.dryRun) {
    console.log(describePlan(plan, { maxTitles: args.maxTitles, env: process.env }));
    return 0;
  }
  const bin = process.env.TV_BIN ?? "tv";
  const children = new Set<{ kill(): void }>();
  let interrupted = false;
  const onSignal = () => {
    if (interrupted) { console.error("already cleaning up: wait"); return; }
    interrupted = true;
    console.error("\ninterrupted: stopping, then cleaning up");
    for (const c of children) c.kill();
  };
  process.on("SIGINT", onSignal);
  process.on("SIGTERM", onSignal);
  // TV_SMOKE_NO_WAIT: the tests run the whole plan against a fake CLI on a virtual clock
  let virtual = Date.now();
  const noWait = !!process.env.TV_SMOKE_NO_WAIT;
  const sleep = noWait ? (ms: number) => { virtual += ms; return Promise.resolve(); } : (ms: number) => Bun.sleep(ms);
  const now = noWait ? () => virtual : () => Date.now();
  const root = resolve(import.meta.dir, "..");
  const outDir = resolve(args.out ?? defaultOutDir(root, new Date()));
  const runner = new Runner({
    tv: spawnTv(bin, children), outDir, maxTitles: args.maxTitles, env: process.env,
    sleep, now, say: (l) => console.log(l), aborted: () => interrupted,
  });
  const report = await runner.run(plan);
  console.log(`\n${renderTable(report.steps)}\n\nreport: ${join(outDir, "report.md")}`);
  if (report.teardown?.errors.length) console.log(`teardown errors:\n  ${report.teardown.errors.join("\n  ")}`);
  if (report.interrupted) return 130;
  return report.fatal || report.steps.some((s) => s.status === "FAIL") || report.teardown?.errors.length ? 1 : 0;
}

if (import.meta.main) {
  main().then((c) => process.exit(c), (e: unknown) => { console.error(`tv-smoke: ${e instanceof Error ? e.message : String(e)}`); process.exit(2); });
}
