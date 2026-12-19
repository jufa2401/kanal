//! The logged-in user's own data on DR: "Se videre" (continue watching) and watched positions, "Min liste"
//! (bookmarks), DR's recommendations, what plays next / related. Port of the account parts of
//! src/dr/api/catalog.ts, src/dr/api/playback.ts (watched), src/dr/ui/actions.ts (list actions) and
//! main.ts (`refreshPersonalAfter`, list changes).
//!
//! All calls block: run them on a worker thread. Replies are cached in memory like api/cache.ts (a URL is asked
//! at most once per TTL; `forget` after a change). The UI hears about changes through `subscribe`.
//!
//! `Item` is catalog.ts's Item as `to_item` reduces DR's JSON to it. TODO: when api/catalog.rs lands, use its
//! Item/to_item (same fields) instead of this copy.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use super::auth::Auth;
use super::http::{HttpError, Method, url_encode};

/// DR's new backend (issue #1), where the login's tokens are from. The user's lists and positions are there under the
/// old paths, keyed by the new backend's UUIDs (DR moved the user's data).
pub const API_LOGIN: &str = super::auth::API;
/// The parameters of the user's own lists (the long set timed out (504) on the old backend); the new backend wants
/// `geoLocation` on every call
pub const SHORT_LOGIN: &str = "device=web_browser&lang=da&sub=Registered&segments=drtv%2Coptedin&geoLocation=dk";
pub const LIST_SIZE: usize = 24;
const RECOMMENDED: usize = 18;
/// Watched positions change while the user watches
pub const WATCHED_TTL_MS: i64 = 60 * 1000;
pub const PAGE_TTL_MS: i64 = 5 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Images {
    pub tile: String,
    pub poster: String,
    pub wallpaper: String,
}

/// DR's live sport and events
#[derive(Debug, Clone, PartialEq)]
pub struct LiveEvent {
    pub start: i64,
    pub end: i64,
    pub channel_id: String,
    /// The recording once it is over ('' = none)
    pub vod_id: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// episode | program | movie | season | show | link | channel | event
    pub kind: String,
    pub title: String,
    /// "Sæson 2, afsnit 4" or DR's extra details line
    pub subtitle: String,
    pub description: String,
    pub path: String,
    /// /se/... when the item itself is playable
    pub watch_path: String,
    /// seconds, 0 when unknown
    pub duration: f64,
    pub episode_number: u32,
    pub season_number: u32,
    pub year: u32,
    pub images: Images,
    /// How far the user has watched it (0..1), for "Se videre"
    pub progress: Option<f64>,
    /// Episodes and seasons: their series (what "Min liste" keeps for them)
    pub show_id: Option<String>,
    pub event: Option<LiveEvent>,
    /// The short preview clip and the trailers' watch paths (catalog::preview_url / trailer_paths)
    pub preview: String,
    pub trailers: Vec<String>,
}

/// A text DR's editors wrote ('' for none, and for DR's placeholder for one not written: a link item's "LinkItem")
fn written(text: Option<&str>) -> &str {
    let Some(t) = text else { return "" };
    let trimmed = t.trim();
    let placeholder = trimmed.strip_suffix("Item").is_some_and(|stem| {
        let mut chars = stem.chars();
        chars.next().is_some_and(|c| c.is_ascii_uppercase()) && chars.all(|c| c.is_ascii_alphabetic())
    });
    if t.is_empty() || placeholder { "" } else { t }
}

fn id_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn count(v: &Value) -> u32 {
    v.as_f64().filter(|n| *n > 0.0).unwrap_or(0.0) as u32
}


/// catalog.ts `toItem`
pub fn to_item(raw: &Value) -> Item {
    let cf = &raw["customFields"];
    let img = &raw["images"];
    let kind = raw["type"].as_str().unwrap_or("");
    let subtitle = if kind == "link" {
        String::new()
    } else {
        let ctx = raw["contextualTitle"].as_str().unwrap_or("");
        if !ctx.is_empty() { ctx.to_string() } else { cf["ExtraDetails"].as_str().map(str::to_string).unwrap_or_else(|| if cf["ExtraDetails"].is_number() { id_text(&cf["ExtraDetails"]) } else { String::new() }) }
    };
    let text = |k: &str| img[k].as_str().unwrap_or("").to_string();
    let short = written(raw["shortDescription"].as_str());
    let mut item = Item {
        id: id_text(&raw["id"]),
        kind: kind.to_string(),
        title: raw["title"].as_str().unwrap_or("").to_string(),
        subtitle,
        description: if short.is_empty() { written(raw["description"].as_str()).to_string() } else { short.to_string() },
        path: raw["path"].as_str().unwrap_or("").to_string(),
        watch_path: raw["watchPath"].as_str().unwrap_or("").to_string(),
        duration: raw["duration"].as_f64().unwrap_or(0.0),
        episode_number: count(&raw["episodeNumber"]),
        season_number: count(&raw["seasonNumber"]),
        year: count(&raw["releaseYear"]),
        images: Images { tile: text("tile"), poster: text("poster"), wallpaper: text("wallpaper") },
        progress: None,
        show_id: None,
        event: None,
        preview: super::catalog::preview_url(raw),
        trailers: super::catalog::trailer_paths(raw),
    };
    let show = id_text(&raw["showId"]);
    if !show.is_empty() && show != "0" {
        item.show_id = Some(show);
    }
    if kind == "event"
        && let (Some(start), Some(end)) = (raw["eventStartDate"].as_str().filter(|s| !s.is_empty()), raw["eventEndDate"].as_str().filter(|s| !s.is_empty()))
    {
        // The recording's page path (catalog::recording_path), as catalogue and search give it
        let vod_id = super::catalog::recording_path(raw);
        item.event = Some(LiveEvent {
            start: super::auth::parse_iso_ms(start).unwrap_or(0),
            end: super::auth::parse_iso_ms(end).unwrap_or(0),
            channel_id: id_text(&cf["ChannelId"]),
            vod_id: vod_id.to_string(),
        });
    }
    item
}

fn map_items(list: &Value) -> Vec<Item> {
    list.as_array().map(|a| a.iter().map(to_item).collect()).unwrap_or_default()
}

/// The user's own lists the remote's keys change: "Se videre" and "Min liste"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserList {
    Continue,
    Bookmarks,
}

impl UserList {
    /// The list as DR's page entries name it (their list id)
    pub fn from_list_id(id: &str) -> Option<UserList> {
        match id {
            "ContinueWatching" => Some(UserList::Continue),
            "Bookmarks" => Some(UserList::Bookmarks),
            _ => None,
        }
    }

