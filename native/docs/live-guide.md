# Live TV and guide: non-UI layer

Pure Rust, no drawing, no clock, no network inside the models. Ports of `src/dr/api/dr.ts`,
`src/dr/views/live.ts`, `src/dr/views/guide.ts`, `src/dr/player/live-player.ts` and the live parts of
`src/dr/main.ts`. They live in the shared core (`core/src/{api,danish_time,live}`, crate `kanal-core`) and the TV's views
(`src/views/`) and the desktop app's screens use them. Host tests (`cargo test --release --workspace`) on synthetic fixtures.

Units: times are `i64` ms since the epoch. Sizes in `guide.rs` / `nav.rs` are the web app's 1280x720 layout units;
`api::schedules::px(n)` / `LAYOUT_SCALE` (1.5) convert to the 1920x1080 canvas. Every time-dependent call takes
`now_ms` (use `danish_time::now_ms()`), so the UI owns the clock and the 30 s tick.

## Threading

- **Network calls block.** `api::schedules::{fetch_channels, channels, fetch_schedules, fetch_guide}` and
  `ScheduleRequest::fetch` run on a worker thread, never on the UI thread. `Net`, `GuideCache` are `Clone + Send + Sync`.
- Everything else (`LiveState`, `LiveNav`, `Guide`, `actions`, `player`) is plain data: owned by the UI thread, fed
  with results the workers send back over a channel.

## Modules

### `danish_time`
`danish_clock(ms)`, `danish_when(ms, now)` ("i dag kl. 19:25", "torsdag 29. okt. kl. 20:45"), `danish_time(ms)`,
`danish_offset(ms)`, `from_danish_local(y,m,d,h,mi)`, `danish_day_start(ms)`, `parse_iso`, `progress`,
`format_duration`, `clock`, `utc_date`, `utc_hour`, `now_ms`. The zone rules are jiff's (`jiff::tz::get!("Europe/Copenhagen")`,
compiled in: no zoneinfo on the TV); same result as the web app's rule (last Sunday of March/October, 01:00 UTC), tested at
both transitions (clock marks, day lengths 23/25 h, ambiguous and missing local times). `parse_iso` is the app's one ISO
parser (`api::{auth,catalog,search}::parse_iso_ms` are re-exports); `ui::menu::danish_clock` re-exports the clock.

### `api::schedules`
- DR's new backend (`api.drtv-platform.dr.dk/api`, `geoLocation=dk&sub=Anonymous2` on every call; issue #1).
- Types `Channel`, `Programme`, `Schedules = HashMap<channel id, Vec<Programme>>` (sorted by start). `Channel::id` is
  DR's UUID (what schedules are asked and keyed by); `Channel::number` is the number its path ends in (`/kanal/dr1_20875`
  → `20875`, the old backend's id). `channel_index` / `Channel::is` take either, so channel tiles, live events
  (`ChannelId` is the UUID now) and old ids all find the channel. A saved `live` copy with numeric ids is not restored.
- Programmes: the new backend sends only UTC times; `start_clock`/`end_clock` are those in Danish time
  (`danish_clock`) unless DR also sends `start/endTimeInDefaultTimeZone`. Schedules are asked with `intersect=true`.
- `fetch_channels(&F: Fetch)` (the page `/liste/drs-kanaler-x37bp` + DRTV Ekstra's page `/kanal/drtv-ekstra_192100`
  appended if absent, both by path rather than id), `channels(&Net)` (error on empty;
  `dr::channels` re-exports it, so `main.rs` is unchanged), `fetch_schedules(f, ids, from_ms, hours)`,
  `fetch_guide(f, &GuideCache, id, now, GUIDE_HOURS) -> Arc<Vec<Programme>>` (30 min cache by URL; compare with
  `Arc::ptr_eq` to see whether it changed), `keep_running`, `now_and_next`, `on_air`, `time_range`, `next_line`.
