# Account, login, persistence, settings (native)

Non-UI layer for the UI phase. Everything is plain Rust, unit-tested on the host (`cargo test --release`, no
network: `api::http::mock::MockHttp` scripts DR's replies). Cross-build verified.

**Threading rule:** every call in `api::*` blocks (HTTP, file I/O). Never call them on the UI thread. Pattern: a
worker thread does the call and sends the result over a channel (or use the ready-made ones below); the UI loop
does `try_recv` once per frame.

## Wiring (once, at start)

```rust
let store = api::store::global();                       // <data_dir>/store.json, opened on first use
let http: Arc<dyn api::http::Http> = Arc::new(api::http::UreqHttp::new());
let auth = api::auth::Auth::new(store.clone(), http); // loads the saved session
let account = api::account::Account::new(auth.clone());
let settings = settings::Settings::new(store);
let events = account.subscribe();                       // Receiver<PersonalEvent>, poll per frame
let _keep_alive = auth.keep_alive();                    // renew now + hourly; drop to stop
auth.on_login_ended(move || { /* runs on a worker thread: send a message to the UI loop, then
                                 account.login_changed() and toast(auth::text::ENDED) */ });
```
`Auth`, `Account`, `Settings` are cheap to clone and `Send + Sync`.

## store.rs
`Store::load::<T>(key) -> Option<T>`, `save(key, &T)`, `remove(key)`; never panics/fails (corrupt file ->
empty store, old file kept as `store.json.corrupt`; write errors only in `last_write_error()`). Keys are the web
app's, stored as `kanal.v1.<key>` in one JSON file, written atomically (temp + fsync + rename). Key names in
`store::keys` (`session`, `livePage`, `remote`, `colourKeys`, `subtitles`, `access`, `choiceLatest`, `quality`,
`theme`, `live`, `forside`). Every `save` rewrites the whole file: keep large caches (`live`, page keeps) to
save-on-change.

Data dir (TV, `src/datadir.rs`): `$KANAL_DATA_DIR`, else `/media/developer/dk.kanal.tv-data` (the TV's persistent
partition, where other homebrew apps keep their `<appid>-data`), else `$HOME/.local/share/kanal-tv`, else the temp
dir. The TV app runs as a jailed user (uid 6069) that cannot write `$HOME` (`/home/root` is not its home), so before 0.10.1
everything landed in `/tmp` (a tmpfs) and the login and resume positions were lost at every reboot. Core takes the directory
as an argument (`session::init`); the desktop app uses `dirs::data_dir()/dk.kanal.desktop`.
The app had earlier names (`store::legacy`: the 0.10 builds' app id, and Bolli DR's `org.bolli.dr.native` before
that): when the new dir has no `store.json`, the first of the 0.10 builds' `/media/developer/<id>-data`, their temp dir,
their `$HOME/.local/share` dir and `$HOME/.local/share/bolli-dr-native` that has one is copied over (old dirs left in
place; `store::adopt_legacy_dir`), and the store's old keys (`legacy::PREFIX`, `bolli.v1.*`) are renamed `kanal.v1.*`
when it opens. The TV's login is plain JSON in that file, so it comes along: no new login after the rename.
**Unverified on the TV:** that `/media/developer/dk.kanal.tv-data` persists across a TV reboot (it is the partition
other apps rely on; the move is from 0.10.1). Do not use the app's install dir.

Ids from before DR's new backend (`idmigration.rs`): the old API's ids were numbers, the new backend's are UUIDs. When
the app's store opens (`store::open_app_store`, from `init_global`) without the marker `idScheme` = `"uuid"`, the keys
that held old ids are dropped (`resume`, `seriesAt`, `forside`, `live`) and the marker is written; a fresh install
gets the marker at once, a marked store is left alone. Nothing is mapped: DR's watched map (UUIDs) refills `resume`
when logged in, and the rest refills as the app runs. The id-keyed caches (`api::cache`, playback, prefetch) are in
memory only.

The resume store and DR's watched map (0.12.0, `playstate.rs`): `sync_watched()` (a worker; at start and login, when the app
comes back to the front, when a title starts, and on `RefreshPersonal` after a report) merges `GET /account/profile/watched`
into `resume`, which stays the cache. Each entry of DR's map is `{itemId, position, isFullyWatched, firstWatchedDate,
lastWatchedDate}`; `Account::watched()` reads the last as `Watched::last_watched_ms`. Every local entry has a stamp (the saved
form is `[id, position, fully watched, stamp]`; older three-element entries load with stamp 0): the player's and Markér's writes are
stamped with this device's clock, a value taken from DR with DR's date. `StoreResume::merge_stamped_at` keeps a local value whose
stamp is later than DR's date for the same title (a position reported while offline, DR's map lagging), otherwise takes DR's
(also when DR sends no date); entries go in oldest first so the 300 kept are the newest of a longer history. A user's mark is
still held against DR's map as before. Not done: a newer local position is not pushed back to DR (the next report does that).

"Mere som dette" (0.12.0, `related.rs`): `related::ask_about(item)` names what DR is asked about (a season: its series),
`catalog::get_related` asks through the login (`Account::related`, `{"items": [...]}` or a bare list), `related::row` makes the
row (no page title or series, each title once, only titles that open, at most 24, posters or landscape by kind; None when
nothing is left or the page has such a row already). The detail screens ask only when logged in, so nothing is sent that DR
answers with 401; the row joins the page's own rows when the answer comes, and every failure only logs.

## auth.rs (login, DR device flow)
Login page flow (see views/account.ts; texts in `auth::text`):
1. `let h = auth.begin_login();` (worker thread). Poll `h.events`:
   - `LoginEvent::Code(DeviceCode)`: show `code.instruction()` ("Gå til dr.dk/aktiver ..."), `code.user_code`,
     `code.countdown(now)` each second, QR of `code.uri_complete` (see qr.rs), the button `text::NEW_CODE`.
   - `LoginEvent::CodeFailed(msg)`: show `msg` and `text::TRY_AGAIN`.
   - `LoginEvent::Finished(Ok(()))`: logged in. Then `account.login_changed()`, `auth.load_profile_name()` (worker).
   - `Finished(Err(why))`: `why.message()`; `Expired` = ran out/used up: show `text::OLD_CODE` and `begin_login()` again.
2. "Ny kode" / leaving the page: drop the `LoginHandle` (cancels the wait within 200 ms) and begin again.
3. A code is reusable on return while `code.usable(auth.now())` (>60 s left).

State: `is_logged_in()`, `profile_name()`, `logout()` (then `account.login_changed()`; confirm with
`account::Confirm`, 4 s window, toast `text::LOGGED_OUT`). Authenticated GETs for other modules:
`get_with_login(url)` (profile token), `get_with_account(url)` (account token, for `/account/items/<id>/videos`),
`send_with_login(Method::Put|Delete, url)`; all renew once after a 401 and retry. Return `Result<Value, HttpError>`
(`Value::Null` for an empty body; `HttpError.status == 0` = no network).

## account.rs
All `&self`, blocking, in-memory TTL cache (5 min lists, 60 s watched) like api/cache.ts:
- `watched()`, `watched_position(id) -> f64` (0 = from start), `report_position(id, secs)` /
  `report_position_async(id, secs) -> Reported`, and `refresh_personal_after(Some(reported))`: after the VOD player
  closes, waits for DR's answer then sends `PersonalEvent::RefreshPersonal` (views refetch "Se videre"/"Se igen", not
  "Min liste"). `None` = nothing reported.
- `user_list(UserList::Continue|Bookmarks, paging_path)` -> `{size, items}` (path = the page entry's `paging.next`,
  `UserList::from_list_id("ContinueWatching"|"Bookmarks")` tells a row which one it is); "Se videre" items get `progress`.
- `bookmark_items(page)`, `find_in_list(id)`, `add_to_list(item)`, `remove_from_user_list(list, item)`.
- Key actions with their toasts: `list_key(item, is_more) -> ListKey` (`.toast()`), `remove_key(list, item) -> Result<toast, toast>`,
  `Confirm::press(key, now)` + `remove_question(title, list)` for the "tryk 0 igen" flow.
- `recommendations(row_id, content_id, row_title)`, `next(id)`, `related(id)`.
- `PersonalEvent::{ListChanged(ListChange), RefreshPersonal, LoginChanged}` on `subscribe()`: dispatch to every
  live view (`listChanged`, `refreshPersonal`, rebuild catalogue sections).
- `Item` here is catalog.ts's Item; switch to `api::catalog::Item`/`to_item` when that lands (same fields).

## qr.rs
`qr::Qr::encode(&code.uri_complete)?.draw(size_px) -> QrDraw { pixels, cell, dark: Vec<Rect> }`: fill a white
`pixels`x`pixels` square (the quiet zone is inside), then each `dark` rect in black. Modules are whole pixels
(`size_px` = 232 layout units * 1.5 = 348 on the 1920x1080 canvas). Row runs are merged (a few hundred rects).

## settings.rs
`Settings::rows()` (the rows now shown; Farveknapper only on the LG remote), each `Setting { id, label, key, default,
choices: &[Choice{value,label,text,action}], effect }`; `value_label(id)`, `current_choice(id)`, `set(id, value) ->
Effect` (`RebuildLive`, `ApplyRemote`, `Reload` for theme, `None`). "Vis fjernbetjeningen" is a `ChoiceAction::ShowRemote`
choice. `about()` gives the Om pane. Typed getters for the app/players: `live_page()`, `remote_kind()`, `colour_keys()`,
`wished_subtitles()/access()/quality()`, `chosen_last()`, `wish_*` setters, `Quality::height()`, `Subtitles::among(options)`,
`Access::among(options)`.

## Not ported / left for later
- UI views themselves (account page, settings page, panel, toasts) and `loginChanged` rebuilding of sections.
- `core/network.ts`-style online check (the `isOnline()` branch of the old-engine error message is webOS 1-2 only; not needed).
- Request coalescing of identical in-flight cached calls (api/cache.ts shares one download); the cache here only stores results.
- Theme choice list is one choice, "Standard" (the web app's single "Bolli"); extend `THEME_CHOICES` with the native themes.

## UI wiring (done, UI-account phase)
- `core/src/session.rs`: `session::init(&data_dir)` at app start (store, saved login, `Account`, `Settings`; `get()`/`logged_in()`/`settings()`/`store()` for the
  rest; before `init`, i.e. in host tests, logged out and in-memory settings). `LoginSession` is the `playback::Session` of the stream lookups
  (account token) and conversions `from_account`/`to_account` between `api::account::Item` and `api::catalog::Item`.
- `api/catalog.rs` is login-aware through it: `/page` from the non-CDN host with the registered params, `get_with_login` for every GET, user rows
  (`Source::User`) and recommendations through `Account`, `get_next`/`get_related` through `Account`.
- `playstate.rs`: wishes = saved settings (`wishes()`, `change_wishes`, `live_wishes()` for `live::player::Wishes`), `StoreResume` (+ `sync_watched()`),
  `report_to_dr`, `player_closed()` (= `refreshPersonalAfter`).
- `app.rs`: polls `account.subscribe()` each frame (`ListChanged` and `RefreshPersonal` to every view through `View::list_changed` /
  `refresh_personal`, `LoginChanged` rebuilds Forside and clears the caches), `on_login_ended` toast, `keep_alive`.
- Views: `views/account.rs` (Konto), `views/settings.rs` (Indstillinger), `views/personal.rs` (LIST and 0 keys), `RowView::{refresh, reset, remove, insert}`.

## Min liste button and Markér som set (0.8.1)

Both live in core and are shared with the desktop app. A screen owns a `mylist::ListButton` (state: `is_on`, `icon()`, `label()`) and
calls `press(logged_in)`, which switches at once and says what to ask DR (`Press::Add` / `Remove`; `Login` logged out; `Wait` while the
last press is unanswered). It runs `mylist::add_job` / `remove_job(account, item, title)` / `check_job` on a worker; their answer
(`Toggled { on, toast }`) goes to `done`, which also turns a failed press back. `heard(list, item_id, index)` follows a `ListChange`.
`Account::on_list` reads DR's whole bookmarks map (cached `WATCHED_TTL_MS`, forgotten on every change here), `Account::remove_from_list`
takes the series of an episode off, `Account::mark_watched(&[(id, seconds)], seen)` reports a mark.

`marking::offers(w, duration)` / `season_offers(count)` say which of Markér som set / ikke set a title or season offers,
`marking::apply(store, items, mark)` keeps it in the resume store (held against DR's older map until DR agrees or
`playstate::MARK_HOLD`, 10 min) and returns what was there before; `marking::report(account, store, before, items, mark,
duration_of)` tells DR (nothing logged out), takes a missing length from the catalog page (`catalog_duration`; still
none: kept here only and the toast says so) and puts back what DR refused, with a toast counting them.
`panel::marking_buttons` / `season_marking_buttons` build the panel buttons, which `panel::hold_content_with` puts between Tilføj til Min
liste and Fjern fra (`HoldAction::Mark`, `HoldAction::MarkSeason`).
