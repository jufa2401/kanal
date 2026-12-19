# On-demand playback (non-UI layer)

Modules for the UI phase to plug the detail/player views into. Everything here is host-tested
(`cargo test --release` in `native/`, no network) and cross-builds for armv7. The web app's TypeScript is the spec.

**On the TV:** on-demand titles have since played on the CX (0.10.x log: `start: ... ok->picture 1376 ms`, and scrubbing's seek and
play ok), so the media-server path works for at least one title. Which of the individual points under "Unverified" below
(the separate audio group, the `sourceInfo` unit, AES-128 titles through the proxy) the log confirmed is not recorded.

## Threading

- `api::playback` functions that take `&dyn Http` **block on the network**: call them from a worker thread, never
  the UI thread. `Net` (core/src/net.rs) implements `Http`.
- `media::Media` owns its own thread (Luna calls, event pump). `send(Cmd)` never blocks; read `status()` each frame.
- `subtitles`, `vod`, and the choosing functions are pure and cheap: fine on the UI thread.

## `api/playback.rs`

```rust
// 1. Fetch (worker thread). session: the account module's `impl Session` (tokens + renew), or `&NoLogin`.
let cache = PlaybackCache::default();                       // 2 min, like the web app
let playback: Playback = cache.get(&net, &session, &item.id)?;   // Err(HttpError{status,..})

// 2. Choose for the user's wishes (pure)
let choice: Choice = choose(&playback, &wishes).map_err(|f| f /* Failure{message, retryable} */)?;
choice.streams      // Vec<Stream{url, kind: Hls|Mp4|Ts, encrypted}>, best first; try in order on media error
choice.access       // Access in use (Off/Spoken/Described/Signed/Syn)
choice.subtitles    // Subtitles to show (Off/Foreign/All); choice.subtitle_options / access_options for the menu
```

