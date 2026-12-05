# Hide/unhide, relaunch and the remote's keys on LG's SDL (research for the gaps branch)

Since 0.10 the app runs on SDL3 (LG's SDL2 is the fallback): its key and window events are translated to the SDL2 numbers
below, see `docs/sdl3.md`.

No TV was touched for this research. Everything below is from published sources; each claim a TV test must still confirm has a
log line. First results from the CX (0.10.x, SDL3): the app started on SDL3 and keys work; the one unknown key logged was
scancode 20369 (SDL3's `WEBOS_CURSOR_HIDE`, the Magic Remote pointer hiding, left unmapped: it is not LIST or GUIDE); LIST's
scancode is still unmeasured and the hide/unhide events have not been read from a log yet.

## Hidden, shown, relaunched

- **Events.** LG's SDL (the webOS fork, `libSDL2-2.0.so.0`) sends SDL's application events when the compositor takes the screen
  from the app and gives it back: `SDL_APP_WILLENTERBACKGROUND` 0x103, `DIDENTERBACKGROUND` 0x104, `WILLENTERFOREGROUND` 0x105,
  `DIDENTERFOREGROUND` 0x106. plx-native (github.com/plxnative/plx-native, `rust-modules/shell-sdl/src/event.rs` `Lifecycle`, and
  `docs/measurements/pr84-wayland-lifecycle-2026-09-11.md`, device-measured on webOS 4.10) acts on exactly those four, treats WILL and
  DID as the same edge ("a platform that sends only DID background is enough on its own"), and measured that the app keeps presenting
  up to 60 fps in the background unless it stops drawing, and that the webOS 4 Home ribbon does *not* background the app.
  `lifecycle.rs` does the same: `edge_of` maps the four events (and the window events HIDDEN 2 / SHOWN 1 / MINIMIZED 7 / RESTORED 9 (stock SDL2; 9/10 before 0.10),
  sub-event byte at +12 as in stock SDL, unverified on LG's layout; focus lost/gained is deliberately not an edge), a repeated edge
  is nothing, and while hidden `app.rs` does not draw and sleeps.
- **Relaunch while running.** The Application Manager (SAM) sends the parameters of a launch of a running app to the `registerApp`
  subscription that LG's SDL holds; SDL raises the window and never reads the parameters (plx-native `docs/launch-links.md`, ytnative
  `crates/app/src/relaunch.rs`). An app cannot hold that subscription itself (measured there). Only a hook on the pointer slot SDL reads
  each reply through (`HELPER_HLunaServiceMessage`, absent on webOS 4.x-6.x) can read them. So for this app a relaunch is a return to
  the foreground; that is all `lifecycle.rs` ports of `hideApp` / `unhideApp` / `freshStart` ("hidden an hour with nothing playing:
  the screens are built afresh"). LG's own guide for web apps (`webostv.developer.lge.com/develop/guides/app-lifecycle-management`)
  describes the same visibility/relaunch model for the web app (`visibilitychange`, `webOSRelaunch`, `handlesRelaunch`).
- **What the app does** (TS `visibilitychange` handler): key help closes, OK's release is forgotten (`KeyInput::release_ok`), a live
  channel stops (the TV would only pause it, falling behind live and keeping the decoder from other apps), an on-demand title is
  paused and stays paused (the web app's engine pauses `<video>`), and on return the live picture starts again at the live edge
  (`View::foreground`: the full-screen player, or the Live/Guide preview) and the 30 s tick catches up.
- Log lines to read on the TV: `sdl event 0x10x window N`, `app hidden: Visibility {..}` / `app shown: ..`, `hidden for an hour: fresh
  start`, `behind a player: N MB of pictures let go, M MB kept`.

## Keys

- **Layout.** On LG's SDL the key event is shifted four bytes: the state word at +16 (low byte pressed 1 / released 0, **bit 0x100 =
  auto-repeat**), the keysym's scancode at +20, its keycode at +24 (plx-native `docs/remote-keys.md` §1; this app's measured layout
  agrees: `sdl.rs`). The scancodes are SDL's own up to 286 and LG-private above 300: 480/481 the Magic Remote's CH rocker (measured
  there 2026-11-30), 482 Back, 486-489 the colour keys, 450 play, 451/452 FF/RW, 505 Exit.
- **LIST / GUIDE.** Nobody we found has measured them (plx-native binds neither). `misc/sdlkeys.rs` holds the web app's webOS key
  codes (LIST 1056, GUIDE 458, `src/core/keys.ts`) as *candidates* outside the keyboard range, logs every unknown key once
  (`unknown key: scancode N keycode 0x..`), and `keys.conf` in the data directory (`list=N`, `guide=N`) binds the real ones without a
  rebuild. Measured and LG-private codes cannot be overridden (a typo must not break OK).
- **OK held.** With the Google TV remote setting, `KeyPump` feeds `KeyInput` with key-down (and its repeat flag) and key-up: the first
  down starts the clock, repeats only keep it alive, `Key::Hold` after 500 ms, OK on release otherwise; a fresh non-repeat down while OK
  is thought down restarts the press (its up was lost); a hold with no event for 1.5 s is let go. An unused Hold acts as OK.