- `trait Fetch { fn text(&self, url) -> Result<String, String> }` implemented for `Net`; tests use a fake.
- Images: `image_url(url, w, h, ImageFormat)`, `tile_image_url(url, layout_w, layout_h)`, `logo_url(&c, layout_size)`.
  **`TILE_FORMAT` is WebP** (as the web app); if the TV's SDL2_image cannot decode WebP, change that one constant to `Jpg`.
- Saved copy in the web app's `live` key format: `Channel::to_json/from_json`, `schedules_to_json/from_json`.
- Deviation: a schedule entry whose dates do not parse is dropped (the TS would keep a NaN programme).

### `live::state::LiveState` (the Live data, `main.ts` + `live.ts` texts)
- Refresh cycle: UI tick every `next_tick_delay(now)` ms → `if state.needs_schedule_refresh(now)` →
  `let req = state.begin_schedule_refresh(now)?` → worker: `req.fetch(&net)` → UI: `state.apply_schedules(result, now)`
  (a failed fetch changes nothing) → `state.to_saved(now)` to persistence. "Programme ended → refresh" is
  `programme_ended` (once per ended last programme), inside `needs_schedule_refresh` along with the 5 minute rule.
  Channels: worker `fetch_channels`, UI `set_channels`. First refresh `LIVE_START_MS` after start. `restore(&saved)` on start.
- Draw data: `rows(now) -> Vec<ChannelRow>` (name, logo, now title, time, `show_bar`, `progress_pct`, next line, preview
  image) and `preview(index, now) -> PreviewInfo` (image, title, "DR1  ·  13:05 – 13:45", text); `programme_when`.
- `channel_for_digit(n)` (keys 1-4), `channel_index(id)`, `on_air`, `set_guide(id, arc) -> changed`.

### `live::nav::LiveNav` (Live screen focus: list / "MERE" / shelf)
Keys: `on_key(&state, Key, now) -> KeyOutcome { handled, effect }`, effects `Play(i)`, `Programme(i, p)` (OK on a shelf
tile → `actions::pick_programme`), `More(i, p)` (blue/HOLD/OK on MERE → `actions::more_about`). `handled == false`
means "pass up" (Up from the first channel goes to the menu).
Lifecycle: `set_data`, `show`, `hide() -> PreviewCmd::Stop`, `set_focused`, `set_focus`, `refresh` (every tick).
Preview debounce (150 ms): frame loop `if nav.poll_preview(now) { let o = nav.preview_now(&state, now); }` →
`o.command` is `Play(i)` / `Stop` for the media player, `o.guide_for` a channel whose guide to fetch (cached, cheap) →
`state.set_guide`, then `nav.guide_arrived`. Player reports → `set_preview_running(i, bool)` (hides the thumbnail).
The UI measures whether the description is cut short and tells `set_description_cut(bool)` (shows "MERE").
Drawing reads: `focus()`, `zone()`, `row_focused(i)`, `more_focused()`, `first_visible_row()`, `shelf_view()`
(tiles with x, visible, focused, load_image; strip offset; "Tidligere"/"Næste" heads), `shelf_slides()`.

### `live::guide::Guide` (EPG grid)
`show/hide/update(&state, now)` (update every tick and whenever channels, schedules or a guide change; rebuilds only
when needed, returns `Update { rebuilt, focus_moved }`), `set_focus(row)`, `on_key(Key, now) -> GuideKey`
(effects `Programme(row, p)` / `More(row, p)`), preview as above (`poll_preview`, `preview_now -> GuidePreview { image_url,
command }`, `set_preview_running`). Drawing reads: `rows()` (`programmes`, `now_at`), `x(ms)`, `cell_box(&p)`,
`head_marks()` (x, Danish "hh:mm"), `now_line_x(now)`, `now_line_height()`, `plane_offset()` (window), `pinned()`
(titles padded to the window edge), `info(now)` (text above the grid), `cell_focused(row, cell)`. Fetch every channel's guide
with `fetch_guide` on show and per tick (cache makes it cheap), `state.set_guide`, then `guide.update`.

