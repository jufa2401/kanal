# Kanal TV app: road to feature parity with Bolli DR's web app

The web app (Bolli DR's `src/`, ~11.9k lines TypeScript, runs in WebAppMgr/Chrome 68; not in this repo: its paths below (`src/…`, `*.ts`, `apps/bolli-dr/…`) are in [aktiwers/bolli-dr at efcdf04](https://github.com/aktiwers/bolli-dr/tree/efcdf04991e726bfd9cf241499e9430f65e43193)) is the spec. The native app
(`native/`, Rust, armv7 glibc 2.28, webosbrew's SDL3 linked in, the TV's SDL2 as fallback) must do everything it does.
Tick items off here as they land on the TV, with the commit that did it.

## Architecture (decided)

- **Video:** the TV's media server (`com.webos.media` load → wait `loadCompleted` → play) into an SDL exported
  video window (`src/media.rs`, `src/luna.rs`). The Luna client must register as `com.webos.media.client.*`
  (the role file refuses anonymous callers). Do NOT `play` before `loadCompleted`. The NDL frame-feeding fallback
  (`player.rs`, `ndl.rs`, `ts.rs`, `aac.rs`, `symphonia`) is removed (it showed B-frame video choppily in low-delay mode).
- **UI:** since 0.10.0 webosbrew's SDL3 for webOS, linked statically (`vendor/sdl3`, downloaded by `build.rs`; `docs/sdl3.md`):
  GPU renderer, transparent where video shows; text drawn by fontdue on LG's fonts
  (`/usr/share/fonts/LG_Smart_UI-{Regular,SemiBold}.ttf`); WebP through the TV's libwebp (dlopen), JPEG/PNG by Rust decoders.
  If SDL3 does not start, the TV's own SDL2, SDL2_ttf and SDL2_image are dlopened instead (the 0.9 drawing; `src/sdl/`).
- **Data:** DR's API (`https://api.drtv-platform.dr.dk/api`, `device=web_browser&lang=da&geoLocation=dk`; the old `production(-cdn).dr-massive.com` until 0.11.2, issue #1), port of
  `src/dr/api/*.ts`. HTTP via `src/net.rs` (rustls). Persistent state: a JSON file in the app's data dir
  (the web app's versioned localStorage keys).
- 1920x1080 logical canvas.

## What has run on the TV

The "pending TV test" tags below date from phases built without TV access (0.4.0 to 0.10.0). The maintainer has since used the
app on the CX (0.10.x); only what that evidence shows is marked verified, everything else keeps its tag until a recorded
test (`docs/tv-test.md`) confirms it:

- **Verified (0.10.x, the maintainer's use and the app's log):** the SDL3 build starts on the GPU renderer (`sdl3: renderer opengles2,
  output 1920x1080, vsync true, panel 3840x2160, refresh 120 Hz`); a title starts and plays through the media server
  (`start: ... ok->picture 1376 ms`; on-demand playback needs the login, so the login on a real DR account worked too); the series features (where am I, badges, episodes shelf, next episode); scrubbing with
  the preview card (log: 159 keyframes of 640x360 loaded, seek and play ok).
- **Not confirmed yet:** the Min liste button and Markér som set (0.8.1), the Om page and its commit line (0.10.2), the
  decode time of one keyframe on the TV's CPU (not in the log lines read), LIST and GUIDE on the real remote (below).
- **Unknown key seen on the CX with SDL3:** `unknown key: scancode 20369 keycode 0x40000171`. That is SDL3's scancode 369,
  `SDL_SCANCODE_WEBOS_CURSOR_HIDE` (the Magic Remote pointer hiding, delivered as a key: SDL-webOS `SDL_scancode.h`), so it is
  not LIST or GUIDE. It is left unmapped on purpose (harmless); 20368 is the matching show event. LIST's scancode is still
  unmeasured.

## Checklist

### Core / shell
- [x] App launch, window, fonts, remote keys, Back exits (0.1)
- [x] Live channels from DR's list `/liste/drs-kanaler-x37bp` (155156 on the old backend), zap CH+/CH−/arrows/digits (0.3)
- [x] View stack + focus model (rows of tiles, menu), `push/popView/back` like `main.ts` (0.4.0, e368c6f; pending TV test)
- [x] Theme (`dr/ui/theme.ts`): colours, sizes, tile/row layout (`dr/ui/tile.ts`, `dr/ui/row.ts`) (b5ac009; pending TV test)
- [x] Image loading + cache (tile artwork), async with placeholders (80e87ee, b5ac009; pending TV test)
- [x] Section menu (Forside, Live, Guide, Søg, Konto, Indstillinger) — `main.ts` `section/switchSection` (e368c6f; all six built:
  Live and Guide 2e23ba9, Søg d2d1421, Konto and Indstillinger 749ff9a; merged in ada262e, d7a140c; built, pending TV test). The web
  app's menu is Forside, Live, Kategorier, Børn, Søg: Guide/Konto/Indstillinger are this app's own sections (the web app's login
  and settings are pages on the logo's list)
- [x] Key help overlay (`dr/ui/keyhelp.ts`: `ui/keyhelp.rs` draws `misc::keyhelp::HelpContent`, both remotes) and colour keys / key
  routing (`App::route_global` = `route` of main.ts up to the panel: colour keys off, help takes keys, GUIDE, red = fresh start,
  green = Mit indhold (`/mit-indhold` key page; logged out: the login on top, then on to Mit indhold, `Action::Login` /
  `AfterLogin::MitIndhold`, d7a140c), yellow = Søg, 8/9 = Dokumentar / Nyheder key pages) (d2d1421, ada262e, d7a140c; built,
  pending TV test). Indstillinger › Fjernbetjening › "Vis fjernbetjeningen" opens the key help (`Action::KeyHelp`, d7a140c).
  GUIDE / LIST / held OK / info panel (gaps branch, built, pending TV test): `Key::from_sdl` is table-driven (`misc/sdlkeys.rs`:
  measured CX keys, LG-private codes incl. the Magic Remote CH rocker 480/481, and the web app's codes 458 GUIDE / 1056 LIST as
  *unmeasured candidates*; every unknown key is logged once at info level as `unknown key: scancode N keycode 0x..`, and
  `<data dir>/keys.conf` (`list=N` / `guide=N`) binds the real ones without a rebuild); KEYUP events and the auto-repeat flag feed
  `KeyInput` through `keys::KeyPump` (OK held 500 ms = `Key::Hold` on the Google TV remote setting, a lost key-up is let go after
  1.5 s); the held-OK panel is `views/holdpanel.rs` (Åbn / Afspil, Tilføj til Min liste, Markér som set / ikke set on the detail page, Fjern fra ...) over the generic
  `InfoPanel<A>`, routed at the shell (`panel_open` in `route_ctx`), on Forside/pages, grids, detail and Søg (fb7dc02, fea34bd)
- [x] Toasts (`misc::toasts::Toast`, single slot 3.5 s, frosted look as `#toast`; `ctx.toast` / `Action::Toast`) and network-down handling
  (`shell.rs` system thread subscribes `com.palm.connectionmanager/getStatus` + 2 s recheck while offline; "Ingen
  internetforbindelse" screen over the app, Back leaves; online again refetches the channels) (d2d1421; pending TV test: whether the
  app's bus name may call the connection manager, see the `net:` log lines). Network back (fb7dc02; built, pending TV test): the
  channel list and the live schedules are fetched again, every screen that failed to load retries (`View::network_back`, default
  = `retry`; the Live/Guide previews start again and a channel given up on retunes, a failed on-demand title retries)
- [x] Screensaver (`core/screensaver.ts`): `shell.rs` registers `registerScreenSaverRequest` under a unique client name and answers
  each request `ack = !watching` (watching = media status "spiller"), cancels on exit (d2d1421; pending TV test: `screensaver:` log lines)
- [x] Red = `freshStart` (`App::fresh_start`: every screen built afresh, the live stream stopped and the hub started anew, Forside
  with the focus in the menu, the login stays) (d2d1421, ada262e; built, pending TV test)
- [x] Hide/unhide app (fb7dc02; built, pending TV test, research in `docs/lifecycle-keys.md`): LG's SDL application events
  (`SDL_APP_WILL/DIDENTERBACKGROUND/FOREGROUND`, window hidden/shown) become `Edge`s (`lifecycle.rs`); hidden: the key help closes, a
  live channel stops, an on-demand title is paused, nothing is drawn, OK's release is forgotten; back: the live picture starts again
  at the live edge, the tick catches up; hidden an hour with nothing playing: the screens are built afresh (`FRESH_MS`). A
  relaunch while running is a return to the foreground (LG's SDL raises the window and never hands the parameters on). Behind a
  full-screen player for 10 s the app lets go of the pictures not in sight on the screen Back returns to (`Images::release_before`)

### Pages (`dr/views/page.ts`, `grid.ts`, `api/catalog.ts`, `api/cache.ts`)
- [x] Front page `/` and any page path (`/page?path=`), rows of lists, 5-min cache (8e6e472, e368c6f; pending TV test).
  The login's rows (Se videre, Min liste, recommendations) are in the Account section below. Forside is kept for the next start
  (`api/kept.rs`, `PageView::keeping`: saved 3 s after the page was last idle with the tiles of its first 8 rows, drawn at once
  at the next start, DR's page then freshens it; other rows than the stored page: rebuilt while hidden) (7c5ead9). `prefetchSoon`:
  the focused tile's detail / link / list page is fetched once the focus has rested 400 ms (`prefetch.rs`), with its backdrop
  when `MemAvailable` is at least 160 MB, and Afspil's playback info and HLS playlists (a58b8ab); built, pending TV test
- [x] Grid view for a whole list (paged `/lists/<id>`) (e368c6f; pending TV test)
- [x] Category pages: the Kategorier (`/kategorier`) and Børn (`/ramasjang`) sections, between Live and Guide in the menu, rebuilt on login change; keys 8/9 open Dokumentar / Nyheder as pages (873ce4f; built, pending TV test)
- [x] Seasons/series/episode pages (`/saeson/...`, `/episode/...`, `/program/...`): the detail view below (03cfd65; pending TV test)

### Detail + VOD (`views/detail.ts`, `player/vod-player.ts`, `api/playback.ts`, `player/choices.ts`)
Phase B, 0.5.0, built and unit-tested on the host only (the TV was off limits): every item is "built, pending TV test".
- [x] Detail view: backdrop, title, meta line, description, Afspil / "Afspil afsnit N", zones with Up/Down (`views/detail.rs`,
  03cfd65; pending TV test). The web app has one button; resuming is automatic (toast "Fortsætter fra ..."), "Start forfra" is in
  the player menu. Logged out, Afspil opens the
  login on top instead (`Action::Play`, as `playItem`; d7a140c). The held-OK panel: see the key routing above. LIST = add to Min liste: see the Account section
- [x] Episode list / seasons: the season's episodes as a row starting at the open episode, season tabs (fetched once the focus
  rests, 300 ms), progress bars from the resume store, the page's own rows (03cfd65; pending TV test)
- [x] Where am I in the series (0.8.0, beyond the web app; design `docs/series-nav.md`, rules in `core/src/series.rs`): a series
  page opens on the season last watched (store key `seriesAt`) and moves on after a finished one; Afspil says "Fortsæt afsnit 5  ·
  12 min tilbage" / "Afspil afsnit 6" / "Se afsnit 1 igen" (a single title: "Fortsæt  ·  …" / "Se igen"); the row starts at
  that episode with a badge (Fortsæt / Næste), finished episodes get a check, the meta line counts them ("3 set"). Player: the
  line over the title says "Testdrama  ·  Sæson 3  ·  Afsnit 4 af 10", Up with the bar showing raises the season's episodes shelf
  (`views/shelf.rs`: Spiller nu, season tabs, OK plays; also the menu's "Alle afsnit"), the end card says "Næste sæson: afsnit 1"
  when it rolls over. Host-tested; used on the TV in 0.10.x (see "What has run on the TV"); the smoke run's recorded check is still a pending TV test
- [x] VOD playback via media server: `/videos?` → `choose` → DRM check of the master (`check_hls`) → `Cmd::PlayVod`, next stream
  (HLS, MP4, archive) on a media error, "Denne titel kan kun ses i DR's egen app." for DRM (03cfd65; pending TV test — whether the
  media server plays DR's fMP4 master with its separate audio is the big unknown, see `docs/vod.md` "Unverified")
- [x] AES-128 HLS via local decrypting proxy (`hlsproxy.rs`: 127.0.0.1, decrypts DR's `/encrypted/` fMP4 HLS per segment, init section clear; the media server alone fails with "AV Type Not Founded") (built, pending TV test)
- [x] OSD: title, progress bar with seek marker, elapsed/duration, keys line, quality tag, description on Up/Blue, auto-hide 5 s
  (stays while paused / seeking / at the end / on a problem / menu open) (`ui/osd.rs`, b1913f4 + 03cfd65; pending TV test)
- [x] Scrub (0.9.0, beyond the web app; design `docs/scrubbing.md`): Left/Right hold the picture and move a target marker in
  growing steps (10 s, 30 s, 1 min, 2 min; `core/src/scrub.rs`), the keyframe at the target shows over the marker (DR's HLS
  I-frame playlist decoded with OpenH264, AES-128 titles too; `core/src/thumbs.rs`, `views/scrub.rs`), ONE seek when the presses
  rest 1 s or on OK/▶ and then it plays (also from pause), ⏸ seeks and stays paused, Back undoes; OK pause/play otherwise; the
  position between the media server's reports is carried on by the clock. Host-tested (decoder on real DR keyframes on the
  M1 Mac mini); worked on the TV in 0.10.x (159 keyframes of 640x360 loaded, seek and play ok); still a pending TV test: the decode
  time on the TV's CPU, the media server's seek while paused then Resume
- [x] Player menu: Undertekster, Tilgængelighed (where DR has versions), Start forfra, Næste afsnit, Gå til programsiden
  (`ui/pmenu.rs`; pending TV test). No quality group: the web app has quality in Indstillinger only
- [x] Subtitles (WebVTT) on the overlay: `SubtitleTrack::text_at_ms`, each line on a dark box, raised above the bar while it shows
  (`ui/subs.rs`; pending TV test)
- [x] Hold paused for 60 s after Back (`vodhold.rs`, `LEFT_MS`; 8d6c45d; built, pending TV test): Back from a title whose picture ran
  pauses it on the media server instead of stopping it; playing it again within the minute sends `Cmd::Resume` (no resume toast); a
  load of anything else, a stop or the minute ends the hold; if the TV let the pipeline go, it is loaded afresh at that position
- [x] Resume position (30 s / last minute rules), watched at the end or within the last minute (`playstate.rs`: `StoreResume`, the 300
  latest titles in the store's `resume` key, filled from DR's `/account/profile/watched` when logged in) (3b3edaa; pending TV test)
- [x] Next episode: DR's `/items/<id>/next` (works logged out), else the next in the season; end card with a 10 s countdown, OK
  plays now (pending TV test). Across a series' last episode only DR's answer counts
- [x] Reporting the position to DR with the login (`playstate::report_to_dr` = `Account::report_position`, profile token, renewed after a
  401; "Se videre" is fetched again on every screen once the player has closed) (3b3edaa, 749ff9a; pending TV test)
- [x] Related (`/related?`): logged in, `catalog::get_related` asks DR's non-CDN host with the login (3b3edaa; pending TV test; logged out
  DR still answers 401, so no suggestion shows). Playback lookups logged in: `/account/items/<id>/videos` with the account token
  (`session::LoginSession`), anonymous `/items/<id>/videos` otherwise (3b3edaa)

### Live (`views/live.ts`, `player/live-player.ts`, `views/guide.ts`)
Built on the host only (no TV access): every item is "built, pending TV test", see `docs/live-guide.md` "The UI layer".
- [x] Live view: channel list with logos, now/next + progress from `/schedules?`, preview of the focused channel in the box
  (150 ms debounce, `Cmd::Play` into the exported video window moved to the box), thumbnail until the picture runs, "MERE"
  panel (+ blue key), the shelf of earlier/coming programmes, DRTV Ekstra off-air text (`views/live.rs`, `views/livehub.rs`,
  `views/live_panel.rs`, 2e23ba9; pending TV test: placing the exported window with `SDL_webOSSetExportedWindow(id, full,
  box)`, that the video scales into the box)
- [x] Full-screen live player: info bar on zap/OK/Up, CH+/CH− (skips off-air), number keys 1-4, menu (subtitles, DR1syn,
  Se fra start, Gå til programsiden), fallback ladder, "Kanalen kan ikke afspilles lige nu" (`views/live_player.rs`, 2e23ba9;
  pending TV test). The stall watch (frozen 4 s: reload at the live edge, again within 60 s: the next stream; never when the media
  server reports no moving position) and `noteZap` timing (`zap DR1: 1234 ms` in the log): `livewatch.rs`, b38c39d; hide/unhide: see Core
- [x] Start over / restart programme on live channels: `StartOver` → the VOD player at 0 (`VodPlayerView::starting_at`, 2e23ba9;
  pending TV test; logged out the login opens first, `Action::Play`, d7a140c)
- [x] Programme ended → refresh, clock: `LiveHub` tick (30 s +1 s), 5-minute and programme-ended refresh, `live` key saved/restored
  (2e23ba9; pending TV test)
- [x] Guide (EPG grid), open programme / event from guide: time grid, now line, window slide, pinned titles, preview,
  OK = pick (toast when it airs / live / on demand), blue = panel (`views/guide.rs`, 2e23ba9; pending TV test)
- [x] Schedules' image format follows `catalog::set_webp` (`schedules::tile_format`, 2e23ba9)

### Search (`views/search.ts`)
- [x] On-screen keyboard (æøå, Slet/Ryd/Mellemrum), query line, debounced `/v2/search?` on a worker, A–Å letter row before two
  characters, results as rows (Serier / Film / Programmer og afsnit), status texts, OK opens via `Action::Open` (`views/search.rs`,
  d2d1421; built, pending TV test). LIST on a result = Min liste (`ListActions::list_key`: the login hint logged out, else DR on a
  worker and its toast; the search cache is cleared on login/logout) (d7a140c). Not yet: LIST's scancode (unmeasured), held OK,
  voice (the TV cannot listen)

### Account (`api/auth.ts`, `views/account.ts`, `ui/qr.ts`)
Phase UI-account, built and unit-tested on the host only (no TV, no real DR account): every item is "built, pending TV test".
- [x] Device login in the Konto section (`views/account.rs`): code, URL text, QR drawn from `qr.rs` rects, countdown, "Ny kode", expiry /
  denied / error texts, a code reused when coming back within its minutes (`Auth::resume_login`); the saved session is renewed at
  start and hourly (`keep_alive`); DR ending the login toasts `auth::text::ENDED` (749ff9a; pending TV test)
- [x] Logged in: profile name, "Mit indhold" (`/mit-indhold`), "Min liste" and "Se videre" as grids, "Log ud" (second OK within 4 s)
  (749ff9a; pending TV test). Forside gets the login's rows (`/page` from DR's non-CDN host: Se videre, Min liste, recommendations,
  "Se alle" for the user's lists), rebuilt on `LoginChanged`; rows refetch on `RefreshPersonal` (3b3edaa, 749ff9a; pending TV test)
- [x] Min liste: a plus/check "Min liste" button next to Afspil on the detail page (0.8.1, below), and LIST on a tile (detail, page, grid), 0 twice on a
  "Se videre"/"Min liste" tile removes it, tiles come and go on every screen (`PersonalEvent::ListChanged`) (749ff9a; pending TV test).
  LIST's SDL scancode is unmeasured (candidate 1056 in the table, see Core; `keys.conf` binds the real one)
- [x] Persistence at start: `session::init()` opens the store (`$KANAL_DATA_DIR`, else `/media/developer/dk.kanal.tv-data` on the TV,
  `src/datadir.rs`; the app runs as a jailed user that cannot write `$HOME`, so until 0.10.1 the data was in `/tmp` and lost at a
  reboot; persistence across a TV reboot of the new dir is unverified, see `docs/account.md`), wishes and resume positions are store-backed (3b3edaa)

### Settings (`views/settings.ts`)
- [x] Indstillinger section (`views/settings.rs`): Live-siden, Fjernbetjening (incl. "Vis fjernbetjeningen": opens the key help),
  Farveknapper (LG remote only), Undertekster, Tilgængelighed, Kvalitet, OK på et afsnit (beyond parity, 0.7.2), Tema, Om; saved at once in the store (the players, the live
  player included, read the same wishes: `playstate::live_wishes`); Live-siden = what the Live section is, the channel list or the
  Tv-guide (`App::section("live")`, rebuilt on change; the Guide section is always the guide) (749ff9a, d7a140c; built, pending TV test)

### Beyond parity (the TV app does better than the web app; not in `src/`)
- [x] One-press play (0.7.2): OK on a tile that is a single playable title (kind episode, program or movie) or on any tile in
  Se videre starts playback at once, through the same login gate as Afspil (`catalog::plays_on_ok`, `App::open_tile`), instead of
  opening the programme page first. Series, seasons, links, lists ("Se alle"), channels and events keep opening as before. Held OK
  on such a tile: Afspil, Åbn programside, Tilføj til Min liste, Fjern fra ... (`holdpanel::tile_open`); the player's menu
  "Gå til programsiden" still opens the page (`Action::OpenPage`). Indstillinger › "OK på et afsnit" (store key `okOnEpisode`):
  "Afspil med det samme" (default) or "Åbn programsiden" (the web app's behaviour). Built; the smoke test's title hunts cover both ways (OK on the tile, the page's Afspil), the setting by hand (docs/tv-test.md). See `docs/vod.md`.
- [x] Start-up timing (0.7.2): one log line per playback start, VOD and live zaps, from the key press to the first picture:
  `start: <title> ok->picture N ms (prepared|cold, fetch N ms, load N ms, loadCompleted N ms)` (`core/src/starttiming.rs`; the
  prepared/cold label on VOD starts since 0.7.4). Built, pending TV measurement. See `docs/vod.md`.
- [x] Prepared starts (0.7.4): once the focus has rested 400 ms on a tile that OK plays (or on Afspil / an episode), the playback
  info is fetched and the HLS master and variant playlists are checked in the background, within the backdrop's memory gate; one
  prepared start is kept, the newest wins (`core/src/prefetch.rs` `StartRest`, `PreparedStart`; `App::prefetching`,
  `DetailView::prepare_now`). One-press then skips both round trips; the start line says `prepared` or `cold`. Built; the smoke
  test's hunts assert the line and report prepared against cold (docs/tv-test.md).
- [x] Resume from DR's positions (0.12.0, `core/src/playstate.rs`, `docs/account.md`): logged in, DR's `/account/profile/watched`
  map (UUID -> position, `isFullyWatched`, `lastWatchedDate`) is merged into the local resume store at start, at login, when the app
  comes back to the front, when a title starts and after a report; the local store stays the cache. Per title the newer value wins:
  every local entry carries the time it was true (this device's clock for the player's and Markér's writes, DR's date for what DR
  sent), a DR entry dated before it does not overwrite it, an entry without a date from DR does (as before). DR's history longer than
  the 300 titles kept: the newest 300. Positions are still reported as before. A title half-watched on the phone or dr.dk resumes on
  the TV with the toast "Fortsætter fra ...". Built, pending TV test (log: `resume: DR's watched map, N titles`)
- [x] "Mere som dette" on detail pages (0.12.0, `core/src/related.rs`, `docs/account.md`): logged in, the page asks DR's
  `/items/{uuid}/related` (a season asks about its series) and shows the answer as one more row under the page's own, without the
  page's title and series, at most 24, posters when most are series or films. Logged out nothing is asked (DR answers 401) and no row
  shows; an error or an empty answer hides it too, only the log says so. A page that has such a row from DR keeps its own. TV
  detail view and desktop detail screen. Built, pending TV test (log: `detail <path>: related, N titles`; logged in only)

## Remaining gaps (what the web app does that the native app does not, yet)

Everything ticked above is built and unit-tested on the host (741 tests in `cargo test --release --workspace`, 5 more run against DR with
`--ignored`) and cross-builds for armv7. The TV last ran it in 0.10.x (see "What has run on the TV": what that confirmed is marked,
the rest of the tags stand). The `jf/native-gaps` branch closed the parity gaps of 0.6.0 (all "built, pending TV test"):
hide/unhide + relaunch, Kategorier/Børn, saved Forside, prefetch, held OK + info panel, hold-paused-60s, live stall watch + zap
timing, network-back retry, LIST/GUIDE key table. What is left:

- **Needs a TV to settle** (each has a log line to read): the SDL scancode of LIST (`unknown key:` lines; the table's 1056 is a
  guess; bind the real one in `keys.conf`; GUIDE arrives as SDL3's WEBOS_GUIDE, mapped to 458 by `sdl/events3.rs`, not yet pressed in a log read here), whether LG's SDL sends `SDL_APP_*` events when the app is hidden (`sdl event
  0x103..` and `app hidden/shown` lines; the webOS 4 Home ribbon does not background an app at all) and whether window-event sub-events sit
  at byte 12 on LG's layout, whether the media server reports `currentTime` for live (else the stall watch stays silent) and keeps a paused
  title loaded for a minute (`vod ...: continues at ... ms without loading` or `the held title is gone`), the auto-repeat of a held OK
  (Google TV setting), the `prefetch:`/`pictures let go` memory lines.
- **Not ported**: the next episode held paused during the end countdown (the media server has one pipeline), the Live section's key-help
  place names when it shows the guide, the focused channel kept when Live-siden rebuilds the Live section, a relaunch's launch
  parameters (only a hook on a pointer slot of LG's SDL reads them; absent on webOS 4-6), freshened rows of the kept Forside go in at
  once (the web app waits until they are out of sight).
- **Unverified on the TV** (nothing in the logs read says otherwise): the exported video window into the Live box, DR's AES-128 titles
  via the proxy on the media server (the scrub log shows a title playing and seeking, not which kind), the connection-manager and
  screensaver Luna calls under this app's bus name, persistence of the store across a reboot, WebP artwork, Min liste, Markér som set, Om.
- **Warnings left**: `misc/sdlkeys.rs` `is_candidate` is unused (dead-code warning).

## UI API (how a phase plugs in a screen)

Code: `src/app.rs` (the shell, = `main.ts`), `src/ui/` (framework), `src/views/` (screens), `core/` (the `kanal-core` crate shared with the desktop app: `api/` DR's API, `live/`, `misc/` models, settings, session, store, hlsproxy; see `core/README.md`).

- **A screen** implements `ui::view::View` (= `core/view.ts`): `draw(ctx)` every frame it is in front,
  `key(ctx, Key) -> bool` (true = used; unused keys go to the shell: Up at the top of a section goes to the menu,
  Back pops / goes to Forside / exits, digits 1-4 channels, 5 Live), and optional `update(ctx)` (every loop turn
  while in front: poll jobs, timers), `show/hide`, `at_top`, `menu_hidden`, `set_focused` (false while the menu has
  focus: draw no focus), `transparent` (true: the surface is cleared see-through, the video plane shows), `retry`
  (OK after a failed load).
- **Opening things**: a view never touches the stack itself; it queues an `Action` with `ctx.act(..)`:
  `Action::Push(Box::new(MyView::new(..)))` puts a screen on top, `Action::Back`, `Action::Open(item)` (the shell's
  `open_item`, = `openItem`: grid / channel / link page / detail; programme pages are a `DetailView`; only a live
  event that has not started toasts "Programsider kommer snart."),
  `Action::Zap(index)` (live channel), `Action::Toast(text)` / `ctx.toast(text)`, `Action::Play` / `Action::Login` (see Login gates).
- **A new section**: add it to `SECTIONS` and `App::section()` in `app.rs` (built on first visit, kept alive).
- **Background work**: `let p = ctx.jobs.run(move |net| api::...(net, ..))` returns a `jobs::Pending<T>`; poll it
  in `update` (`p.poll() -> Option<Result<T, String>>`). API GETs go through `api::cache::cache().cached(url, ttl,
  map, load)`. The loop sleeps (`SDL_WaitEventTimeout` 50 ms) when nothing moves: a finished job wakes it
  (`jobs::wake()`), and an animation must call `ctx.animate(duration)` to keep frames coming.
- **Drawing** (`ctx.gfx`, 1920x1080 screen px; the web app's 1280x720 sizes x1.5, constants in `ui/theme.rs`):
  `fill`, `round_fill(rect, radius, colour)`, `round_ring` (focus ring), `round_corners` (rounds an image on a plain
  ground), `gradient_v/h`, `image(tex, rect, alpha)`, `text(font, s, x, y, colour) -> width`, `text_in` (centred in a
  line box), `measure`, `fit` (ellipsis), `wrap(font, s, w, max_lines)`. Fonts: `gfx::font(size, bold)` (LG Smart
  UI Regular/SemiBold), theme constants `F_*`. Colours: `gfx::white(a)`, `black(a)`, `rgba(..)`.
- **Images**: `ctx.images.get(url) -> Option<(tex, fade)>` in draw (queues it, newest first), `prefetch(url)` for
  what comes next; `file://` paths work too. URLs from `theme::tile_image`, `theme::banner_image`,
  `catalog::image_url(src, w, h, format)` (JPEG; PNG for logos with transparency).
- **Tiles and rows**: `ui::tile::draw_tile(ctx, item, kind, x, y, focus 0..1, alpha)`; `ui::row::RowView` (a row
  that loads its items, scrolls and lifts the focused tile); `ui::anim::Anim` for transitions.
- **A full-screen player / media commands**: `ctx.media(Cmd::..)` sends to the media server at once (same queue as the shell's live
  commands, so order is kept); read `ctx.live.status` (state, position/duration ms, paused, ended, error). A player view is
  `transparent()`, pushes with `Action::Push`, starts in `show()` and sends `Cmd::Stop` in `hide()` (the shell pops it on Back).
  The shell's `push` runs `sync_video` (stops Live) *before* the new view's `show`, so a player that starts in `show` is not
  stopped by it. `Status` can be stale right after a command (the media thread picks it up within 20 ms): `views/player.rs`
  `Gate` waits for `state == "indlæser"` (or 1.5 s) before it believes `ended`/`position`.
- **Shared widgets**: `ui/widgets.rs` (`ButtonRow`, `draw_button`, `draw_bar` with a seek marker, `draw_check`), `ui/pmenu.rs`
  (`PlayerMenu<T>`: groups, check marks, scrolls when long; pick returns your id), `ui/osd.rs` (`OsdTimer`, `OsdContent`,
  `osd::draw`, bottom-anchored `layout`), `ui/subs.rs` (cue text on boxes, raise above the bar). Detail: `DetailView::new(path)`
  (`View::path()` lets the shell skip opening a page already in front); player: `VodPlayerView::new(item, playlist)`.
  `RowView::set_focus(ctx, i)` focuses a tile without the scroll animation. More view hooks: `network_back` (default `retry`),
  `foreground` (the app is back in front), `left_by_back` (Back popped it); more actions: `Action::Prefetch(Option<Item>)` (focus on a
  tile) and `Action::Hold(PanelContent<HoldAction>)` (the held-OK panel).
- **Play state**: `playstate.rs`: the user's wishes (= the saved settings, `wishes()` / `change_wishes`; `live_wishes()` for the live
  player), the resume store (`StoreResume`, in the store), the playback cache, `report_to_dr`, `sync_watched`.
- **Account**: `session.rs` (`session::init()` at start; `get()`, `logged_in()`, `settings()`, `store()`, `LoginSession`), `views/account.rs`
  (Konto, also pushed by `Action::Login`), `views/settings.rs`, `views/personal.rs` (`ListActions`: LIST / 0 on a tile; give a view one
  and call `list_key` / `remove_key` / `update`). The shell hands `PersonalEvent`s to every screen (`View::list_changed`,
  `refresh_personal`); `login_changed` rebuilds Forside and clears the caches and `views::search::searcher()`.
- **Login gates**: `Action::Play(player)` for an on-demand player (logged out: the login on top, nothing played after it, as
  `playItem`), `Action::Login(Some(AfterLogin::MitIndhold))` for the login with a way on (as `openAccount(cb)`); one login page at a
  time on the stack (`App::open_account`).
- **Shell pieces** (`src/shell.rs`, `ui/keyhelp.rs`, `ui/overlays.rs`): `ctx.toast(text)` raises the single-slot toast (also from
  players); `Action::KeyHelp` opens the key help (Indstillinger › Fjernbetjening); `Key::misc()` maps the shell's key to
  `misc::keymap::Key`; `App::route_global` / `open_help` / `fresh_start` / `leave_players` / `open_key_page`.
- **Live**: `ctx.live` (`LiveState`: channels, the media server's `Status`, `video` = where the video window shows). The
  live data and stream are the shared `LiveHub` (`views/livehub.rs`); the Live and Guide views play their preview through
  it, `LivePlayerView` full screen, and `App::sync_video` sends `Cmd::Stop` when none of them is in front.

## Working on it

- Build: `cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.28` (PATH needs zig, see
  the README's build section), package `bun scripts/package.ts` (`native/dist/dk.kanal.tv_<version>_arm.ipk`), install via HBC.
  Serve the IPK over HTTP and install it with the Homebrew Channel or webOS Dev Manager (README: Install).
- TV: a `tv` CLI of your own (`TV_BIN`; install, launch, close, keys, shot, run, sh; it knows the TV's address). Log: `/tmp/kanal-tv.log` on the TV.
  Screenshots don't show the video plane.
- Don't leave the TV in a different state: note the foreground app first, restore it after.
- One-command TV smoke test (only when a TV test is wanted): `bun scripts/tv-smoke.ts` (`--dry-run` first); which items it
  covers and what needs eyes: `docs/tv-test.md`. Unit tests with a fake `tv`: `bun test scripts`.
- Unit-test pure logic (`cargo test --release`), commit per feature, push.
- Crates instead of hand-rolled code (`jf/native-crates`): `jiff` (Danish time/DST and ISO parsing; only Europe/Copenhagen
  is compiled in, `jiff::tz::get!` with feature `static`, no tzdb on the TV needed; the whole bundle, feature
  `tzdb-bundle-always`, cost ~40 KB more), `m3u8-rs` (HLS parse + the proxy's playlist rewrite; it forgets whether EXT-X-KEY or
  EXT-X-MAP came first before a segment, and reads `METHOD=NONE` without IV as an unknown tag (its IV check is inverted),
  so `hlsproxy::rewrite_media` reads the key/map order from the text and treats an unknown `X-KEY` as NONE), `tiny_http`
  (proxy server; no Connection header sent, Content-Length forced with `with_chunked_threshold(usize::MAX)`), `percent-encoding`
  (`encodeURIComponent` once in `api::http::url_encode`, the proxy's `u=`/`k=` values), `url` (relative-URL resolution
  with dot segments). The NDL fallback player (`player.rs`, `ndl.rs`, `ts.rs`, `aac.rs`) and `symphonia` are gone.
- Cross-building needs rustup's toolchain first on PATH (`~/.rustup/toolchains/stable-aarch64-apple-darwin/bin`):
  Homebrew's rustc has no armv7 std (`can't find crate for core`).
- Phase B (0.5.0, detail + VOD player) was built and unit-tested on the host only as well; the checks that matter on the TV:
  a title plays (log lines `vod <id>: ...`, `load`, `loadCompleted, play`), seek/pause/resume, subtitles in time, Back returns
  to the detail page, Live still plays after leaving the player. `cargo test --release -- --ignored` resolves a real episode
  (`live_episode_resolves_to_a_playable_stream`).
- Phase A (0.4.0) was built and unit-tested on the host only: the TV was off limits at the time, so every Phase A
  item above is "pending TV test" (screenshots of Forside + grid, and a log of live playing after going back to Live).
- The TV's SDL2_image is 2.0.x (`libSDL2_image-2.0.so.0.0.1`); its WebP loader is not built in ("WEBP images are not
  supported"), so artwork is requested as JPEG (`Format='jpg'`), as the web app does on old engines.
- Memory: the TV showed ~330 MB available (swap in use); artwork textures are capped at 64 MB (a 1080p banner is
  6.5 MB, a tile 0.3 MB), least recently drawn first.
- Image requests and eviction age by drawn frames, not loop turns: the loop sleeps while idle, and a visible image
  must not count as stale because nothing was drawn.
- DR's front page sends most rows without items (`next` = `/lists/<uuid>?page=2&page_size=24`, its page 1 loaded); the row
  fetches them when it comes within two screens. `cargo test --release -- --ignored` checks the port against DR's
  live API from the Mac.

## Min liste button and Markér som set (0.8.1, beyond the web app; built and unit-tested on the host, not tried on the TV)

- [x] The detail page's Min liste button shows whether the page's title is on Min liste: a plus and "Min liste", or a check and
  "På Min liste" (`core/src/mylist.rs`; icons drawn as shapes in `ui/widgets.rs`, `ButtonRow::add_icon`, width fixed by the wider
  label). DR is asked in the background when the page opens and is shown again (`Account::on_list`: DR's whole map, cached a
  minute); OK on the button switches at once and adds or removes (a failure turns it back with a toast; the removal's toast is
  `"X" er fjernet fra Min liste`); LIST does the same on the page's own title; `ListChanged` (the held-OK panel, the Min liste row)
  and `RefreshPersonal` keep it in step while the page is open. Logged out: a plus, and a press says to log in.
- [x] Held OK on an episode tile, on the buttons of a single title or film (and on a season's Afspil: the season) offers
  Markér som set (not finished) and Markér som ikke set (finished or part watched) (`core/src/marking.rs`, `panel::marking_buttons`).
  The mark is kept at once in the resume store (seen = position at the end and fully watched, not seen = position 0), so the check,
  "x set", the Fortsæt/Næste badge and Afspil change at once (`View::watched_changed`); logged in, DR is told (`Account::mark_watched`:
  seen = the position is the duration, not seen = position 0 and off Se videre; then `RefreshPersonal`). Unverified against DR: that a
  position of 0 clears DR's fully-watched flag (DR's map is merged into the store at the next sync). The panel's buttons wrap to a second row.
