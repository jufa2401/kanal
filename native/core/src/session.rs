//! The app's login, account and settings, set up once at start (`init`) and reached from everywhere: the catalogue
//! (the login's pages and rows), the players (position reports, stream lookups with the account token), the
//! Konto and Indstillinger screens. Before `init` (host tests) there is no login and the settings live in memory
//! only, so nothing here touches the user's real store by accident.
//!
//! Also the glue between `api::account`'s own `Item` and the catalogue's (`from_account`/`to_account`, same
//! fields) and `ListChange`, the change of Min liste / Se videre that the shell hands to every screen.

use crate::api::account::{self, Account};
use crate::api::auth::Auth;
use crate::api::catalog::{self, Images, LiveEvent};
use crate::api::http::{Http, UreqHttp};
use crate::api::playback;
#[cfg(feature = "safe-storage")]
use crate::api::store::SecretStore;
use crate::api::store::{self, Store};
use crate::settings::Settings;
use std::sync::{Arc, OnceLock};

pub struct Services {
    pub store: Arc<Store>,
    pub auth: Auth,
    pub account: Account,
    pub settings: Settings,
}

static SERVICES: OnceLock<Services> = OnceLock::new();

fn build(store: Arc<Store>, http: Arc<dyn Http>) -> Services {
    let auth = Auth::new(store.clone(), http);
    let account = Account::new(auth.clone());
    let settings = Settings::new(store.clone());
    Services { store, auth, account, settings }
}

/// Opens the store in `data_dir` (`<data_dir>/store.json`) and loads the saved login. Call once at app start (later
/// calls give the same, whatever directory they pass)
pub fn init(data_dir: &std::path::Path) -> &'static Services {
    init_with(data_dir, |_| {})
}

/// `init`, with the login sealed in the file (AES-256-GCM, `api::safe_storage`) under a key kept in `keychain` (the
/// desktop app's OS keychain). Without one, or when the key cannot be had, the login stays in the file in
/// plaintext (0600, logged).
#[cfg(feature = "safe-storage")]
pub fn init_with_keychain(data_dir: &std::path::Path, keychain: Option<Arc<dyn SecretStore>>) -> &'static Services {
    init_with(data_dir, |store| {
        let Some(keychain) = keychain else { return };
        let name = keychain.name();
        match crate::api::safe_storage::use_in(store, keychain) {
            Ok(()) => crate::log(&format!("store: the login is sealed in the file ({})", store.sealer_name().unwrap_or_default())),
            Err(e) => crate::log(&format!("store: no Safe Storage key in {name} ({e}), the login stays in the file in plaintext")),
        }
    })
}

fn init_with(data_dir: &std::path::Path, setup: impl FnOnce(&Store)) -> &'static Services {
    SERVICES.get_or_init(|| {
        let store = store::init_global(data_dir);
        crate::log(&format!("store: {}", store.path().map(|p| p.display().to_string()).unwrap_or_else(|| "memory".into())));
        setup(&store);
        build(store, Arc::new(UreqHttp::new()))
    })
}

/// The services once `init` has run (None in host tests: logged out, settings in memory)
pub fn get() -> Option<&'static Services> {
    SERVICES.get()
}

pub fn logged_in() -> bool {
    get().is_some_and(|s| s.auth.is_logged_in())
}

fn fallback_store() -> &'static Arc<Store> {
    static STORE: OnceLock<Arc<Store>> = OnceLock::new();
    STORE.get_or_init(|| Arc::new(Store::in_memory()))
}

/// The app's store (an in-memory one before `init`)
pub fn store() -> Arc<Store> {
    get().map(|s| s.store.clone()).unwrap_or_else(|| fallback_store().clone())
}

pub fn settings() -> Settings {
    get().map(|s| s.settings.clone()).unwrap_or_else(|| Settings::new(fallback_store().clone()))
}

/// The login as the stream lookups want it: the tokens come from the saved session, a 401 renews it
pub struct LoginSession;

impl playback::Session for LoginSession {
    fn account_token(&self) -> Option<String> {
        get()?.auth.account_token()
    }

    fn profile_token(&self) -> Option<String> {
        get()?.auth.profile_token()
    }

    fn renew(&self) -> bool {
        let Some(s) = get() else { return false };
        s.auth.renew();
        s.auth.is_logged_in()
    }
}

// ---- items and list changes

/// One of the user's lists changed (the web app's ListChange): `index` is its place in DR's list, -1: removed
#[derive(Debug, Clone, PartialEq)]
pub struct ListChange {
    pub list: catalog::UserList,
    pub item: catalog::Item,
    pub index: i64,
}

pub fn from_account_list(list: account::UserList) -> catalog::UserList {
    match list {
        account::UserList::Continue => catalog::UserList::Continue,
        account::UserList::Bookmarks => catalog::UserList::Bookmarks,
    }
}

pub fn to_account_list(list: catalog::UserList) -> account::UserList {
    match list {
        catalog::UserList::Continue => account::UserList::Continue,
        catalog::UserList::Bookmarks => account::UserList::Bookmarks,
    }
}