- Endpoint (DR's new backend, `api.drtv-platform.dr.dk/api`, by the item's UUID): logged in
  `GET {API}/account/items/{uuid}/videos?delivery=stream%2Cprogressive&resolution=HD-1080&device=hbbtv&sub=Registered&lang=da&geoLocation=dk`
  with `Authorization: Bearer <account token>` (401 → `Session::renew()` once, retry). Not logged in there is no
  playback: the new backend answers `/items/{uuid}/videos` with 400 "Cannot find the free offer" (`sub=Anonymous2`), so
  `fetch_playback` fails at once with "Log ind for at afspille" (`Failure::of_fetch`, not retryable) without asking DR.
  (The old backend's anonymous `/items/{id}/videos?sub=Anonymous` lookup went with it, issue #1.)
- `choose` → `Err(Failure::only_dr())` ("Denne titel kan kun ses i DR's egen app.", not retryable) when the standard
  version has no hls/mp4/ts at all. Other messages: `FAIL_FETCH` ("Kunne ikke hente programmet"), `FAIL_PLAY`
  ("Programmet kan ikke afspilles lige nu"), `FAIL_STALLED` ("Programmet står stille"), all retryable via
  `Failure::{fetch,play,stalled}()`.
- DRM / encryption: `Version::hls_encrypted` / `Stream::encrypted` tell the HLS is AES-128 (DR had no clear
  one). `check_hls(&net, master_url, max_height)` fetches the picked variant's and audio's playlists and returns
  `Err(Failure::only_dr())` when a playlist has an EXT-X-KEY method other than AES-128/NONE (what the web app's
  engine reports as `drm`). Optional pre-check, 2-3 small requests.
- `Stream` order is hls → mp4 → ts. `streams(&version, skip_hls)`: after an HLS failure pass `true` (MP4 first
  if there is one). `StreamKind::Ts` (live archive): play `ts_variant(master_text, master_url, max_height)` (the
  variant for the quality, as live does) and always set the start position.
- Choices (`choices.ts`): `Wishes` (`from_saved(..)` with the web app's keys `subtitles`, `access`, `choiceLatest`,
  `quality`; `wish_subtitles/wish_access/wish_quality`), `subtitles_for`, `access_for`, labels
  (`Subtitles::label`, `Access::label`), `Quality::max_height()`. Persistence is the caller's (settings module).
- Subtitles: `subtitle_file(&playback, choice)` → url; `load_track(&net, url)` (worker thread) →
  `SubtitleTrack`. Cache tracks by URL.
- Reporting: `report_position(&net, &session, id, seconds)` (PUT, profile token). The caller then drops its
  cached watched / continue-watching lists.
- Master helpers: `parse_master`, `pick_variant`, `playlist_encryption`.
- AES-128 (`Stream::encrypted`, DR's `drm: PlayReady`): the media server cannot decrypt fMP4 (error 203 "AV Type Not Founded").
  `views/player.rs` `prepare_stream` plays `hlsproxy::url_for(master)` when `check_hls` says `Encryption::Aes128`: a local
  HTTP server (`tiny_http`, a thread per request) on 127.0.0.1 (started on first use) that serves rewritten playlists and
  decrypted segments (`core/src/hlsproxy.rs` docs). Playlists are parsed and written with `m3u8-rs` (`core/src/hls.rs`; strict about
  mandatory attributes, e.g. NAME on EXT-X-MEDIA, BANDWIDTH on EXT-X-STREAM-INF: a tag without them is passed through as
  an unknown tag, not rewritten); addresses are joined with `url` and nested with `percent-encoding`. Other methods stay "only DR". Host-tested; the TV test is pending.

## `subtitles.rs`

`parse_vtt(text) -> Vec<Cue>`, `SubtitleTrack::new(&cues)`, `track.text_at(seconds)` / `text_at_ms(ms)` →
`Option<&str>` (lines joined with `\n`, tags stripped, entities decoded). The string is the same for as long as
a piece lasts: redraw only when it changes. `subtitles::style` holds the web app's CSS numbers x 1.5 for the 1920x1080
screen (centred, 180 px side margins, bottom 90 px, raised 225 px while the info bar shows, 51/69 px
SemiBold, each line on a rgba(0,0,0,.72) box with 18x3 px padding and 9 px radius).

## `media.rs` (VOD controls)

```rust
media.send(Cmd::PlayVod { url, start_pos: ms });   // load, wait loadCompleted, (seek to start_pos), play
media.send(Cmd::Pause); media.send(Cmd::Resume);   // Resume after the end plays from the start
media.send(Cmd::Seek(ms));                         // absolute; before the title can play it sets the start position
media.send(Cmd::Stop);
let st = media.status();   // state, error, vod, position_ms, duration_ms, paused, ended (+ the live fields)
```

`state` is one of "starter", "indlæser", "spiller", "pause", "slut", "stoppet", "fejl" (error text in `error`).
`position_ms` comes from the subscription's `currentTime` (ms), `duration_ms` from `sourceInfo`
(programInfo[].duration, else duration; 0 when unknown/live), `ended` from `endOfStream`. Burst commands are
coalesced (only the last load; consecutive seeks collapse). The live path (`Cmd::Play`) is unchanged.
`Cmd::PlayVod` loads the address as given: `mediaTransportType: HLS` only for `.m3u8`, no LIVE transmission.

## `vod.rs` (pure bookkeeping)

- Resume: `parse_watched(json)`, `watched_position(Option<&Watched>)`, `start_from(position, duration)`
  (< 30 s or within the last 60 s → 0), `resume_toast(start)`, `progress(w, duration)` for tile bars.
- Saving: `Reporter` — `tick(now_ms, position_ms)` every update while playing (due every 30 s), `report(position_ms)`
  on pause, leaving and the end; both return `Some(seconds)` only when > 0 and changed. DR marks a title fully
  watched itself from the end position: nothing is marked locally.
- `time_line(position_ms, duration_ms)`, `clock`, `countdown_line`, `next_label`, constants (`NEXT_COUNTDOWN_S`, `LEFT_MS`,
  `STALL_S`, ...).

## Scrubbing (`scrub.rs`, `thumbs.rs`; 0.9.0)

Left/Right no longer seek per press: `scrub::Scrubber` moves a target (10 s steps growing to 2 min while the presses keep
coming), the player holds the picture (`Cmd::Pause`), and one `Cmd::Seek` + `Cmd::Resume` goes when the presses rest
`REST_MS` (1 s) or on OK/▶; ⏸ seeks without Resume; Back resumes without a seek if it played. `thumbs::Preview` shows the
keyframe at the target from the master's smallest I-frame playlist (`iframes`, `fmp4`, OpenH264, AES-128 via `aes128`),
fetched on the `jobs` workers one at a time. The TV draws it in `views/scrub.rs`. Design and measurements:
`docs/scrubbing.md`.

## Where the user is in a series (`series.rs`, 0.8.0)

Pure rules both apps use (design: `docs/series-nav.md`): `seen(w, duration)` (New / Partly / Done: fully watched or in the last
minute), `story_order`, `up_next(episodes, watched, last)` → `UpNext::{Start, Continue{left_s}, Next, Done}` with `play_label`
and `badge`, `title_label` for a single title, `count` / `season_meta` / `season_line`, `mark` (an episode list's `progress`,
`seen` and `badge` fields), `where_line` + `season_number` (the player's line), `is_new_season` + `next_line` (the end card),
`opening_season` and `SeriesMemory` (store key `seriesAt`: the last episode started per series, written by the player once
the episode's own page is in), `SeasonPick` (a tab fetched once the focus rests). The lookup is `series::watched` = the resume
store (local positions, and DR's watched map when logged in).

## Held paused after Back (`vodhold.rs`)

Back from a title whose picture ran: `Cmd::Pause` instead of `Cmd::Stop`, and `vodhold::global()` remembers the id and position for
`LEFT_MS` (60 s). `begin` of the same title without a start position takes the hold and, once the playback info is in, sends
`Cmd::Resume` (no load; no resume toast); if the media server does not show it playing within 3 s it is loaded afresh at the held
position. `MediaHandle::send` / `Media::send` end the hold on any `Play`/`PlayVod`/`Stop`; `App::update` stops it after the minute.

## One-press play and start-up timing (0.7.2, beyond the web app)

**OK plays.** The web app opens the programme page on OK and plays from there. The TV app plays at once where the page has
nothing to add: `catalog::plays_on_ok(item, list)` is true for an item with an id that is a single title (`episode`, `program`,
`movie`), and for any title in the user's Se videre row (`list == Some(UserList::Continue)`; not a series or season there). Never for
series/seasons, links, channels, events, "Se alle" tiles or an item without an id. The shell decides in `App::open_tile`: playing
goes through `App::play` (logged out: the login opens first, as for Afspil); otherwise `App::open_page` is what `openItem` always was.
`Action::OpenIn(item, list)` carries the row's list from Forside/pages and grids; `Action::Open` (search, detail rows) has none.
`Action::OpenPage` (the player's "Gå til programsiden", the live player's programme page, the panel's "Åbn programside")
never plays.

**Held OK.** On a tile that OK plays, the panel's first buttons are Afspil and Åbn programside (a title with no page of its own
only Afspil), then Tilføj til Min liste / Fjern fra ... . Other tiles: Åbn, as before.

**Setting.** Indstillinger › OK på et afsnit, store key `okOnEpisode` = `play` (default) | `page`. `page` restores the web app's
behaviour everywhere (also the panel's Åbn). Read at each press (`Settings::ok_plays`), so a change applies at once. The desktop
app does not show the row.

**Start-up timing.** One log line per playback start (a title, an episode after another, a retry, a live zap):

    start: <title> ok->picture N ms (prepared, fetch N ms, load N ms, loadCompleted N ms)

- `prepared` / `cold` (VOD only; 0.7.4): whether `PreparedStart::ready(id)` was true when the start began, see below. A live zap and a
  held title have no label
- `ok->picture`: the key press (`starttiming::mark_key`, every key) to the media server's first decoded picture
- `fetch`: the key press to the load command handed to the media server. VOD: playback info, stream choice and the HLS check;
  live: only the hand-over
- `load`: the command to the media server's reply to `load` (`Status::loaded_ms`)
- `loadCompleted`: the command to the media server's `loadCompleted` event (`Status::load_completed_ms`)

`ok->picture` = `fetch` + the media thread's picture time (`picture after N ms`); `load` and `loadCompleted` overlap it, they are
not added. A key older than 2 s does not count (an episode that follows another, a channel at start-up): the start counts from
itself. A title held loaded (Back, then Afspil within a minute) has no load of its own: `(fetch n/a, load n/a, loadCompleted n/a)`.
Read it on the TV with `grep '^ *[0-9.]* start:' /tmp/kanal-tv.log`. The older `zap DR1: N ms` line stays.

**Prepared starts (0.7.4).** One press pays the playback-info round trip and the HLS playlist checks before the load command, unless
they were done while the focus rested. `Action::Prefetch(item, list)` (every row, grid, search and detail row move) now feeds two
timers in `App`: the page prefetch (`PrefetchSoon`) and `StartRest` (`core/src/prefetch.rs`), which holds the tile
`prefetch::start_target(item, list, ok_plays)` says OK would play (`plays_on_ok` and the setting) and fires once the focus has rested
`PREFETCH_MS` (400 ms). The detail page's own timer (`PREPARE_MS`, 500 ms, on Afspil and episodes) goes through the same code.
`PreparedStart::begin(id, MemAvailable)` decides: `Go(ticket)`: a worker runs `prepare_start_now` (the playback info into the
playback cache, and for an HLS title the master and the picked variant and audio playlists through `check_hls`, whose result is kept
per master and quality); `Have`: that title is prepared or being prepared; `NoMemory`: below `MIN_AVAILABLE_KB` (160 MB, the
backdrop gate), nothing is prepared (`prefetch: no start prepared (N kB available)`). One prepared start is kept: a newer `begin`
replaces it, and a worker whose ticket is no longer the newest stops before the playlists and keeps nothing. A prepared start is
good for 2 minutes (the playback cache's TTL) and is dropped on login/logout. `VodPlayerView::begin` marks the start `prepared` if
the title's start is ready; `prepare_stream` skips `check_hls` when the prepared start has that master's check at the same quality
(DRM / AES-128 decided there). The resume position needs no preparation: the player reads the resume store at the press, so a Se
videre tile resumes where it stopped whether prepared or not (the position only shows in the `start_pos` of the load command).
A press while the preparation is still running is `cold` (the player fetches as before; the playback cache serves it if the worker
got there first). Log: `prefetch: preparing the start of <title>`.

## Preview clips and trailers

DR gives about one title in five a short preview clip (`Item::preview`, `customFields.ShortVideoUrl`: an HLS master of
about 8 s, H.264 up to 1080p) and lists trailers by watch path (`Item::trailers`; none on any title checked in
December 2026). When a clip starts and stops is core's `clip.rs` (`ClipRest`: after `REST_MS` of rest on the same
clip, never while the video is not free, stopped when the focus moves or the screen is left, the picture fading out
over `FADE_MS` once the clip shows; unit-tested), shared by the desktop app and the TV. Indstillinger › Forhåndsvisninger
(store key `previews`, `on` by default) switches it. The trailer button is core's `trailer.rs`.

- **Trailers: on the TV.** The detail page gets a "Trailer" button last in its row when DR lists one; OK resolves
  the first path with `catalog::item_at` on a worker and plays it in `VodPlayerView`, marked as a trailer
  (`trailer::as_trailer`), so `report` keeps no position for it and tells DR nothing (Se videre and the title's own
  resume position are untouched). No trailer: no button.
- **Preview clips: on both apps.** The desktop app plays them on its one player (`desktop/docs/video.md`, "Preview
  clips"); the TV does since 0.11.4 (built and unit-tested on the host, **pending TV test**: the checklist below).
  Where: Forside's hero banner (while the focus is on it, not in the menu or on a row) and a detail page's backdrop
  (while the focus is on the buttons). The TV's picture fades out over the clip; the carousel waits while a clip plays.

### On the TV (`views/clip.rs`, `media.rs`)

The TV has one media-server pipeline, so a clip never takes it from anything and anything takes it from a clip:

1. **Free means idle.** A clip starts only while nothing is loaded (`Status::idle`: state `starter` or `stoppet`:
   no live stream, no title, no title held after Back, `vodhold`) or its own clip is. It stops only its own clip.
2. **Everything else wins.** A player pushed on top hides the screen, which stops the clip before the player's load
   (`Cmd::Stop` then `Cmd::Play*` sent in one frame boil down to the load in `media::coalesce`, so Afspil right after a clip should cost the
   one `unload` that every title start already pays, not a second one). The app going to the background stops it too.
   `Cmd::PlayClip` ends a `vodhold` hold like any other load.
3. **Never with sound.** The media thread mutes the clip (`setAudioMute`, else `setVolume 0`) before it plays; if the
   media server takes neither, the clip is unloaded and reported failed (`klippet kunne ikke gøres lydløst`), so it is
   never played. The first title after a clip asks for its sound again (`mute false`) in case the media server kept the
   mute. The clip loops: at `endOfStream` the thread seeks to 0 and plays.
4. **Where.** The video window is moved to the picture's place while a clip plays (`LiveState::video`, the log's
   `video window x y w h` line) and back to full screen when it stops. The clip's 16:9 frame is as wide as the picture and
   centred on it: over Forside's 1920x840 banner that is a 1920x1080 window at y=-120 (minus the banner's scroll
   offset); over a detail page's backdrop the same. The screen clears the picture's rectangle to transparent
   (`Gfx::punch`) once the first frame shows and draws the picture over it at the fading opacity, so only the
   banner's rectangle shows the clip.
5. **Log.** `clip <url>` when one starts; `clip <url>: failed: <error>` or `clip <url>: gone (<state>)` when it does
   not play.

Not tried on a real TV when this was written, so check on the first run: that the mute sticks and the next title has
sound; that a window placed partly above the screen (y=-120) is accepted by `SDL_webOSSetExportedWindow` (if not, clamp the
window to the screen and crop with the source rect); the time from OK on Afspil right after a clip to the first picture
(`start:` log lines) against the measured `ok->picture` times above.

## Unverified on the TV (media server)

When this section was written no real VOD run had happened on the TV (since then one has, see the top of this file). A media-server load needs a persistent client with the
app's exported window; luna-send attempts (windowless, and into the running live app's window while its own
pipeline was loaded) all ended in error 104 "Failed To Load", even for a live stream, so they say nothing about
VOD. The `currentTime` shape was confirmed from the running live app's subscription; the rest is inferred from the
web app and the existing live handling:

1. Whether the media server plays DR's fMP4 HLS master with its separate audio group (the web app uses Media Source
   for this because webOS 3's player could not). If it fails (`error` event → `state == "fejl"`), try the next
   `Stream` (mp4, ts) and/or `Cmd::PlayVod` with the picked variant.
2. Whether `seek` is accepted between `loadCompleted` and `play`; if refused, the start seek is retried with the
   first `currentTime` event after play.
3. The `sourceInfo` duration unit (assumed ms, as `currentTime`); `paused`/`playing` events, if any exist, are
   handled, otherwise `paused` follows the commands.