    /// actions.ts NAMES
    pub fn name(self) -> &'static str {
        match self {
            UserList::Continue => "Se videre",
            UserList::Bookmarks => "Min liste",
        }
    }

    /// The name in DR's /account/profile/<name>
    pub fn api_name(self) -> &'static str {
        match self {
            UserList::Continue => "continue-watching",
            UserList::Bookmarks => "bookmarks",
        }
    }
}

/// One of the user's lists changed (the web app's ListChange)
#[derive(Debug, Clone, PartialEq)]
pub struct ListChange {
    pub list: UserList,
    pub item: Item,
    /// Its index in DR's list; -1: removed
    pub index: i64,
}

/// What the UI thread hears (see `Account::subscribe`)
#[derive(Debug, Clone, PartialEq)]
// One short-lived value per event (moved to the UI thread once): boxing the item would touch every match
#[allow(clippy::large_enum_variant)]
pub enum PersonalEvent {
    /// Add or remove the tile on every screen that shows the list (each view's `listChanged`)
    ListChanged(ListChange),
    /// Something was watched and DR has the position: refetch "Se videre" and "Se igen" on every page (each
    /// view's `refreshPersonal`; "Min liste" stays as it is)
    RefreshPersonal,
    /// Logged in or out, or DR ended the login: build the catalogue sections again (main.ts `loginChanged`)
    LoginChanged,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Watched {
    pub position: f64,
    pub fully_watched: bool,
    /// DR's `lastWatchedDate` (Unix ms), when it sends one: what the sync compares with the local copy
    pub last_watched_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserListPage {
    /// Items in DR's whole list (it only comes with the list)
    pub size: usize,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recommendations {
    /// The row's title, completed by DR where the row's ended in ":" ("Fordi du så: Testprogram")
    pub title: String,
    pub items: Vec<Item>,
}

/// "Fordi du så:" is completed by DR ("Fordi du så: Testprogram"); other titles there are internal
pub fn complete_title(row_title: &str, list_title: &str) -> String {
    if row_title.ends_with(':') && list_title.starts_with(row_title) { list_title.to_string() } else { row_title.to_string() }
}

/// What "Min liste" keeps for an item: the series of an episode or a season, as DR's series page does
pub fn list_id(item: &Item) -> &str {
    item.show_id.as_deref().unwrap_or(&item.id)
}

/// True for what can go on "Min liste" (not links, channels, events or "Se alle"; `is_more`: a "Se alle" tile)
pub fn listable(item: &Item, is_more: bool) -> bool {
    !is_more && matches!(item.kind.as_str(), "show" | "season" | "episode" | "program" | "movie")
}

/// How far a title is watched, for "Se videre" tiles (None: not started, unknown length, or watched to the end)
pub fn progress_of(item: &Item, watched: Option<&Watched>) -> Option<f64> {
    let w = watched?;
    (w.position > 0.0 && item.duration > 0.0 && !w.fully_watched).then(|| (w.position / item.duration).min(1.0))
}

/// "Press again to confirm": the first press asks, a second press of the same key within `CONFIRM_MS` confirms
/// (0 on a tile removes it from its list; the logout in the logo's list)
#[derive(Debug, Default)]
pub struct Confirm {
    asked_for: String,
    until: i64,
}

impl Confirm {
    /// True when this press confirms; else it is asked for (and the UI shows the question)
    pub fn press(&mut self, key: &str, now: i64) -> bool {
        if self.asked_for != key || now > self.until {
            self.asked_for = key.to_string();
            self.until = now + super::auth::CONFIRM_MS;
            return false;
        }
        self.asked_for.clear();
        true
    }
}

/// The toast asking for a second press of 0 on a tile
pub fn remove_question(title: &str, list: UserList) -> String {
    format!("Tryk 0 igen for at fjerne \"{title}\" fra {}", list.name())
}

/// What LIST on a tile did (actions.ts `listKey`); `toast` is the message to show
#[derive(Debug, Clone, PartialEq)]
// Returned once per LIST press: boxing the item would touch every match
#[allow(clippy::large_enum_variant)]
pub enum ListKey {
    /// Not something that goes on "Min liste": the key does nothing there
    NotListable,
    /// Logged out
    NeedLogin,
    AlreadyThere,
    Failed,
    /// Added; `found` is the item as DR lists it and its index when DR's first page has it (the views insert it)
    Added { title: String, found: Option<(Item, usize)> },
}

impl ListKey {
    pub fn toast(&self) -> Option<String> {
        match self {
            ListKey::NotListable => None,
            ListKey::NeedLogin => Some(super::auth::text::LOGIN_FOR_LIST.to_string()),
            ListKey::AlreadyThere => Some("Den er allerede på Min liste.".to_string()),
            ListKey::Failed => Some("Kunne ikke tilføje den lige nu. Prøv igen.".to_string()),
            ListKey::Added { title, .. } => Some(format!("\"{title}\" er tilføjet til Min liste")),
        }
    }
}

/// The reply of a position report on its way: `recv` gives DR's answer (see `Account::report_position_async`)
pub type Reported = Receiver<Result<(), String>>;

struct Cache {
    /// url -> (time, value)
    entries: HashMap<String, (i64, Value)>,
    /// Counts forget() calls: a reply asked for before one is not kept
    forgets: u64,
}

struct Inner {
    auth: Auth,
    cache: Mutex<Cache>,
    listeners: Mutex<Vec<Sender<PersonalEvent>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The account's data; cheap to clone, usable from any thread
#[derive(Clone)]
pub struct Account {
    inner: Arc<Inner>,
}

fn user_error(e: &HttpError) -> String {
    format!("{e}")
}

/// Whether DR's map of a list (id -> entry) has `id`
fn is_marked(map: &Value, id: &str) -> bool {
    let there = &map[id];
    !there.is_null() && *there != false
}

impl Account {
    pub fn new(auth: Auth) -> Account {
        Account { inner: Arc::new(Inner { auth, cache: Mutex::new(Cache { entries: HashMap::new(), forgets: 0 }), listeners: Mutex::new(Vec::new()) }) }
    }

    pub fn auth(&self) -> &Auth {
        &self.inner.auth
    }

    // ---- events

    /// A receiver of the changes (try_recv on each frame, and pass them to the views). Every call is a receiver of
    /// its own; a dropped one is forgotten.
    pub fn subscribe(&self) -> Receiver<PersonalEvent> {
        let (tx, rx) = channel();
        lock(&self.inner.listeners).push(tx);
        rx
    }

    pub fn notify(&self, event: PersonalEvent) {
        lock(&self.inner.listeners).retain(|tx| tx.send(event.clone()).is_ok());
    }

    /// Logged in or out: DR sends other pages (personal rows), so forget what was fetched and tell the views.
    /// (Call after `Auth::logout`, after a finished login, and from `Auth::on_login_ended`.)
    pub fn login_changed(&self) {
        self.clear_cache();
        self.notify(PersonalEvent::LoginChanged);
    }

    // ---- cache

    fn cached(&self, url: &str, ttl_ms: i64) -> Result<Value, HttpError> {
        let now = self.inner.auth.now();
        let asked = {
            let cache = lock(&self.inner.cache);
            if let Some((time, value)) = cache.entries.get(url)
                && now - time < ttl_ms
            {
                return Ok(value.clone());
            }
            cache.forgets
        };
        let value = self.inner.auth.get_with_login(url)?;
        let mut cache = lock(&self.inner.cache);
        if cache.forgets == asked {
            cache.entries.insert(url.to_string(), (now, value.clone()));
            if cache.entries.len() > 200 {
                let oldest = cache.entries.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    cache.entries.remove(&k);
                }
            }
        }
        Ok(value)
    }

    /// Forget the URLs containing `matching` (a list the user just changed)
    pub fn forget(&self, matching: &str) {
        let mut cache = lock(&self.inner.cache);
        cache.forgets += 1;
        cache.entries.retain(|url, _| !url.contains(matching));
    }

    /// Forget everything (logging in or out changes what DR sends)
    pub fn clear_cache(&self) {
        let mut cache = lock(&self.inner.cache);
        cache.forgets += 1;
        cache.entries.clear();
    }

    // ---- watched

    fn profile_map(&self, name: &str) -> Result<Value, HttpError> {
        let raw = self.cached(&format!("{API_LOGIN}/account/profile/{name}?{SHORT_LOGIN}"), WATCHED_TTL_MS)?;
        Ok(if raw.is_object() { raw } else { Value::Object(Default::default()) })
    }

    /// How far the user got in each title (DR's map of item id to position); empty when DR has none
    pub fn watched(&self) -> Result<HashMap<String, Watched>, HttpError> {
        Ok(self
            .profile_map("watched")?
            .as_object()
            .map(|o| o.iter().map(|(id, w)| (id.clone(), Watched {
                position: w["position"].as_f64().unwrap_or(0.0),
                fully_watched: w["isFullyWatched"] == true,
                last_watched_ms: w["lastWatchedDate"].as_str().and_then(crate::danish_time::parse_iso),
            })).collect())
            .unwrap_or_default())
    }

    /// Where the user stopped watching (seconds; 0 = from the start, also when DR cannot be asked)
    pub fn watched_position(&self, item_id: &str) -> f64 {
        match self.watched() {
            Ok(map) => map.get(item_id).filter(|w| w.position > 0.0 && !w.fully_watched).map(|w| w.position).unwrap_or(0.0),
            Err(_) => 0.0,
        }
    }

    /// Reports the watched position to DR, so "Se videre" and resuming work on every device; the cached lists
    /// are dropped so the next look asks DR again
    pub fn report_position(&self, item_id: &str, seconds: f64) -> Result<(), HttpError> {
        // `PUT /account/profile/watched/{itemId}?position=` with the profile token, as DR's web app sends it to the new
        // backend (its bundle, 2026-12-19); not yet seen answering a login (issue #1)
        let url = format!(
            "{API_LOGIN}/account/profile/watched/{}?position={}&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered&geoLocation=dk",
            url_encode(item_id),
            seconds.max(0.0).floor() as u64
        );
        self.inner.auth.send_with_login(Method::Put, &url)?;
        self.forget("/account/profile/watched");
        self.forget("continue-watching");
        Ok(())
    }

    /// `report_position` on its own thread (the player is closing): the result comes on the channel
    pub fn report_position_async(&self, item_id: &str, seconds: f64) -> Reported {
        let (tx, rx) = channel();
        let (account, id) = (self.clone(), item_id.to_string());
        std::thread::spawn(move || {
            let _ = tx.send(account.report_position(&id, seconds).map_err(|e| user_error(&e)));
        });
        rx
    }

    /// main.ts `refreshPersonalAfter`: what was just watched moves in "Se videre" (on every page that has it),
    /// once DR has the position. `reported`: what the player's stop gave (None: nothing was reported, nothing
    /// changes). Then `PersonalEvent::RefreshPersonal` is sent. A failed report refreshes nothing.
    pub fn refresh_personal_after(&self, reported: Option<Reported>) {
        let Some(reported) = reported else { return };
        let account = self.clone();
        std::thread::spawn(move || {
            if let Ok(Ok(())) = reported.recv() {
                account.notify(PersonalEvent::RefreshPersonal);
            }
        });
    }

    // ---- lists

    /// One page of "Se videre" or "Min liste" by DR's paging path (a row's `next`/`pages`, which already carries
    /// page and sub). "Se videre" comes with its tiles' progress.
    pub fn user_list(&self, list: UserList, path: &str) -> Result<UserListPage, HttpError> {
        let path = user_list_path(path);
        let url = format!("{API_LOGIN}{path}&page_size={LIST_SIZE}&device=web_browser&lang=da&geoLocation=dk");
        let raw = self.cached(&url, PAGE_TTL_MS)?;
        let mut items = map_items(&raw["items"]);
        if list == UserList::Continue {
            // Without the positions the tiles show no progress
            if let Ok(watched) = self.watched() {
                for item in &mut items {
                    item.progress = progress_of(item, watched.get(&item.id));
                }
            }
        }
        Ok(UserListPage { size: raw["size"].as_f64().unwrap_or(0.0) as usize, items })
    }

    /// DR's own "Min liste" list (first page is `page` 1), as the profile has it
    pub fn bookmark_items(&self, page: usize) -> Result<Vec<Item>, HttpError> {
        let url = format!("{API_LOGIN}/account/profile/bookmarks/list?page={page}&page_size={LIST_SIZE}&{SHORT_LOGIN}");
        Ok(map_items(&self.cached(&url, PAGE_TTL_MS)?["items"]))
    }

    /// Where DR's "Min liste" shows `id`: the item as listed there (the series of an episode) and its place;
    /// None when it is not on the first page
    pub fn find_in_list(&self, id: &str) -> Result<Option<(Item, usize)>, HttpError> {
        Ok(self.bookmark_items(1)?.into_iter().enumerate().find(|(_, it)| it.id == id).map(|(i, it)| (it, i)))
    }

    /// Put item on "Min liste"; false when it is there already
    pub fn add_to_list(&self, item: &Item) -> Result<bool, HttpError> {
        let id = list_id(item);
        if is_marked(&self.profile_map("bookmarks")?, id) {
            return Ok(false);
        }
        // `PUT /account/profile/bookmarks/{itemId}` with the profile token, as DR's web app does (issue #1)
        self.inner.auth.send_with_login(Method::Put, &format!("{API_LOGIN}/account/profile/bookmarks/{}?{SHORT_LOGIN}", url_encode(id)))?;
        self.forget("bookmarks");
        Ok(true)
    }

    /// Whether `item` is on "Min liste" (an episode: its series), by DR's whole map of the list, not only its first
    /// page. Cached for a minute (`WATCHED_TTL_MS`) and forgotten when the list changes here.
    pub fn on_list(&self, item: &Item) -> Result<bool, HttpError> {
        Ok(is_marked(&self.profile_map("bookmarks")?, list_id(item)))
    }

    /// Take `item` off "Min liste" (an episode: its series, as `add_to_list` put it): Ok(toast) once DR has removed
    /// it and the views are told, Err(toast)
    pub fn remove_from_list(&self, item: &Item) -> Result<String, String> {
        let listed = Item { id: list_id(item).to_string(), ..item.clone() };
        self.remove_key(UserList::Bookmarks, &listed)
    }

    /// The held-OK panel's "Markér som set" / "ikke set": tells DR where each title stands (`items`: id and length in
    /// seconds). Seen = the position is the end (DR then counts it as fully watched, as when the player reaches it);
    /// not seen = position 0 and off "Se videre". Once DR has answered, every screen is told (`RefreshPersonal`).
    /// A title of unknown length cannot be reported as seen (it counts as refused). Err: the ids DR did not take.
    pub fn mark_watched(&self, items: &[(String, f64)], seen: bool) -> Result<(), Vec<String>> {
        let mut failed = Vec::new();
        let mut sent = false;
        for (id, duration) in items {
            if seen && *duration < 1.0 {
                failed.push(id.clone());
                continue;
            }
            match self.report_position(id, if seen { *duration } else { 0.0 }) {
                Ok(()) => sent = true,
                Err(_) => {
                    failed.push(id.clone());
                    continue;
                }
            }
            if !seen {
                // DR keeps a part-watched title in "Se videre" until it is taken off (not there: nothing to take off)
                let _ = self.remove_from_user_list(UserList::Continue, &Item { id: id.clone(), ..Item::default() });
            }
        }
        if sent {
            self.notify(PersonalEvent::RefreshPersonal);
        }
        if failed.is_empty() { Ok(()) } else { Err(failed) }
    }

    /// Take an item off "Se videre" or "Min liste" (the X on the tile there); the tile is the listed item itself
    pub fn remove_from_user_list(&self, list: UserList, item: &Item) -> Result<(), HttpError> {
        let name = list.api_name();
        // Unverified on the new backend (issue #1)
        self.inner.auth.send_with_login(Method::Delete, &format!("{API_LOGIN}/account/profile/{name}/{}?{SHORT_LOGIN}", url_encode(&item.id)))?;
        // The next look at the list asks DR again
        self.forget(name);
        Ok(())
    }

    // ---- the key actions (actions.ts)

    /// LIST on a tile: put it on "Min liste". Tells the views (`ListChanged`) when DR's list has it; show
    /// `ListKey::toast()`.
    pub fn list_key(&self, item: &Item, is_more: bool) -> ListKey {
        if !listable(item, is_more) {
            return ListKey::NotListable;
        }
        if !self.inner.auth.is_logged_in() {
            return ListKey::NeedLogin;
        }
        match self.add_to_list(item) {
            Err(_) => ListKey::Failed,
            Ok(false) => ListKey::AlreadyThere,
            Ok(true) => {
                let found = self.find_in_list(list_id(item)).ok().flatten();
                if let Some((listed, index)) = &found {
                    self.notify(PersonalEvent::ListChanged(ListChange { list: UserList::Bookmarks, item: listed.clone(), index: *index as i64 }));
                }
                ListKey::Added { title: found.as_ref().map(|(it, _)| it.title.clone()).unwrap_or_else(|| item.title.clone()), found }
            }
        }
    }

    /// 0 (confirmed) or "Fjern fra ..." on a tile: Ok(toast) once DR has removed it and the views are told, Err(toast)
    pub fn remove_key(&self, list: UserList, item: &Item) -> Result<String, String> {
        match self.remove_from_user_list(list, item) {
            Ok(()) => {
                self.notify(PersonalEvent::ListChanged(ListChange { list, item: item.clone(), index: -1 }));
                Ok(format!("\"{}\" er fjernet fra {}", item.title, list.name()))
            }
            Err(_) => Err("Kunne ikke fjerne den lige nu. Prøv igen.".to_string()),
        }
    }

    // ---- recommendations, next, related

    /// DR's recommendation row (`row_id`: the list id of its RecommendationEntry; `content_id`: on a programme
    /// page, what they are for)
    /// (Not checked on the new backend, issue #1: the row ids come from its pages' entries.)
    pub fn recommendations(&self, row_id: &str, content_id: &str, row_title: &str) -> Result<Recommendations, HttpError> {
        let mut url = format!("{API_LOGIN}/recommendations/{row_id}?item_limit={RECOMMENDED}");
        if !content_id.is_empty() {
            url.push_str(&format!("&content_id={}", url_encode(content_id)));
        }
        url.push_str(&format!("&{SHORT_LOGIN}"));
        let raw = self.cached(&url, PAGE_TTL_MS)?;
        Ok(Recommendations { title: complete_title(row_title, raw["title"].as_str().unwrap_or("")), items: map_items(&raw["items"]) })
    }

    /// What DR plays after an item: the next episode, also into the next season. None after a film, a single
    /// programme or a series' last episode (DR then answers with an empty body).
    pub fn next(&self, item_id: &str) -> Result<Option<Item>, HttpError> {
        let raw = self.inner.auth.get_with_login(&format!("{API_LOGIN}/account/profile/items/{}/next?{SHORT_LOGIN}", url_encode(item_id)))?;
        Ok(raw.get("next").filter(|n| n.is_object()).map(to_item))
    }

    /// DR's "Du vil måske også kunne lide" for an item (other series and films)
    pub fn related(&self, item_id: &str) -> Result<Vec<Item>, HttpError> {
        let raw = self.cached(&format!("{API_LOGIN}/items/{}/related?{SHORT_LOGIN}", url_encode(item_id)), PAGE_TTL_MS)?;
        // `{"items": [...]}`, or the bare list
        Ok(map_items(if raw.is_array() { &raw } else { &raw["items"] }))
    }
}

/// The paging path of a front-page user row as the new backend answers it. Its pages name
/// `/account/profiles/watched/list` and `/account/profiles/bookmarks/list`, which give 404 (seen 2026-12-14); DR's web
/// app reads `/account/profile/continue-watching/list` and `/account/profile/bookmarks/list`, as the old backend named
/// them. Other paths are kept.
pub fn user_list_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("/account/profiles/watched/list") {
        return format!("/account/profile/continue-watching/list{rest}");
    }
    match path.strip_prefix("/account/profiles/") {
        Some(rest) => format!("/account/profile/{rest}"),
        None => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::auth::{Session, Token};
    use super::super::http::mock::{MockHttp, err};
    use super::super::store::{Store, keys};
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn rig(logged_in: bool) -> (Account, Arc<MockHttp>) {
        let store = Arc::new(Store::in_memory());
        if logged_in {
            let now = super::super::auth::now_ms();
            let t = |v: &str| Token { value: v.into(), issued: now, expires: now + 48 * 3_600_000, refreshable: true };
            store.save(keys::SESSION, &Session { refresh_token: "r".into(), account: Some(t("acc")), profile: Some(t("prof")), profile_id: "p".into(), name: "J".into(), api: super::super::auth::API.into() });
        }
        let http = Arc::new(MockHttp::new());
        (Account::new(Auth::new(store, http.clone())), http)
    }

    fn item(id: &str, kind: &str, title: &str) -> Item {
        Item { id: id.into(), kind: kind.into(), title: title.into(), ..Default::default() }
    }

    const LIST: &str = r#"{"size": 31, "items": [
        {"id": 4001, "type": "episode", "title": "Testprogram", "contextualTitle": "Sæson 2, afsnit 4", "duration": 1000, "path": "/episode/testprogram-4001", "showId": 77,
         "images": {"tile": "https://img/t.jpg", "poster": "https://img/p.jpg"}, "shortDescription": "LinkItem", "description": "Nyheder"},
        {"id": "4002", "type": "movie", "title": "Film", "duration": 5400, "releaseYear": 2019, "customFields": {"ExtraDetails": "2019"}}
    ]}"#;

    #[test]
    fn to_item_reduces_drs_json() {
        let raw: Value = serde_json::from_str(LIST).unwrap();
        let a = to_item(&raw["items"][0]);
        assert_eq!((a.id.as_str(), a.kind.as_str(), a.title.as_str(), a.subtitle.as_str()), ("4001", "episode", "Testprogram", "Sæson 2, afsnit 4"));
        // DR's placeholder for an unwritten text is skipped, the other text is used
        assert_eq!(a.description, "Nyheder");
        assert_eq!((a.show_id.as_deref(), a.images.tile.as_str(), a.images.wallpaper.as_str()), (Some("77"), "https://img/t.jpg", ""));
        assert_eq!(list_id(&a), "77");
        let b = to_item(&raw["items"][1]);
        assert_eq!((b.id.as_str(), b.subtitle.as_str(), b.year, b.show_id.clone()), ("4002", "2019", 2019, None));
        assert_eq!(list_id(&b), "4002");
        // A link has no subtitle (its contextualTitle is an editors' label)
        let link = to_item(&json!({"id": 1, "type": "link", "contextualTitle": "DRTV Kategori | Nyheder", "title": "Nyheder"}));
        assert_eq!(link.subtitle, "");
        // Events
        let ev = to_item(&json!({"id": 9, "type": "event", "eventStartDate": "2027-01-15T10:00:00Z", "eventEndDate": "2027-01-15T12:00:00Z", "vodItemWatchPath": "/se/x_1234", "vodItemId": "0b1c2d3e-0000-4000-8000-000000000001", "customFields": {"ChannelId": "192100"}}));
        let e = ev.event.unwrap();
        assert_eq!((e.start, e.end - e.start, e.channel_id.as_str(), e.vod_id.as_str()), (1_800_007_200_000, 7_200_000, "192100", "/se/x_1234"));
        // The recording is its page path: customFields.VodItemPath first (what DR's web app reads)
        let ev = to_item(&json!({"id": 9, "type": "event", "eventStartDate": "2027-01-15T10:00:00Z", "eventEndDate": "2027-01-15T12:00:00Z", "vodItemWatchPath": "/se/x_1234", "customFields": {"VodItemPath": "/se/y_5678"}}));
        assert_eq!(ev.event.unwrap().vod_id, "/se/y_5678");
        // DR sometimes sends ChannelId as a number
        let ev = to_item(&json!({"id": 9, "type": "event", "eventStartDate": "2027-01-15T10:00:00Z", "eventEndDate": "2027-01-15T12:00:00Z", "customFields": {"ChannelId": 20875}}));
        assert_eq!(ev.event.unwrap().channel_id, "20875");
    }

    #[test]
    fn written_texts() {
        assert_eq!(written(Some("LinkItem")), "");
        assert_eq!(written(Some("  ShowItem ")), "");
        assert_eq!(written(Some("Rigtig tekst")), "Rigtig tekst");
        assert_eq!(written(Some("Item")), "Item");
        assert_eq!(written(None), "");
    }

    #[test]
    fn listable_things() {
        assert!(listable(&item("1", "show", "x"), false) && listable(&item("1", "episode", "x"), false));
        assert!(!listable(&item("1", "link", "x"), false) && !listable(&item("1", "channel", "x"), false) && !listable(&item("1", "event", "x"), false));
        assert!(!listable(&item("1", "show", "x"), true));
    }

    #[test]
    fn watched_map_and_positions() {
        let (acc, http) = rig(true);
        let url = format!("{API_LOGIN}/account/profile/watched?{SHORT_LOGIN}");
        http.on(Method::Get, &url, Ok(r#"{"4001": {"position": 250, "isFullyWatched": false}, "4002": {"position": 5400, "isFullyWatched": true}, "4003": {}}"#));
        assert_eq!(acc.watched_position("4001"), 250.0);
        // Fully watched, unknown and empty entries start from the beginning
        assert_eq!((acc.watched_position("4002"), acc.watched_position("9"), acc.watched_position("4003")), (0.0, 0.0, 0.0));
        // Cached: one request
        assert_eq!(http.count(Method::Get, API_LOGIN), 1);
        assert_eq!(http.requests()[0].headers[0].1, "Bearer prof");
    }

    #[test]
    fn watched_carries_the_last_watched_date() {
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"a1": {"itemId": "a1", "position": 12, "isFullyWatched": false, "firstWatchedDate": "2026-12-01T10:00:00.000Z", "lastWatchedDate": "2026-12-02T10:00:00.500Z"}, "b2": {"position": 3}}"#));
        let map = acc.watched().unwrap();
        assert_eq!(map["a1"].last_watched_ms, crate::danish_time::parse_iso("2026-12-02T10:00:00.500Z"));
        assert!(map["a1"].last_watched_ms.is_some());
        assert_eq!(map["b2"].last_watched_ms, None);
    }

    #[test]
    fn watched_empty_body_and_errors() {
        let (acc, http) = rig(true);
        http.once(Method::Get, API_LOGIN, Ok(""));
        assert!(acc.watched().unwrap().is_empty());
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Err(err(504, "")));
        assert!(acc.watched().is_err());
        assert_eq!(acc.watched_position("1"), 0.0);
    }

    #[test]
    fn report_position_puts_and_forgets() {
        let (acc, http) = rig(true);
        let watched = format!("{API_LOGIN}/account/profile/watched?");
        http.on(Method::Get, &watched, Ok(r#"{"4001": {"position": 10}}"#));
        http.on(Method::Put, API_LOGIN, Ok(""));
        assert_eq!(acc.watched_position("4001"), 10.0);
        acc.report_position("4001", 321.9).unwrap();
        let put = http.requests().into_iter().find(|r| r.method == Method::Put).unwrap();
        assert_eq!(put.url, format!("{API_LOGIN}/account/profile/watched/4001?position=321&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered&geoLocation=dk"));
        // The next look asks DR again
        acc.watched_position("4001");
        assert_eq!(http.count(Method::Get, &watched), 2);
    }

    #[test]
    fn user_list_continue_has_progress() {
        let (acc, http) = rig(true);
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/continue-watching/list?page=1&sub=Registered&page_size=24"), Ok(LIST));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/watched?"), Ok(r#"{"4001": {"position": 250}, "4002": {"position": 5400, "isFullyWatched": true}}"#));
        let path = "/account/profile/continue-watching/list?page=1&sub=Registered";
        let page = acc.user_list(UserList::Continue, path).unwrap();
        assert_eq!(page.size, 31);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].progress, Some(0.25));
        assert_eq!(page.items[1].progress, None);
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}{path}&page_size=24&device=web_browser&lang=da&geoLocation=dk"));
        // Min liste: no progress, no watched request
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Ok(LIST));
        let page = acc.user_list(UserList::Bookmarks, "/account/profile/bookmarks/list?page=1").unwrap();
        assert!(page.items.iter().all(|i| i.progress.is_none()));
        assert_eq!(http.requests().len(), 1);
    }

    #[test]
    fn continue_list_without_positions_still_lists() {
        let (acc, http) = rig(true);
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/continue"), Ok(LIST));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/watched"), Err(err(504, "")));
        let page = acc.user_list(UserList::Continue, "/account/profile/continue-watching/list?page=1").unwrap();
        assert_eq!(page.items.len(), 2);
        assert!(page.items[0].progress.is_none());
    }

    #[test]
    fn progress_rules() {
        let mut i = item("1", "episode", "x");
        i.duration = 1000.0;
        assert_eq!(progress_of(&i, Some(&Watched { position: 2000.0, fully_watched: false, ..Default::default() })), Some(1.0));
        assert_eq!(progress_of(&i, Some(&Watched { position: 0.0, fully_watched: false, ..Default::default() })), None);
        assert_eq!(progress_of(&i, Some(&Watched { position: 10.0, fully_watched: true, ..Default::default() })), None);
        assert_eq!(progress_of(&i, None), None);
        i.duration = 0.0;
        assert_eq!(progress_of(&i, Some(&Watched { position: 10.0, fully_watched: false, ..Default::default() })), None);
    }

    #[test]
    fn add_to_list_asks_dr_and_says_whether_it_was_new() {
        let (acc, http) = rig(true);
        let marks = format!("{API_LOGIN}/account/profile/bookmarks?");
        http.once(Method::Get, &marks, Ok(r#"{"55": {}}"#));
        http.on(Method::Put, API_LOGIN, Ok(""));
        // An episode goes on as its series
        let mut ep = item("4001", "episode", "Testprogram");
        ep.show_id = Some("77".into());
        assert!(acc.add_to_list(&ep).unwrap());
        assert_eq!(http.requests().iter().find(|r| r.method == Method::Put).unwrap().url, format!("{API_LOGIN}/account/profile/bookmarks/77?{SHORT_LOGIN}"));
        // Already there
        let (acc, http) = rig(true);
        http.on(Method::Get, &marks, Ok(r#"{"55": {"addedAt": "x"}}"#));
        assert!(!acc.add_to_list(&item("55", "show", "x")).unwrap());
        assert_eq!(http.count(Method::Put, API_LOGIN), 0);
    }

    #[test]
    fn list_key_flow_tells_the_views() {
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.once(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks?"), Ok("{}"));
        http.on(Method::Put, API_LOGIN, Ok(""));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks/list?page=1&page_size=24"), Ok(r#"{"items": [{"id": 1, "type": "show", "title": "Andet"}, {"id": 77, "type": "show", "title": "Testprogram (serie)"}]}"#));
        let mut ep = item("4001", "episode", "Testprogram");
        ep.show_id = Some("77".into());
        let r = acc.list_key(&ep, false);
        let ListKey::Added { found: Some((listed, index)), .. } = &r else { panic!("{r:?}") };
        assert_eq!((listed.id.as_str(), *index), ("77", 1));
        assert_eq!(r.toast().as_deref(), Some("\"Testprogram (serie)\" er tilføjet til Min liste"));
        let PersonalEvent::ListChanged(change) = events.try_recv().unwrap() else { panic!() };
        assert_eq!((change.list, change.index, change.item.title.as_str()), (UserList::Bookmarks, 1, "Testprogram (serie)"));

        // Not found on the first page: still added, the title is the item's, no event
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks?"), Ok("{}"));
        http.on(Method::Put, API_LOGIN, Ok(""));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks/list"), Err(err(504, "")));
        let r = acc.list_key(&item("5", "show", "Testserie"), false);
        assert_eq!(r.toast().as_deref(), Some("\"Testserie\" er tilføjet til Min liste"));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn list_key_edge_cases() {
        let (acc, http) = rig(true);
        assert_eq!(acc.list_key(&item("1", "link", "x"), false), ListKey::NotListable);
        assert_eq!(acc.list_key(&item("1", "show", "x"), true), ListKey::NotListable);
        assert_eq!(ListKey::NotListable.toast(), None);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"1": {}}"#));
        let r = acc.list_key(&item("1", "show", "x"), false);
        assert_eq!((r.clone(), r.toast().as_deref()), (ListKey::AlreadyThere, Some("Den er allerede på Min liste.")));
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Err(err(500, "")));
        let r = acc.list_key(&item("1", "show", "x"), false);
        assert_eq!((r.clone(), r.toast().as_deref()), (ListKey::Failed, Some("Kunne ikke tilføje den lige nu. Prøv igen.")));
        let (acc, _) = rig(false);
        let r = acc.list_key(&item("1", "show", "x"), false);
        assert_eq!((r.clone(), r.toast().as_deref()), (ListKey::NeedLogin, Some("Log ind for at bruge Min liste.")));
    }

    #[test]
    fn remove_from_a_list() {
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Delete, API_LOGIN, Ok(""));
        let it = item("4001", "episode", "Testprogram");
        assert_eq!(acc.remove_key(UserList::Continue, &it).unwrap(), "\"Testprogram\" er fjernet fra Se videre");
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}/account/profile/continue-watching/4001?{SHORT_LOGIN}"));
        let PersonalEvent::ListChanged(c) = events.try_recv().unwrap() else { panic!() };
        assert_eq!((c.list, c.index), (UserList::Continue, -1));
        let (acc, http) = rig(true);
        http.on(Method::Delete, API_LOGIN, Err(err(500, "")));
        assert_eq!(acc.remove_key(UserList::Bookmarks, &it).unwrap_err(), "Kunne ikke fjerne den lige nu. Prøv igen.");
    }

    #[test]
    fn two_presses_confirm_within_the_window() {
        let mut c = Confirm::default();
        assert!(!c.press("continue 1", 1000));
        assert!(c.press("continue 1", 4000));
        // Used up: asks again
        assert!(!c.press("continue 1", 4100));
        // Too late, or another tile
        assert!(!c.press("continue 1", 4100 + 4001));
        assert!(!c.press("bookmarks 2", 8200));
        assert_eq!(remove_question("Testprogram", UserList::Bookmarks), "Tryk 0 igen for at fjerne \"Testprogram\" fra Min liste");
    }

    #[test]
    fn recommendations_complete_titles() {
        assert_eq!(complete_title("Fordi du så:", "Fordi du så: Testprogram"), "Fordi du så: Testprogram");
        assert_eq!(complete_title("Fordi du så:", "Intern titel"), "Fordi du så:");
        assert_eq!(complete_title("Mere som dette", "Mere som dette: X"), "Mere som dette");
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"title": "Fordi du så: Testprogram", "items": [{"id": 3, "type": "show", "title": "Anden"}]}"#));
        let r = acc.recommendations("because-you-watched", "show 77", "Fordi du så:").unwrap();
        assert_eq!((r.title.as_str(), r.items.len()), ("Fordi du så: Testprogram", 1));
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}/recommendations/because-you-watched?item_limit=18&content_id=show%2077&{SHORT_LOGIN}"));
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"items": []}"#));
        acc.recommendations("x", "", "T").unwrap();
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}/recommendations/x?item_limit=18&{SHORT_LOGIN}"));
    }

    #[test]
    fn next_and_related() {
        let (acc, http) = rig(true);
        http.once(Method::Get, &format!("{API_LOGIN}/account/profile/items/4001/next"), Ok(r#"{"next": {"id": 4002, "type": "episode", "title": "Næste"}}"#));
        http.once(Method::Get, &format!("{API_LOGIN}/account/profile/items/4002/next"), Ok(""));
        assert_eq!(acc.next("4001").unwrap().unwrap().title, "Næste");
        assert!(acc.next("4002").unwrap().is_none());
        http.on(Method::Get, &format!("{API_LOGIN}/items/4001/related"), Ok(r#"{"items": [{"id": 1, "type": "show", "title": "A"}, {"id": 2, "type": "show", "title": "B"}]}"#));
        assert_eq!(acc.related("4001").unwrap().len(), 2);
        let (acc, http) = rig(true);
        http.on(Method::Get, &format!("{API_LOGIN}/items/4003/related"), Ok(r#"[{"id": 1, "type": "show", "title": "A"}]"#));
        assert_eq!(acc.related("4003").unwrap().len(), 1);
    }

    #[test]
    fn bookmarks_list_and_find() {
        let (acc, http) = rig(true);
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks/list?page=1&page_size=24"), Ok(LIST));
        assert_eq!(acc.find_in_list("4002").unwrap().unwrap().1, 1);
        assert!(acc.find_in_list("nope").unwrap().is_none());
    }

    #[test]
    fn on_list_asks_for_the_whole_map_not_the_first_page() {
        let (acc, http) = rig(true);
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks?"), Ok(r#"{"77": {"addedAt": "x"}, "5": null, "6": false}"#));
        let mut ep = item("4001", "episode", "Testprogram");
        ep.show_id = Some("77".into());
        // An episode is on the list as its series
        assert!(acc.on_list(&ep).unwrap());
        assert!(!acc.on_list(&item("4001", "episode", "Testprogram")).unwrap());
        assert!(!acc.on_list(&item("5", "show", "x")).unwrap(), "null: not there");
        assert!(!acc.on_list(&item("6", "show", "x")).unwrap(), "false: not there");
        assert_eq!(http.count(Method::Get, API_LOGIN), 1, "one cached answer");
        // Changing the list asks DR again
        acc.forget("bookmarks");
        acc.on_list(&ep).unwrap();
        assert_eq!(http.count(Method::Get, API_LOGIN), 2);
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Err(err(504, "")));
        assert!(acc.on_list(&ep).is_err());
    }

    #[test]
    fn remove_from_list_takes_the_series_off_and_tells_the_views() {
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Delete, API_LOGIN, Ok(""));
        let mut ep = item("4001", "episode", "Testprogram");
        ep.show_id = Some("77".into());
        assert_eq!(acc.remove_from_list(&ep).unwrap(), "\"Testprogram\" er fjernet fra Min liste");
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}/account/profile/bookmarks/77?{SHORT_LOGIN}"));
        let PersonalEvent::ListChanged(c) = events.try_recv().unwrap() else { panic!() };
        assert_eq!((c.list, c.index, c.item.id.as_str()), (UserList::Bookmarks, -1, "77"));
        let (acc, http) = rig(true);
        http.on(Method::Delete, API_LOGIN, Err(err(500, "")));
        assert_eq!(acc.remove_from_list(&ep).unwrap_err(), "Kunne ikke fjerne den lige nu. Prøv igen.");
    }

    /// Every write as DR's web app sends it to the new backend (paths and methods from its bundle, 2026-12-19):
    /// `PUT watched/{itemId}?position=`, `PUT`/`DELETE bookmarks/{itemId}`, `DELETE continue-watching/{itemId}`, by UUID
    /// on api.drtv-platform.dr.dk with the profile token
    #[test]
    fn writes_go_to_the_new_backend_by_uuid_with_the_profile_token() {
        const EP: &str = "a33b651b-f7c8-4082-9001-df9fde8bee44";
        const SHOW: &str = "00000000-0000-4000-8000-000000000077";
        let new = "https://api.drtv-platform.dr.dk/api/account/profile";
        let (acc, http) = rig(true);
        http.once(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks?"), Ok("{}"));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks/list"), Ok(r#"{"items": []}"#));
        http.on(Method::Put, API_LOGIN, Ok(""));
        http.on(Method::Delete, API_LOGIN, Ok(""));
        let mut ep = item(EP, "episode", "Testprogram");
        ep.show_id = Some(SHOW.into());
        acc.report_position(EP, 61.7).unwrap();
        assert!(acc.add_to_list(&ep).unwrap());
        acc.remove_from_list(&ep).unwrap();
        acc.remove_key(UserList::Continue, &ep).unwrap();
        let writes: Vec<(Method, String, String)> = http
            .requests()
            .into_iter()
            .filter(|r| r.method != Method::Get)
            .map(|r| (r.method, r.url, r.headers.iter().find(|(k, _)| k == "Authorization").map(|(_, v)| v.clone()).unwrap_or_default()))
            .collect();
        let prof = "Bearer prof".to_string();
        assert_eq!(
            writes,
            [
                (Method::Put, format!("{new}/watched/{EP}?position=61&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered&geoLocation=dk"), prof.clone()),
                (Method::Put, format!("{new}/bookmarks/{SHOW}?{SHORT_LOGIN}"), prof.clone()),
                (Method::Delete, format!("{new}/bookmarks/{SHOW}?{SHORT_LOGIN}"), prof.clone()),
                (Method::Delete, format!("{new}/continue-watching/{EP}?{SHORT_LOGIN}"), prof),
            ]
        );
    }

    #[test]
    fn marking_seen_reports_the_end_and_marking_unseen_zero_and_leaves_se_videre() {
        let watched_put = |id: &str, pos: u64| format!("{API_LOGIN}/account/profile/watched/{id}?position={pos}&segments=drtv%2Coptedin&lang=da&device=web_browser&sub=Registered&geoLocation=dk");
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Ok(""));
        // A title of unknown length is skipped (nothing to report as the end) and counts as not taken
        assert_eq!(acc.mark_watched(&[("4001".into(), 2750.5), ("9".into(), 0.0)], true), Err(vec!["9".to_string()]));
        let puts: Vec<String> = http.requests().into_iter().filter(|r| r.method == Method::Put).map(|r| r.url).collect();
        assert_eq!(puts, [watched_put("4001", 2750)]);
        assert_eq!(http.count(Method::Delete, API_LOGIN), 0);
        assert_eq!(events.try_recv().unwrap(), PersonalEvent::RefreshPersonal);
        // Not seen: position 0, then off Se videre (a refusal there, the title was not in it, changes nothing)
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Ok(""));
        http.on(Method::Delete, API_LOGIN, Err(err(404, "")));
        acc.mark_watched(&[("4001".into(), 2750.0)], false).unwrap();
        let sent: Vec<(Method, String)> = http.requests().into_iter().map(|r| (r.method, r.url)).collect();
        assert_eq!(sent, [(Method::Put, watched_put("4001", 0)), (Method::Delete, format!("{API_LOGIN}/account/profile/continue-watching/4001?{SHORT_LOGIN}"))]);
        assert_eq!(events.try_recv().unwrap(), PersonalEvent::RefreshPersonal);
        // DR refuses the report: an error, and nothing to refresh
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Err(err(500, "")));
        assert_eq!(acc.mark_watched(&[("4001".into(), 100.0)], true).unwrap_err(), ["4001"]);
        assert_eq!(http.count(Method::Delete, API_LOGIN), 0);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn forget_during_a_request_means_the_reply_is_not_kept() {
        let (acc, http) = rig(true);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"items": []}"#));
        acc.bookmark_items(1).unwrap();
        acc.bookmark_items(1).unwrap();
        assert_eq!(http.count(Method::Get, API_LOGIN), 1);
        acc.forget("bookmarks");
        acc.bookmark_items(1).unwrap();
        assert_eq!(http.count(Method::Get, API_LOGIN), 2);
        acc.clear_cache();
        acc.bookmark_items(1).unwrap();
        assert_eq!(http.count(Method::Get, API_LOGIN), 3);
    }

    #[test]
    fn refresh_personal_after_waits_for_dr_then_tells_the_views() {
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Ok(""));
        acc.refresh_personal_after(Some(acc.report_position_async("4001", 100.0)));
        assert_eq!(events.recv_timeout(Duration::from_secs(10)).unwrap(), PersonalEvent::RefreshPersonal);
        // Nothing reported: nothing to refresh; a failed report: nothing either
        acc.refresh_personal_after(None);
        let (acc, http) = rig(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Err(err(500, "")));
        acc.refresh_personal_after(Some(acc.report_position_async("4001", 100.0)));
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn login_changed_clears_and_broadcasts_and_dropped_receivers_are_forgotten() {
        let (acc, http) = rig(true);
        let (a, b) = (acc.subscribe(), acc.subscribe());
        drop(b);
        http.on(Method::Get, API_LOGIN, Ok(r#"{"items": []}"#));
        acc.bookmark_items(1).unwrap();
        acc.login_changed();
        assert_eq!(a.try_recv().unwrap(), PersonalEvent::LoginChanged);
        acc.bookmark_items(1).unwrap();
        assert_eq!(http.count(Method::Get, API_LOGIN), 2);
        assert_eq!(lock(&acc.inner.listeners).len(), 1);
    }

    #[test]
    fn the_new_backends_user_row_paths_are_read_as_the_web_app_reads_them() {
        assert_eq!(user_list_path("/account/profiles/watched/list?page=1&sub=Registered"), "/account/profile/continue-watching/list?page=1&sub=Registered");
        assert_eq!(user_list_path("/account/profiles/bookmarks/list?page=2&sub=Registered"), "/account/profile/bookmarks/list?page=2&sub=Registered");
        // The old backend's names, and anything else, as they are
        assert_eq!(user_list_path("/account/profile/continue-watching/list?page=1"), "/account/profile/continue-watching/list?page=1");
        assert_eq!(user_list_path("/lists/x?page=1"), "/lists/x?page=1");
    }

    #[test]
    fn user_list_ids() {
        assert_eq!(UserList::from_list_id("ContinueWatching"), Some(UserList::Continue));
        assert_eq!(UserList::from_list_id("Bookmarks"), Some(UserList::Bookmarks));
        assert_eq!(UserList::from_list_id("Rewatch"), None);
        assert_eq!((UserList::Continue.name(), UserList::Continue.api_name()), ("Se videre", "continue-watching"));
    }
}