### `live::actions` (data the UI performs)
`programme_actions` / `pick_programme` / `more_about` (panel: logo, meta with "om N min", title, text or `NO_TEXT`, buttons
"Afspil" / "Se live" / "Se fra start" / "Se {kanal} nu"), `toast_airs`, `open_event(title, &LiveEvent, channels, now)` →
`WatchLive(i) | PlayRecording{vod_id} | Toast(text)`, `LiveEvent::from_raw`, `open_channel_item`, `is_channel_item`.
**Start over** (`start_over(&p, &channel) -> Option<StartOver>`): there is no separate stream URL. DR serves the running
programme from the channel's live archive as an on-demand item: the VOD player resolves `item.id` like any title
(`/account/items/{id}/videos`, the version's TS-HLS stream, growing while it airs), picks the variant for the wished quality
and **always starts at `from_s = 0`**, using `item.duration_s` (the guide length) as duration until the video has its own.
Needs a login (not logged in → open the account view, as `main.ts`). That resolution belongs to the VOD phase.

### `live::player` (live-player.ts decisions; the player is `media.rs`)
`variant_for(channel, &Wishes)`, `stream_for` → `StreamSource::Direct(url)` (DR's subtitle/syn stream) or
`Master { url, max_height }` (feeds `Cmd::Play`), `Ladder { tune, on_error, steady }` (stream → adaptive master → backup →
`GiveUp`; every rung after the first is `Step::Load { adaptive: true }`, the master as it is; special stream fails → plain
with toast "… virker ikke lige nu på X."; `steady` after a minute of clean picture puts the ladder back at the top, so
failures hours apart do not add up to giving up), `on_stall(again)`,
`zap_target(&state, current, ±1, now)` (skips off-air DRTV Ekstra), `osd(c, list, now, gave_up)` (info bar content),
`menu_entries(c, variant, now_programme)`, `player_key(Key, gave_up, osd_shown, osd_asked)`. `Wishes` is a local stand-in
for choices.ts: replace with the settings phase's type when it lands.

## The UI layer (built; pending TV test)

Files: `views/livehub.rs` (shared data + stream), `views/live.rs` (Live section), `views/guide.rs` (Guide section),
`views/live_player.rs` (full-screen player), `views/live_panel.rs` ("MERE" / blue-key panel).

- **`LiveHub`** (`Rc<RefCell<..>>`, one per app, owned by `App`, `update(ctx)` once per loop turn): `live::state::LiveState`
  (channels from the shell's fetch, schedules refreshed on a worker: first 1.2 s after start, then at each half-minute
  tick when `needs_schedule_refresh` says so, which includes "programme ended"), guides on workers
  (`ask_guide`, one per channel, not again within 20 s; the cache is 30 min), the `live` store key saved after each
  schedule refresh and restored on start. Views compare three counters (`rev` channels/schedules, `guide_rev`,
  `tick_rev`) with what they last drew.
- **`Tuner`** (pure, tested): the one stream. `tune` sends `Cmd::Play` (master + max height, or DR's subtitle/syn stream),
  nothing when the channel plays already; `on_status` walks `live::player::Ladder` on `fejl` (believed 1.5 s after the
  load was sent, the media thread's status is stale before) and gives up with `Cmd::Stop`, then tries the channel again by
  itself after 5 s, 15 s, 30 s, then every minute (`livewatch::retry_after_ms`; OK tries at once); `running` = picture reported
  and 300 ms past the load. Wishes come from `playstate::wishes()` (converted to `live::player::Wishes`), a menu choice
  writes them back (`wish_subtitles` / `wish_access`), so live and on-demand share them.
- **Video window**: a view sets `ctx.live.video = [x, y, w, h]` (zero = full screen); `app::run` moves the exported
  window (`SDL_webOSSetExportedWindow(id, full, dst)`) when it changes. Live: the preview box (1056,120 780x440), Guide:
  (1212,120 624x351), players: full. Views paint the page opaque black around the box (`fill_around`), the thumbnail
  over it until the picture runs (`Thumb`), black corner masks round the video.
- **Who stops the stream**: no view does. `App::sync_video` sends the stop when none of Live, Guide or the full-screen
  player is in front (`hub.player_open`); `hub.handoff` (set before pushing the player) lets the preview's stream go
  on into the player. Back from the player the Live/Guide screen is on that channel (`hub.watched`) and its preview
  continues at once.
- **Keys** (`livehub::live_key`: `ui::Key` to `live::Key`): Up/Down/Left/Right/OK/Back/Blue/Hold/CH+/CH−. LIST and GUIDE are the shell's
  (scancodes: `misc/sdlkeys.rs`).
- **Number keys** 1-4 (shell): `open_live(Some(i))` pushes `LivePlayerView` over whatever is in front (a player in front
  is popped first); in the player they zap directly; 5 goes to the Live section. `Action::Open` on a channel tile and
  `Action::Zap(i)` do the same.
- **Actions** (`livehub::perform`): `WatchLive` pushes the player, `PlayOnDemand` / `StartOver` push `VodPlayerView`
  (`starting_at(0)` for "Se fra start"). Logged out, the login opens first (`Action::Play`, as the web app's `playItem` / `startOver`).
- Stalls (`livewatch::LiveGuard` in `Tuner::on_status`, the desktop's `LivePlayerScreen` uses the same guard): frozen 4 s
  (`StillWatch` on the media server's `currentTime`; a stream whose position never moves is never called frozen), buffering
  12 s after it played (`bufferingStart`/`bufferingEnd`), no picture 20 s after the load, or a live stream that "ends" =
  reload at the live edge as the adaptive master (`Cmd::Play { adaptive: true }`: a stall at the fixed top variant most
  likely means the network cannot carry it); again within 60 s = the next stream. DR's live playlists hold only three 6 s
  segments (18 s), so a player that falls behind loses its place and waits for ever: the reload is what a stop and start
  by hand did. Log: `stall DR1: reload (frozen)`, `live position: first currentTime ...` (whether live reports a position),
  `media event of an earlier load, ignored` (events of the load before, such as a Forside preview clip torn down for the
  channel, no longer reach the new load's status). `noteZap` timing (`zap DR1: 1234 ms (n, median)` in the log, `Tuner.perf`), hide/unhide (`lifecycle.rs`, docs/lifecycle-keys.md).
  Not ported: the key-help place names.

## Live accessibility streams (checked live 2026-12-19, anonymous)

The channel list (`/liste/drs-kanaler-x37bp`) and DRTV Ekstra (`/kanal/drtv-ekstra_192100`) carry three stream fields in each
channel's `customFields`: `hlsURL` (the normal stream), `hlsWithSubtitlesURL` (Danish subtitles for everything) and `hlsSynURL`
(synstolkning, with the subtitles read aloud). Each address was fetched with curl (HTTP 200); DR's `na` means none:

| Channel | normal | Undertekster | Synstolkning |
|---|---|---|---|
| DR1, DR2 | 200 | 200 | 200 |
| DR Ramasjang, DRTV, DRTV Ekstra | 200 | 200 | none |

The live player's menu already offers exactly what DR provides (`player::menu_entries`: the Undertekster group lists "Kun
fremmedsprog" and, with `hlsWithSubtitlesURL`, "Alle (dansk)"; the Tilgængelighed group lists "Fra" and, with `hlsSynURL`, "Oplæste undertekster og synstolkning";
the plain stream is the default). A choice is saved at once as the same wishes Indstillinger has (`playstate::change_wishes`,
store keys `subtitles`, `access`, `choiceLatest`), so it is the default of every later zap and of the next start; where both
streams are wished, the one chosen last plays (`variant_for`). The wishes are shared with the on-demand player on purpose.

## Left for later phases
Done in the merge (0.6.0): `livePage` (Indstillinger › Live-siden makes the "live" section the channel list or the guide,
`App::section`; the Guide section is always the guide), the wishes' persistence (`playstate::live_wishes()` is the one mapping),
the login gate for on-demand actions (`Action::Play`).
