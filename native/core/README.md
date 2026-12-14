# kanal-core

The platform-independent core of Kanal, shared by the webOS TV app (`kanal-tv`, SDL3 with the TV's SDL2 as fallback, in `native/`) and the
desktop app (`kanal`, GPUI, in `desktop/`). Kanal is a Rust rewrite of [Bolli DR](https://github.com/aktiwers/bolli-dr)
by aktiwers, whose TypeScript source (`src/` at the repository root) this core is a port of; see the [root README](../../README.md)
and [ACKNOWLEDGEMENTS.md](../../ACKNOWLEDGEMENTS.md). GPL-3.0-only. Everything that is not a screen toolkit, a TV service (Luna) or the TV's media server: DR's API, the models
behind the screens, the HLS proxy, the JSON store, the clock in Danish time. Lib name `kanal_core`, edition 2024, no
SDL / libloading / Luna. HTTPS is rustls (no OpenSSL). Tested on macOS (`cargo test -p kanal-core`); only std and
portable crates, so Linux x86_64 / aarch64 (Wayland desktop) build the same.

    [dependencies]
    kanal-core = { path = "../native/core", default-features = false }   # desktop crate: no HLS proxy
    # add features = ["test-util"] under dev-dependencies for test helpers

Features: `hlsproxy` (default, the TV app uses it) builds the local decrypting HLS proxy and its `tiny_http` / `aes` /
`cbc` dependencies; a host whose player decrypts AES-128 HLS itself (AVPlayer, hlsdemux2) leaves it out with
`default-features = false`. `thumbs` (default, both apps) is the scrub preview; its H.264 decoder is one of
`h264-source` (OpenH264 compiled in from source through `openh264-sys2`, decoder only, so a C++ compiler is needed; the
apps' local builds) or `h264-cisco` (Cisco's own OpenH264 library downloaded at the user's request and loaded at run
time, `h264::cisco`; the desktop distribution build), or neither (no preview picture; the TV distribution build). See
[../docs/h264-variants.md](../docs/h264-variants.md). `safe-storage` (the desktop app) seals the login with AES-256-GCM
under a key from the OS keychain (`api::safe_storage`). `test-util` exposes test helpers.

## What the host provides (call once, at start)

| What | Call | Notes |
|---|---|---|
| Data directory | `session::init(&data_dir)` | Opens `<data_dir>/store.json` (login tokens, settings, resume positions, kept Forside) and loads the saved login. The desktop app passes `dirs::data_dir()/dk.kanal.desktop`. The dir is created on the first write. First call wins; later calls return the same `&'static Services`. |
| Log sink | `kanal_core::set_log_hook(fn(&str))` | One line per call, no newline. Without a hook log lines are dropped. |
| Repaint wake-up (optional) | `jobs::set_wake_hook(\|\| ...)` | Runs on a worker thread when a job finished (after `jobs::WOKE` is set). A GPUI app calls its `cx.notify()` / window-refresh channel from here; `jobs::take_wake()` reads and clears the flag for a loop that polls. |

`session::init` before anything else; before it (host tests) there is no login and settings/store live in memory.

## Threading

Blocking calls (HTTP, disk) never belong on the UI thread. Pattern:

```rust
let net = kanal_core::net::Net::new();                    // cheap to clone, shares the connection pool
let jobs = kanal_core::jobs::Jobs::new(net, 4);          // 4 worker threads
let mut page = jobs.run(|net| catalog::get_page(net, "/"));   // -> Pending<Page>
// each frame, on the UI thread:
if let Some(result) = page.poll() { /* Result<Page, String> */ }
```

`Pending::poll()` yields the result once (`Pending::none()` / `waiting()` for "nothing asked"). A lost job reports
`Err("job lost")`. Everything shared is `Send + Sync`: `Net`, `Store`, `Auth`, `Settings`, `Searcher`, `Cache`.
The models (`live::*`, `misc::search_model`, `vod::Reporter`, `lifecycle`, `prefetch`, `livewatch`, `vodhold::Hold`)
are plain single-threaded state machines: no clock, no network, every time-dependent call takes `now_ms` (ms; epoch
ms via `danish_time::now_ms()` where the epoch is meant). Drive them from the UI thread.

## Modules

- `api::catalog`: DR's pages and rows. `get_page(&Net, path) -> Page` (Forside `"/"`, detail pages, link pages),
  `get_row_items`, `get_list_page` (a row's "Se alle"), `get_next` / `get_related`, `Item`, `Row`, `RowKind`,
  `image_url(url, w, h, format)` for artwork at a size (`set_webp(true)` where the renderer decodes WebP). The page
  fetches go through `api::cache::cache()` (5-minute TTL, in-flight de-duplication) and use the login's pages when
  `session::logged_in()`.
- `api::schedules`: live channels (`channels(&Net)`), the guide (`GuideCache`, `fetch_guide`, `now_and_next`,
  `on_air`), logo and tile image URLs. `Fetch` is the trait to fake the network in tests.
- `api::search`: `Searcher::new().search(&net, term, logged_in) -> SearchResult` (own session id, 5-minute answer cache).
- `api::playback`: stream lookup for a title: `fetch_playback(http, session, id)`, then `choose(&Playback, &Wishes)`
  picks version/subtitles/stream (`Quality`, `Access`, `Subtitles`); `report_position`; `parse_master` / `pick_variant`
  for HLS variants. `session::LoginSession` is the `playback::Session` backed by the saved login.
- `api::auth`: DR's device-code login. `session::init(..).auth.begin_login() -> LoginHandle` (read `events` with
  `try_recv`: `LoginEvent::Code(DeviceCode)` to show, `uri_complete` as a QR via `qr`, then `Finished`); `cancel()` or
  drop to stop; `keep_alive()` renews hourly; `logout()`; `on_login_ended(cb)` (called from the worker thread).
- `mylist`: the programme page's Min liste button (plus/check state, toggle, follows `ListChanged`). `marking`: Markér som set / ikke set
  (offers, the local mark, the report to DR). `api::account`: Min liste, Se videre, watched positions, recommendations (needs the login). `api::kept`: Forside kept
  between runs for an instant first paint. `api::store::Store`: the JSON store (atomic writes); `store::global()`.
- `session`: `init`, `get()`, `logged_in()`, `settings()`, `store()`, and the `catalog::Item` / `account::Item` glue.
- `settings`: `Settings` (quality, subtitles, access, live page, colour keys ...), saved in the store under the web
  app's keys. `playstate`: resume positions (`resume()`), `wishes()` from the settings, `report_to_dr`, `sync_watched`.
- `live`: Live TV and the guide as UI-free models: `state::LiveState`, `nav::LiveNav` (shelf), `guide::Guide` (grid),
  `player` (the player's wishes/reload decisions), `actions`. Keys are `live::Key`. `docs/live-guide.md` explains how
  a view plugs in.
- `vod`: `Reporter` (position reports to DR), resume/`start_from`, `time_line`.
- `skip`: "Spring intro over" / "Spring resumé over" from DR's time codes (`SkipWatch::update` each frame: the offer and
  whether its button shows, 10 s after the segment begins or while the controls show) and `in_credits` (when to offer the
  next episode).
- `scrub` (`Scrubber`: Left/Right move a target with growing steps, one seek on rest or OK, Back undoes) and `thumbs`
  (feature `thumbs`, default on: `Preview` shows the keyframe at the scrub target from the title's HLS I-frame playlist,
  decoded with OpenH264 on the `jobs` workers; `iframes` and `fmp4` parse, `aes128` decrypts). `native/docs/scrubbing.md`.
- `misc`: `search_model` (Søg), `keymap` (`Key`, `KeyInput` repeat/OK-hold filter, `from_web_code`; no scancode table:
  map your toolkit's keys to `misc::keymap::Key` yourself), `keyhelp`, `toasts`, `netstate`, `screensaver` (the
  TV-service payload builders are TV-specific but pure).
- `series` (where am I in a series: the season to open, the Afspil label, badges, the end card's next season), `panel` (the
  held-OK / info panel's content), `starttiming` (the `start: ... ok->picture N ms` log line).
- `osk` (on-screen keyboard model), `qr` (QR matrix for the login code), `subtitles` (WebVTT parse, cue lookup;
  drawing is yours), `danish_time` (Europe/Copenhagen clock and formatting), `hls`.
- `hlsproxy` (feature `hlsproxy`): a local decrypting HLS proxy (`hlsproxy::url_for(master) -> Result<String, String>` starts it on
  127.0.0.1 on first use). DR's PlayReady-labelled versions are plain AES-128 HLS that some players (the TV's media
  server) reject; a desktop player that handles them can play the upstream address directly.
- `lifecycle` (hidden/visible decisions: `Lifecycle`, `ImageRelease`; feed it `Edge::Background` / `Foreground` from
  your window events), `vodhold` (a title left with Back stays paused for a minute), `prefetch`, `livewatch`
  (frozen-picture detection for live).

## Process-wide state

`session::init`, `api::cache::cache()`, `api::store::global()`, `playstate::resume()`, `vodhold::global()` and
`hlsproxy::url_for` are process singletons, like the TV app's. One account per process.

## Tests

`cargo test -p kanal-core` (525 unit tests, 22 property tests, 20 snapshot tests; 5 ignored live-network checks). Feature `test-util` exposes
`api::schedules::tests` (sample channels, a fake `Fetch`) and `api::store::testutil::tempdir` to a host crate's tests.