pub fn from_account(i: &account::Item) -> catalog::Item {
    catalog::Item {
        id: i.id.clone(),
        kind: i.kind.clone(),
        title: i.title.clone(),
        subtitle: i.subtitle.clone(),
        description: i.description.clone(),
        path: i.path.clone(),
        watch_path: i.watch_path.clone(),
        duration: i.duration.max(0.0).round() as u32,
        episode_number: i.episode_number,
        season_number: i.season_number,
        year: i.year,
        images: Images { tile: i.images.tile.clone(), poster: i.images.poster.clone(), wallpaper: i.images.wallpaper.clone() },
        list: None,
        progress: i.progress.unwrap_or(0.0) as f32,
        seen: false,
        badge: String::new(),
        show_id: i.show_id.clone().unwrap_or_default(),
        event: i.event.as_ref().map(|e| LiveEvent { start: e.start, end: e.end, channel_id: e.channel_id.clone(), vod_id: e.vod_id.clone() }),
        preview: i.preview.clone(),
        trailers: i.trailers.clone(),
    }
}

pub fn to_account(i: &catalog::Item) -> account::Item {
    account::Item {
        id: i.id.clone(),
        kind: i.kind.clone(),
        title: i.title.clone(),
        subtitle: i.subtitle.clone(),
        description: i.description.clone(),
        path: i.path.clone(),
        watch_path: i.watch_path.clone(),
        duration: i.duration as f64,
        episode_number: i.episode_number,
        season_number: i.season_number,
        year: i.year,
        images: account::Images { tile: i.images.tile.clone(), poster: i.images.poster.clone(), wallpaper: i.images.wallpaper.clone() },
        progress: (i.progress > 0.0).then_some(i.progress as f64),
        show_id: (!i.show_id.is_empty()).then(|| i.show_id.clone()),
        event: i.event.as_ref().map(|e| account::LiveEvent { start: e.start, end: e.end, channel_id: e.channel_id.clone(), vod_id: e.vod_id.clone() }),
        preview: i.preview.clone(),
        trailers: i.trailers.clone(),
    }
}

pub fn list_change(c: &account::ListChange) -> ListChange {
    ListChange { list: from_account_list(c.list), item: from_account(&c.item), index: c.index }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn before_init_there_is_no_login_and_settings_are_in_memory() {
        assert!(!logged_in());
        let s = settings();
        s.set(crate::settings::SettingId::LivePage, "guide");
        // Another handle to the same in-memory store
        assert_eq!(settings().live_page(), crate::settings::LivePage::Guide);
        s.set(crate::settings::SettingId::LivePage, "list");
        assert_eq!(playback::Session::account_token(&LoginSession), None);
        assert!(!playback::Session::renew(&LoginSession));
    }

    #[test]
    fn items_survive_the_round_trip_between_the_two_item_types() {
        let raw = json!({"id": 4001, "type": "episode", "title": "Testprogram", "contextualTitle": "Sæson 2, afsnit 4", "duration": 1000, "path": "/episode/testprogram-4001",
            "showId": 77, "episodeNumber": 4, "seasonNumber": 2, "releaseYear": 2024, "images": {"tile": "t", "poster": "p", "wallpaper": "w"}, "description": "Nyheder"});
        let mut a = account::to_item(&raw);
        a.progress = Some(0.5);
        let c = from_account(&a);
        assert_eq!((c.id.as_str(), c.kind.as_str(), c.title.as_str(), c.duration, c.show_id.as_str()), ("4001", "episode", "Testprogram", 1000, "77"));
        assert_eq!((c.progress, c.episode_number, c.season_number, c.year), (0.5, 4, 2, 2024));
        assert_eq!((c.images.tile.as_str(), c.images.poster.as_str(), c.images.wallpaper.as_str()), ("t", "p", "w"));
        assert_eq!(to_account(&c), a);
        // No series, no progress: None both ways
        let plain = from_account(&account::to_item(&json!({"id": "9", "type": "movie", "title": "Film"})));
        assert_eq!((plain.show_id.as_str(), plain.progress), ("", 0.0));
        let back = to_account(&plain);
        assert_eq!((back.show_id, back.progress), (None, None));
    }

    #[test]
    fn events_and_lists_convert() {
        let ev = account::to_item(&json!({"id": 9, "type": "event", "eventStartDate": "2027-01-15T10:00:00Z", "eventEndDate": "2027-01-15T12:00:00Z",
            "vodItemWatchPath": "/se/x_1234", "vodItemId": "u-1234", "customFields": {"ChannelId": "192100"}}));
        let c = from_account(&ev);
        let e = c.event.clone().unwrap();
        assert_eq!((e.channel_id.as_str(), e.vod_id.as_str(), e.end - e.start), ("192100", "/se/x_1234", 2 * 3_600_000));
        assert_eq!(to_account(&c).event, ev.event);
        for l in [catalog::UserList::Continue, catalog::UserList::Bookmarks] {
            assert_eq!(from_account_list(to_account_list(l)), l);
        }
        let change = list_change(&account::ListChange { list: account::UserList::Bookmarks, item: ev, index: 3 });
        assert_eq!((change.list, change.index, change.item.id.as_str()), (catalog::UserList::Bookmarks, 3, "9"));
    }
}
