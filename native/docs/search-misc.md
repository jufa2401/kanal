# Søg and misc models (non-UI)

Pure Rust ports of the web app's search, on-screen keyboard, key routing/help, screensaver, network and toast
logic. No SDL, no globals, no clocks inside: every state machine takes `now_ms: u64` (any monotonic ms clock, e.g.
`Instant` since start) and returns what the UI should do. All tests are host-only (`cargo test --release`).

They live in the shared core (`core/src/misc/`, `core/src/osk.rs`, `core/src/api/search.rs`); `src/misc/` in the TV app holds only
its key table (`sdlkeys.rs`).

## Threading

- Everything except `api::search::Searcher::search` is pure and cheap: call it on the UI thread.
- `Searcher::search(&dyn Fetch, term, logged_in)` does blocking HTTPS (`net::Net` implements `Fetch`). Run it on a worker
  thread; `Searcher` is `Sync` (share it as `Arc<Searcher>`); send the answer back to the UI thread over a channel and
  call `SearchModel::deliver` there.
- Luna calls (screensaver, network) belong to whatever thread owns a `luna::Luna` (one Luna per thread that uses it).

## `api/search.rs`: DR's search

- `search_url(term, session, logged_in)`: `GET {API}/v2/search?term=…&sessionId=…&include=tv%2Cmovies&group=true&max_results=24&device=web_browser&lang=da&geoLocation=dk&sub=…`
  on DR's new backend (`api.drtv-platform.dr.dk/api`) (`Anonymous2&segments=drtv%2Coptedout` or `Registered&segments=drtv%2Coptedin`). The request carries no login header.
- `parse_search(body) -> Result<SearchResult, String>`: `{series, movies, playable}` of `SearchItem`
  (id, kind, title, subtitle, description, path, watch_path, duration, episode/season number, year, images
  tile/poster/wallpaper, show_id, event). Same reduction as the web app's `toItem` (`LinkItem`-style placeholder
  descriptions dropped, link subtitles dropped, `showId`, live `event` with epoch-ms start/end).
  `SearchItem::listable()`, `list_id()`, `opens_detail()` mirror `listable`/`listId`/`opensDetail`.
- `Searcher::new()` (session id `kanal-<time>-<random>`), `.search(...)`, `.is_kept(term, logged_in)` (answer cached:
  5 min, max 200 entries, keyed by URL), `.clear()` (call on login/logout).
- `SearchItem` is deliberately its own type so this module has no dependency on Phase A's `api/catalog.rs`; when `Item`
  lands, add a `From<SearchItem> for catalog::Item` (the fields line up with `toItem`) or swap the type.
- Not ported: in-flight de-duplication of identical parallel requests (`inflight` in cache.ts); a second request for a
  term still being fetched is simply made again.

## `osk.rs`: on-screen keyboard

`Osk::new(voice)`: lines `a–o` / `p–z æ ø å Slet` / `1–0 [Tale] Mellemrum Ryd` (15 units wide each; Mellemrum 3 units, 2 with
Tale; Ryd 2). `nav(Nav) -> NavResult` (`Moved`, `AtTop` = Up on line 0, `PastBottom` = Down on the last line), Left/Right
wrap, Up/Down land on the key under the same spot. `press() -> OskAction` (`Insert(s)`, `Delete`, `Clear`, `Voice`),
`apply(&mut String, &OskAction)`. `lines()`/`focus()`/`focused()` for drawing (`OskKey { label, start, units, kind }`).

## `misc/search_model.rs`: the Søg view's brain

`SearchModel::new(voice)`; owns the text, the `Osk`, focus (`Focus::Keyboard | Results(row)`), result rows and status line.

1. `on_key(Key, now_ms, &kept) -> KeyOutcome`. `kept = |t| searcher.is_kept(t, logged_in)` (a cached term is searched at
   once, else after 150 ms). Outcomes: `Unused` (the app handles it: Up from the top → menu, Back → back),
   `Handled` (redraw), `RowMoved` (Left/Right in a result row; prefetch `focused_item()`), `Open(ResultItem)`
   (`Letter` → page `/a-aa/<letter>`, `Item` → detail page), `AddToList(SearchItem)` (LIST; needs login, see toasts),
   `Toast(text)`, `Listen`. Number keys type digits wherever focus is; a held OK on a non-programme is `Unused`
   (dispatcher turns it into OK).
2. `poll(now_ms) -> Option<Ask { term, seq }>` every frame (or sleep until `next_due()`); on `Some`, run the search on a
   worker thread and `deliver(&ask, Result<SearchResult, String>) -> bool` the answer on the UI thread (`false` =
   answer for older text, ignored).
