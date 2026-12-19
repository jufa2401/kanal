# TV smoke test (`native/scripts/tv-smoke.ts`)

One command that walks the native app on the LG CX through the PARITY.md "pending TV test" items it can check by itself,
and leaves a report with screenshots for the rest. **Run it only when a TV test has been asked for**: it launches, drives
and screenshots the TV. `--dry-run` touches nothing.

```
bun native/scripts/tv-smoke.ts --dry-run          # the plan: steps, keys, expected log lines. No TV contact.
bun native/scripts/tv-smoke.ts                    # the run, 8-12 minutes
bun native/scripts/tv-smoke.ts --out /tmp/x --max-titles 12
bun test native/scripts                           # unit tests with a fake tv CLI (no TV)
```

Env: `TV_BIN` (your own `tv` CLI, default `tv` on PATH; it holds the TV's address, e.g. from `KANAL_TV_HOST`, and has the subcommands `fg`, `launch`, `close`, `keys`, `shot`, `run` (a shell command on the TV), `luna`), `TV_SMOKE_HOLD_OK` (a shell command for the TV that holds OK; without it the held-OK step is
skipped, see below). Output: `native/target/tv-smoke/<date>_<time>/` with `NN-<step>-<label>.png`, `kanal-tv.log` (the
app's whole log), `report.md`.

## What it does

1. `tv fg`: records the foreground app.
2. Closes (if running) and launches `dk.kanal.tv` (a fresh `/tmp/kanal-tv.log`).
3. Each step: note the log's line count, send keys with `tv keys` (SSAP buttons, 700 ms apart), wait until the expected log
   lines are there (or the step's timeout), take a screenshot, compare. Every key a step sends must show up as `key <Name> (<scancode>)`
   in the log (missing: fail; a different scancode than measured on the physical remote: warning). A few lines fail any step
   (`panicked`, `error:`, `AV Type Not Founded`, `vod <id>: <failure text>`, `playing the address directly`, `grid/page/detail/guide ...: <error>`).
4. Always, also after a failure or Ctrl-C: saves the app's log, presses Red (the app stops what it plays), tries
   `com.webos.media/unload` on the last media id from the log, closes the app, relaunches the original foreground app and checks
   it is in front. Each action is tried even when an earlier one failed; errors go into the report and the exit code.
5. Prints a pass/fail table and writes `report.md` (table, PARITY lines, what to look at per screenshot, notes, teardown).

Results: PASS, WARN (a soft expectation missed: something to measure, not a break), FAIL, SKIP (needs a title that never played,
or something the runner cannot do). Exit code 0 = no FAIL and a clean teardown, 1 = a FAIL or teardown error, 130 = Ctrl-C.

## Before a run

- TV on, `tv fg` works, the app installed (`tv apps`). The TV's pairing key is in `~/.config/lgtv/`.
- **Logged in to DR** on the TV (Konto, QR on the phone): logged out, Afspil opens the login page and the title steps fail
  with "Logged out?". That login is the one thing to do by hand first.
- Nothing else in front that eats keys (screensaver, a system dialog).

## Not done by the runner (and why)

- **Held OK.** SSAP buttons are clicks; there is no hold. Set `TV_SMOKE_HOLD_OK` to a TV-side command that sends OK held for
  ~1 s on the Google TV remote setting (an input-event injector, if one is found); the step then asserts `key Hold`. Unset: SKIP.
- **Settings are never changed**, Min liste is never touched: LIST is sent on the menu (it must arrive as `key List`, nothing
  happens), the Indstillinger step only moves the focus.
- **Screenshots do not show the video plane**: a playing picture is black in them. Whether the picture runs comes from the log
  (`loadCompleted, play` accepted, `picture after N ms`), not from the image.
- **Key names are SSAP's**: `ENTER`, `CHANNELUP`, `GUIDE`, `LIST`, digits. Whether the CX turns each into the scancode measured on the
  physical remote is part of what the run measures (the soft scancode lines); `GUIDE` / `LIST` are unmeasured: if they arrive as
  `unknown key: scancode N` the step fails and the report names N for `keys.conf` (`guide=N` / `list=N`, docs/lifecycle-keys.md).
- A key that goes wrong can leave the app somewhere else (Back at Forside's top exits it). Every group of steps starts with
  Red (fresh start) so a surprise does not carry over; if the app does exit, the remaining steps are SKIP and the teardown still runs.

## Steps and PARITY coverage

PARITY.md has 45 "pending TV test" mentions in 36 bullets; the tags below are those bullets (line = PARITY.md line).
**Log** = asserted from log lines. **Eyes** = the runner takes the screenshot, someone has to look (the report's "Look at" list).
**Hand** = not automated, see the checklist.

| Tag | PARITY line | How | Steps |
|---|---|---|---|
| `view-stack` | 44 | Log (keys, Back pops, detail/player push) + eyes | `forside-rows`, `se-alle`, `title-first`, `title-path`, `vod-back-hold`, `vod-leave`, `vod-leave-2`, `vod-leave-3`, `vod-leave-4`, `live-back` |
| `theme` | 45 | Eyes | `forside-rows` |
| `images` | 46 | Eyes (artwork on tiles within two screens) | `forside-rows` |
| `menu` | 47 | Eyes; sections switch (page lines for Kategorier, Børn) | `launch`, `live-section`, `categories`, `guide` |
| `keyhelp` | 51 | Log: `key Guide`, `key List`, Green/Yellow/Red, digits 5/8/9, `key Hold` (needs `TV_SMOKE_HOLD_OK`); eyes for the help screen | `key-guide`, `key-list`, `hold-ok`, `colour-green`, `number-pages`, `search`, `guide`, `indstillinger` |
| `toasts` | 63 | Hand (network-down, toast looks); Min liste toasts need a login | none |
| `screensaver` | 69 | Log, soft: `screensaver: registered as` | `launch` |
| `fresh-start` | 71 | Log: `key Red`, page reloaded | `se-alle`, `live-section`, every group start |
| `hide-unhide` | 73 | Log, soft (it is a measurement): `sdl event 0x10N`, `app hidden:`, `app shown:`; eyes after the relaunch | `hide-unhide` |
| `front-page` | 81 | Log: `page /: N rows` | `launch`, `forside-rows` |
| `grid` | 87 | Log: no `grid ...:` error (success logs nothing) + eyes | `se-alle` |
| `categories` | 88 | Log: `page /kategorier`, `page /ramasjang`, two key pages (8, 9) + eyes | `categories`, `number-pages` |
| `series-pages` | 89 | Eyes, if the title found is a series (detail screenshot) | `title-first` |
| `detail` | 93 | Log: `detail <path>: N episodes` + eyes (when the title opens its page: a series, or the setting says so) | `title-first`, `title-second`, `title-path` |
| `episodes` | 97 | Eyes, if the title found is a series | `title-first` |
| `series-nav` | 99 | Eyes, if the title found is a series: Afspil says where the user is (Fortsæt / Afspil afsnit N), checks and the badge on the episodes; in the player Up raises the episodes shelf (by hand) | `title-first` |
| `vod` | 106 | Log: `vod <id>: Hls ...`, `load` accepted, `loadCompleted, play` accepted, `picture after`, `start: <title> ok->picture N ms (prepared\|cold, fetch ...)` (each hunt step asserts the line and its label) | `title-first`, `title-second`, `title-path`, `title-quick` |
| `aes-proxy` | 109 | Log: `hlsproxy:` served the `/encrypted/` title (2xx), never "playing the address directly"; seek through the proxy | `title-first` / `title-second` / `title-path` (whichever is encrypted), `title-second-seek` |
| `osd` | 110 | Eyes (hide after 5 s, Up shows text) | `vod-osd`, `vod-seek` |
| `seek` | 112 | Log: `seek`, `pause`, `play` accepted by the media server (scrub, `docs/scrubbing.md`: the presses only move the target, one `seek` + `play` after the 1 s rest; the growing steps of a held key and the preview card are Hand/Eyes: SSAP keys are 700 ms apart) | `vod-seek`, `vod-pause-key`, `vod-play-key`, `vod-ok-toggle`, `title-second-seek` |
| `player-menu` | 119 | Eyes | `vod-menu-subtitles`, `live-menu` |
| `subtitles` | 121 | Eyes (cue look and timing; the title needs subtitles) | `vod-menu-subtitles` |
| `hold-paused` | 123 | Log: Back sends `pause`, Afspil again logs `continues at N ms without loading` and no new `load` | `vod-back-hold` |
| `resume` | 126 | Hand (play over 30 s, leave, come back: "Fortsætter fra ..."); `vod-back-hold` covers the held case only | none |
| `next-episode` | 128 | Hand (needs the end of an episode) | none |
| `report-dr` | 130 | Hand (position shows in "Se videre" after leaving) | none |
| `related` | 132 | Hand (logged in) | none |
| `live-view` | 138 | Log: `zap:`, load/`loadCompleted`/`picture after`, `video window 1056 120 780 440: true`; eyes for list/shelf | `live-section` |
| `live-player` | 143 | Log: `zap:` per CH+/CH-/digit, `zap DRn: N ms`, `start: DRn ok->picture N ms (...)`, pause `pause` accepted, play reloads at the live edge + eyes | `live-player`, `live-zap`, `live-digits`, `live-pause-play`, `live-menu`, `live-back` |
| `start-over` | 147 | Hand (login, programme from the guide: Se fra start) | none |
| `programme-refresh` | 149 | Hand (30 s tick, a programme ending) | none |
| `guide` | 151 | Eyes (grid, now line, preview box, blue panel); soft `video window 1212 120 624 351: true` | `guide` |
| `search` | 156 | Eyes (keyboard, results); log: no `search "..."` error | `search` |
| `login` | 164 | Eyes + phone (code, QR, countdown) | `konto`, `colour-green` |
| `logged-in` | 167 | Hand (profile, Mit indhold, Min liste, Se videre, Log ud); soft `page /mit-indhold` when logged in | `konto`, `colour-green` |
| `min-liste` | 170 | Hand (LIST / 0 change the account) | none |
| `settings` | 178 | Eyes (nothing is changed) | `indstillinger` |
| `resume-dr` | 198 | Hand (watch a title on the phone or dr.dk, then open it on the TV: "Fortsætter fra ..."); log `resume: DR's watched map, N titles` at start, login, return to the app and each title start (`, N newer here kept` when the TV's own position was newer) | none |
| `related-row` | 205 | Hand (logged in: open a programme page, the row "Mere som dette" is the last one under the episodes; logged out: no row, no message); log `detail <path>: related, N titles` | none |

**One-press play and the title hunt (0.7.2, 0.7.4).** Since 0.7.2 OK on a single title (episode, film) or on anything in Se
videre starts it at once; a series still opens its detail page first, and so does every title when Indstillinger › OK på et afsnit
says Åbn programsiden. The runner never changes that setting (it is the user's; a run that dies would leave it changed). Instead the
hunt takes a tile as it finds it, from the focused Forside row: the focus moves to the tile and rests 2.5 s (`REST_MS`), OK is
pressed, and then

- a `vod <id>:` line: one press played it (**one-press**); the leave steps press Back once (Forside is under the player, and
  Back at its top exits the app);
- a `detail <path>: N episodes` line: the page opened, OK on Afspil plays it (**detail**); the leave steps press Back twice;
- neither (a "Se alle" grid, a link): Back, next tile.

`title-first` takes the first title that plays by either way, `title-second` one of the other kind (encrypted vs clear),
`title-path` one started the way no title was yet (skipped when both were seen, or when the row has none of the missing kind: then
use a row with series, or flip the setting by hand and run again), and `title-quick` presses OK in the same `tv keys` call as the
move (SSAP keys are 700 ms apart: the focus has barely rested) to get a start that is not prepared.

**0.7.4: prepared starts.** When the focus rests 400 ms on a tile that OK plays (and on Afspil / an episode of the detail page), the
app fetches the playback info and warms the HLS master and variant playlists in the background, within the memory gate
(`prefetch.rs`; `prefetch: preparing the start of <title>` in the log; one prepared start is kept, the newest wins). The start
line says what the press found: `start: <title> ok->picture N ms (prepared, fetch N ms, ...)` or `(cold, fetch ...)`. Every hunt
step fails when the line is missing; on a one-press start after the focus rested a `cold` line, or no `prefetch: preparing` line,
is a warning. `report.md` ends with a **Start timing** table of every start the hunts made and the average of `prepared` against
`cold`: the point of preparing is that `fetch` (key press to the load command) shrinks by the playback info's round trip and the
playlist checks. One run is a handful of samples, not a measurement: DR's CDN varies by as much as the difference.

## Checklist for a person at the TV

Open `report.md`, then go through the screenshots listed under "Look at". Then, on the TV:

- [ ] Picture quality of a clear title and an `/encrypted/` title through the proxy (sharp, no blocky start, audio in sync).
- [ ] Judder / dropped frames while the OSD shows and while seeking; no stutter at each segment boundary on the encrypted title.
- [ ] Subtitles: size, dark boxes, position above the bar, timing against speech.
- [ ] Live: preview inside the box scales correctly (not full screen behind the list); zap speed feels like the logged `zap DRn: N ms`.
- [ ] Konto: scan the QR with the phone, finish the login; profile name appears; Log ud (second OK within 4 s).
- [ ] Logged in: Forside gets Se videre / Min liste rows; add a title with LIST, remove with 0 twice; position of a title left after > 30 s is in Se videre and "Fortsætter fra ..." shows on replay.
- [ ] OK on an episode / film / any tile in Se videre plays at once; on a series it opens the page; held OK on such a tile has Afspil and Åbn programside; the player's menu "Gå til programsiden" opens the page; Indstillinger › OK på et afsnit › Åbn programsiden gives the page first. Each start logs `start: ... ok->picture N ms (prepared|cold, fetch ...)`; after the focus rested on the tile for a second it says `prepared` and `fetch` is a fraction of a `cold` start's.
- [ ] Scrub (`docs/scrubbing.md`): Right held accelerates (10 s, then 30 s after 1.5 s, 1 min, 2 min) with the keyframe card over the marker (time, +delta), the picture holds; 1 s after letting go it seeks once and plays, also from pause; OK plays at once; Back undoes; how fast the card's picture follows on the TV. Held OK opens the panel (Åbn / Afspil / Tilføj til Min liste) when `TV_SMOKE_HOLD_OK` is not set.
- [ ] Next episode: the end card counts 10 s and plays the next one.
- [ ] Network down (pull the cable or turn Wi-Fi off): "Ingen internetforbindelse" screen, and everything reloads when it is back.
- [ ] Hide/unhide: Home, wait, open the app again: picture comes back at the live edge; after an hour hidden, a fresh Forside.
- [ ] Persistence: restart the app and reboot the TV: the login, settings, resume positions and the kept Forside are still there.