3. Draw: `query_display()` (text or placeholder "Søg efter programmer"), `status()`, `osk()` + `focus` for the keyboard,
   `rows()` (+ `row_col(i)` for the focused tile; letters row is `RowStyle::Text`, results `Landscape`),
   `menu_hidden()` (menu slides away in the results), `at_top()`, `set_focused(bool)`.
- Before two characters: the A–Å letter row and the hint "Skriv mindst 2 tegn for at søge – eller vælg et bogstav".
- Rows: "Serier", "Film", "Programmer og afsnit" (cut to 24); empty groups omitted; same titles again keeps focus.
- Voice: the TV cannot listen, so `new(false)`; the microphone key gives `Toast("Tale virker ikke på denne enhed.")`.
  With `new(true)`: `Listen`, then `heard(said, now, &kept)`.

## `misc/keymap.rs`: keys, routing, colour keys

- `Key` (Left/Right/Up/Down/Ok/Back/ChUp/ChDown/Red/Green/Yellow/Blue/Digit(n)/List/Guide/Hold/Voice);
  `Key::from_sdl(scancode)` (the table in `misc/sdlkeys.rs`: measured keys, LG-private codes, LIST/GUIDE candidates, `keys.conf`;
  see docs/lifecycle-keys.md) and `Key::from_web_code` (the web app's codes).
- `KeyInput`: raw down/up → keys to dispatch. 80 ms repeat filter; with `set_hold_ok(true)` (Google TV remote) OK acts
  on release and `tick(now)` yields `Key::Hold` after 500 ms. A `Hold` nobody uses should be dispatched as `Ok`.
- `RemoteKind::resolve(saved, android)` (`"gtv"`/`"lg"`, default LG on a TV), `colour_keys_enabled(saved)` (default on).
- `route_head(key, &RouteCtx) -> Head` then (after the panel) `route_tail(key, &RouteCtx) -> Tail`, `view_fallback`,
  `menu_fallback`, `number_key` are `route`/`numberKey` of main.ts split at its seams (see the doc comments for what
  the app does for each variant). `Head.close_help` says to close the key help whether or not the key is used up.
- Number keys: 1–4 live channels (if loaded), 5 Live, 8 Dokumentar (`/kategorier/dokumentar`), 9 Nyheder
  (`/kategorier/nyhederogdebat`), 0 left to screens.
- Colour keys: Red fresh start, Green Mit indhold (login first when logged out), Yellow Søg, Blue per place
  (`blue_action`: info bar in players, "more" on Live/Guide). When colour keys are off they do nothing at all.
- `help_place(...)` picks the `HelpPlace` from the app state.

## `misc/keyhelp.rs`: key help (GUIDE) data

`compose(place, channel_names, colour_keys, RemoteKind, can_listen) -> HelpContent` has every Danish text the panel
writes (title, "here" lines, "Overalt" lines, colour section, hint). `help_key(key)` is what a key does while it is open.
`REMOTE`, `REMOTE_GTV`, `REMOTE_LABELS`, `colour_pill_x` are the remote drawings' coordinates (same pixels as the web
app; `cls` is `""`, `power`, `small` or `word`). The ring on a key (`used`) marks keys that do something.

## `misc/screensaver.rs`

`client_name(app_id, epoch_ms)`, `register_params`, `answer(reply, client, watching) -> Option<Value>` (reply with a
`timestamp` → payload for `responseScreenSaverRequest`: `ack = !watching`), URIs `REGISTER_URI`/`RESPOND_URI`.
Subscribe with `Luna::subscribe(REGISTER_URI, …)`, answer each request with `Luna::call(RESPOND_URI, …)`, cancel on
exit. `watching(&VideoState)` = playing, healthy, enough data. (`KeepOn` is the Android variant, unused on a TV.)

## `misc/netstate.rs`

`Network`: `told(reply, now)` for the `com.palm.connectionmanager/getStatus` subscription, `poll(now)`/`answered(..)` for the
2 s recheck while offline, `visible(now)` when the app returns to the front. Each `Some(online)` is a change to broadcast
(e.g. to `StatusBoard::on_network` (the app's screens keep their own `LoadStatus`; `View::network_back` retries them all)). `take_note()` gives deduplicated log lines.

## `misc/toasts.rs`

- `Toast`: `show(text, now)`, `text(now)` (3.5 s; a new one replaces the old; no queue, like the web app).
- `StatusBoard`: `create()`, `done(id, text)`, `fail(id, text)`, `retry(id) -> bool` (OK on the screen), `on_network(online)`
  → ids to retry; texts "Henter …" / "Tryk OK for at prøve igen". The screen keeps its own retry closure per id.
- `RemoveConfirm::press(list, id, title, now)`: 0 asks ("Tryk 0 igen for at fjerne …"), a second press within 4 s removes.
- Danish message constants/builders from `actions.ts` (`toast_added`, `toast_removed`, `TOAST_LOGIN_FOR_LIST`, …).
