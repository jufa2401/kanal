//! "Markér som set" and "Markér som ikke set" in the held-OK / right-click panel of the programme page, for both
//! apps: which of the two a title or a season offers, the local mark (the resume store, which every check, "x set"
//! count, Fortsæt/Næste badge and Afspil label is worked out from) and what DR is told. No drawing, no keys.
//!
//! - A title that is not finished offers "Markér som set"; one that is finished offers "Markér som ikke set"; a part
//!   watched one offers both.
//! - Seen is stored as `Watched { position: the end, is_fully_watched }`, not seen as position 0 (what `series::seen`
//!   reads as new), so the page can show it at once. Logged in, DR is told as well (`Account::mark_watched`).
//! - The mark is held against DR's watched map (a sync already in flight, DR's older state) until DR agrees or
//!   `playstate::MARK_HOLD` has passed; a title DR can't be told (no length anywhere) is held for the run.
//! - A season's panel (held on its Afspil button) offers the same for every episode shown.

use crate::api::account::{Account, PersonalEvent};
use crate::api::catalog::{self, Item};
use crate::misc::toasts::{TOAST_MARK_NOT_SENT, toast_marked, toast_marks_failed, toast_season_marked};
use crate::net::Net;
use crate::playstate::ResumeStore;
use crate::series::{self, Count, Seen};
use crate::vod::Watched;

pub const LABEL_SEEN: &str = "Markér som set";
pub const LABEL_UNSEEN: &str = "Markér som ikke set";
pub const LABEL_SEASON_SEEN: &str = "Markér sæsonen som set";
pub const LABEL_SEASON_UNSEEN: &str = "Markér sæsonen som ikke set";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Seen,
    Unseen,
}

impl Mark {
    pub fn seen(self) -> bool {
        self == Mark::Seen
    }

    pub fn label(self) -> &'static str {
        if self.seen() { LABEL_SEEN } else { LABEL_UNSEEN }
    }

    pub fn season_label(self) -> &'static str {
        if self.seen() { LABEL_SEASON_SEEN } else { LABEL_SEASON_UNSEEN }
    }
}

/// True for what has a watched state of its own: a single title or an episode (not a season, a series, a link)
pub fn markable(item: &Item) -> bool {
    !item.id.is_empty() && matches!(item.kind.as_str(), "episode" | "program" | "movie")
}

/// What a title offers from its resume entry
pub fn offers(w: Option<&Watched>, duration_s: f64) -> Vec<Mark> {
    match series::seen(w, duration_s) {
        Seen::New => vec![Mark::Seen],
        Seen::Partly(_) => vec![Mark::Seen, Mark::Unseen],
        Seen::Done => vec![Mark::Unseen],
    }
}

/// What a season offers: seen when an episode is not finished, not seen when one is
pub fn season_offers(c: Count) -> Vec<Mark> {
    let mut out = Vec::new();
    if c.total == 0 {
        return out;
    }
    if c.seen < c.total {
        out.push(Mark::Seen);
    }
    if c.seen > 0 {
        out.push(Mark::Unseen);
    }
    out
}

/// What the resume store holds for a title marked as `mark`
pub fn watched_for(mark: Mark, duration_s: f64) -> Watched {
    match mark {
        Mark::Seen => Watched { position: duration_s.max(0.0), is_fully_watched: true },
        Mark::Unseen => Watched { position: 0.0, is_fully_watched: false },
    }
}

/// What the resume store held for each title before a mark (to put back what DR does not take)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Before(pub Vec<(String, Option<Watched>)>);

/// The local mark: `items` marked in the resume store, so the page works out its checks, count, badge and Afspil from
/// it. Held against DR's older map until DR agrees (`ResumeStore::mark`).
pub fn apply(store: &dyn ResumeStore, items: &[Item], mark: Mark) -> Before {
    let items: Vec<&Item> = items.iter().filter(|i| !i.id.is_empty()).collect();
    let before = Before(items.iter().map(|i| (i.id.clone(), store.get(&i.id))).collect());
    store.mark(items.iter().map(|i| (i.id.clone(), watched_for(mark, i.duration as f64))).collect());
    before
}

/// The toast for a mark: a title's ("X" er markeret som set) or a season's (`title`: None)
pub fn toast(title: Option<&str>, mark: Mark) -> String {
    match title {
        Some(t) => toast_marked(t, mark.seen()),
        None => toast_season_marked(mark.seen()),
    }
}

/// Tells DR (blocks: a worker). Logged out there is nobody to tell and it is Ok. Err: the toast saying DR could not be
/// told. A title without a length (`duration` 0) is reported with `duration_of`'s (its catalog page, `catalog_duration`;
/// 0: unknown); one still unknown can't be reported as seen, so its mark is kept here only, held for the run. A title
/// DR refused is put back as it was (`before`, what `apply` gave) and the toast counts them.
pub fn report(account: &Account, store: &dyn ResumeStore, before: &Before, items: &[Item], mark: Mark, duration_of: impl Fn(&Item) -> u32) -> Result<(), String> {
    if !account.auth().is_logged_in() {
        return Ok(());
    }
    let mut list: Vec<(String, f64)> = Vec::new();
    let mut local = 0;
    for i in items.iter().filter(|i| !i.id.is_empty()) {
        let duration = if i.duration > 0 || !mark.seen() { i.duration } else { duration_of(i) };
        if mark.seen() && duration == 0 {
            store.hold(&i.id);
            local += 1;
            continue;
        }
        list.push((i.id.clone(), duration as f64));
    }
    let refused = if list.is_empty() { Vec::new() } else { account.mark_watched(&list, mark.seen()).err().unwrap_or_default() };
    if !refused.is_empty() {
        for id in &refused {
            store.revert(id, before.0.iter().find(|(b, _)| b == id).and_then(|(_, w)| w.clone()));
        }
        if refused.len() == list.len() {
            // DR took none, so it sent no refresh: the screens show the marks put back
            account.notify(PersonalEvent::RefreshPersonal);
        }
        return Err(toast_marks_failed(refused.len(), list.len() + local));
    }
    if local > 0 { Err(TOAST_MARK_NOT_SENT.to_string()) } else { Ok(()) }
}

/// A title's length from its catalog page (0: unknown or not found)
pub fn catalog_duration(net: &Net, item: &Item) -> u32 {
    if item.path.is_empty() {
        return 0;
    }
    let Ok(page) = catalog::get_page(net, &item.path) else { return 0 };
    page.item.iter().chain(page.episodes.iter()).find(|i| i.id == item.id).map_or(0, |i| i.duration)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::account::API_LOGIN;
    use crate::api::auth::{Auth, Session, Token};
    use crate::api::http::Method;
    use crate::api::http::mock::MockHttp;
    use crate::api::store::{Store, keys};
    use crate::playstate::StoreResume;
    use std::sync::Arc;

    fn ep(id: &str, n: u32, duration: u32) -> Item {
        Item { id: id.into(), kind: "episode".into(), episode_number: n, duration, ..Default::default() }
    }

    fn w(position: f64, fully: bool) -> Option<Watched> {
        Some(Watched { position, is_fully_watched: fully })
    }

    #[test]
    fn a_title_offers_what_it_is_not() {
        // Not started, part watched, finished (by DR's flag and by standing in the last minute)
        assert_eq!(offers(None, 2700.0), [Mark::Seen]);
        assert_eq!(offers(w(0.0, false).as_ref(), 2700.0), [Mark::Seen]);
        assert_eq!(offers(w(600.0, false).as_ref(), 2700.0), [Mark::Seen, Mark::Unseen]);
        assert_eq!(offers(w(600.0, true).as_ref(), 2700.0), [Mark::Unseen]);
        assert_eq!(offers(w(2680.0, false).as_ref(), 2700.0), [Mark::Unseen]);
        assert_eq!((Mark::Seen.label(), Mark::Unseen.label()), ("Markér som set", "Markér som ikke set"));
        assert_eq!((Mark::Seen.season_label(), Mark::Unseen.season_label()), ("Markér sæsonen som set", "Markér sæsonen som ikke set"));
    }

    #[test]
    fn a_season_offers_by_how_many_are_finished() {
        assert_eq!(season_offers(Count { seen: 0, total: 8 }), [Mark::Seen]);
        assert_eq!(season_offers(Count { seen: 3, total: 8 }), [Mark::Seen, Mark::Unseen]);
        assert_eq!(season_offers(Count { seen: 8, total: 8 }), [Mark::Unseen]);
        assert!(season_offers(Count::default()).is_empty());
    }

    #[test]
    fn only_titles_that_play_are_markable() {
        for kind in ["episode", "program", "movie"] {
            assert!(markable(&Item { id: "1".into(), kind: kind.into(), ..Default::default() }), "{kind}");
        }
        for kind in ["season", "show", "link", "channel", "event", "more"] {
            assert!(!markable(&Item { id: "1".into(), kind: kind.into(), ..Default::default() }), "{kind}");
        }
        assert!(!markable(&Item { kind: "episode".into(), ..Default::default() }));
    }

    #[test]
    fn marking_changes_what_the_page_works_out() {
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        let eps = vec![ep("a", 1, 2700), ep("b", 2, 2700), ep("c", 3, 2700)];
        let lookup = |id: &str| store.get(id);
        assert_eq!(series::count(&eps, lookup), Count { seen: 0, total: 3 });
        assert_eq!(series::up_next(&eps, lookup, None), Some(series::UpNext::Start(0)));

        // Episode 1 seen: a check, "1 set", Afspil goes on to episode 2
        apply(&store, &eps[..1], Mark::Seen);
        assert_eq!(series::seen(store.get("a").as_ref(), 2700.0), Seen::Done);
        assert_eq!(series::count(&eps, lookup), Count { seen: 1, total: 3 });
        assert_eq!(series::up_next(&eps, lookup, None), Some(series::UpNext::Next(1)));
        assert_eq!(series::title_label(store.get("a").as_ref(), 2700), "Se igen");

        // Part watched episode 2 marked seen, then the whole season not seen
        store.put("b", Watched { position: 900.0, is_fully_watched: false });
        apply(&store, &eps[1..2], Mark::Seen);
        assert_eq!(series::count(&eps, lookup).seen, 2);
        apply(&store, &eps, Mark::Unseen);
        assert_eq!(series::count(&eps, lookup), Count { seen: 0, total: 3 });
        assert_eq!(series::up_next(&eps, lookup, None), Some(series::UpNext::Start(0)));
        assert_eq!(series::title_label(store.get("a").as_ref(), 2700), "Afspil");

        // The whole season seen: done
        apply(&store, &eps, Mark::Seen);
        assert_eq!(series::up_next(&eps, lookup, None), Some(series::UpNext::Done(0)));
        // A title of unknown length is still finished (DR's flag)
        let film = ep("f", 0, 0);
        apply(&store, std::slice::from_ref(&film), Mark::Seen);
        assert_eq!(series::seen(store.get("f").as_ref(), 0.0), Seen::Done);
    }

    #[test]
    fn the_toasts() {
        assert_eq!(toast(Some("Testserie"), Mark::Seen), "\"Testserie\" er markeret som set");
        assert_eq!(toast(Some("Testserie"), Mark::Unseen), "\"Testserie\" er markeret som ikke set");
        assert_eq!(toast(None, Mark::Seen), "Sæsonen er markeret som set");
    }

    fn account(logged_in: bool) -> (Account, Arc<MockHttp>) {
        let store = Arc::new(Store::in_memory());
        if logged_in {
            let now = crate::api::auth::now_ms();
            let t = |v: &str| Token { value: v.into(), issued: now, expires: now + 48 * 3_600_000, refreshable: true };
            store.save(keys::SESSION, &Session { refresh_token: "r".into(), account: Some(t("acc")), profile: Some(t("prof")), profile_id: "p".into(), name: "J".into(), api: crate::api::auth::API.into() });
        }
        let http = Arc::new(MockHttp::new());
        (Account::new(Auth::new(store, http.clone())), http)
    }

    #[test]
    fn dr_is_told_when_logged_in_and_not_when_logged_out() {
        let (acc, http) = account(false);
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        assert_eq!(report(&acc, &store, &Before::default(), &[ep("a", 1, 2700)], Mark::Seen, |_| 0), Ok(()));
        assert!(http.requests().is_empty());
        let (acc, http) = account(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Ok(""));
        assert_eq!(report(&acc, &store, &Before::default(), &[ep("a", 1, 2700), ep("b", 2, 1800)], Mark::Seen, |_| 0), Ok(()));
        let urls: Vec<String> = http.requests().into_iter().map(|r| r.url).collect();
        assert!(urls[0].contains("/watched/a?position=2700&") && urls[1].contains("/watched/b?position=1800&"), "{urls:?}");
        assert_eq!(events.try_recv().unwrap(), PersonalEvent::RefreshPersonal);
    }

    #[test]
    fn a_title_without_a_length_is_reported_with_the_catalogs_or_kept_here() {
        let film = Item { id: "f".into(), kind: "movie".into(), path: "/program/f".into(), ..Default::default() };
        // The catalog knows its length: DR is told the end
        let (acc, http) = account(true);
        http.on(Method::Put, API_LOGIN, Ok(""));
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        apply(&store, std::slice::from_ref(&film), Mark::Seen);
        assert_eq!(report(&acc, &store, &Before::default(), std::slice::from_ref(&film), Mark::Seen, |i| if i.path == "/program/f" { 5400 } else { 0 }), Ok(()));
        let urls: Vec<String> = http.requests().into_iter().map(|r| r.url).collect();
        assert!(urls.len() == 1 && urls[0].contains("/watched/f?position=5400&"), "{urls:?}");
        // Nobody knows it: nothing sent, the toast says it is kept here, and DR's older position can't undo it
        let (acc, http) = account(true);
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        store.put("f", Watched { position: 600.0, is_fully_watched: false });
        apply(&store, std::slice::from_ref(&film), Mark::Seen);
        assert_eq!(report(&acc, &store, &Before::default(), std::slice::from_ref(&film), Mark::Seen, |_| 0), Err(crate::misc::toasts::TOAST_MARK_NOT_SENT.to_string()));
        assert!(http.requests().is_empty());
        store.merge_at(vec![("f".into(), Watched { position: 600.0, is_fully_watched: false })], std::time::Instant::now() + crate::playstate::MARK_HOLD * 2);
        assert_eq!(series::seen(store.get("f").as_ref(), 0.0), Seen::Done);
    }

    #[test]
    fn what_dr_refused_of_a_season_is_put_back_and_counted() {
        let (acc, http) = account(true);
        let events = acc.subscribe();
        http.on(Method::Put, &format!("{API_LOGIN}/account/profile/watched/b?"), Err(crate::api::http::mock::err(500, "")));
        http.on(Method::Put, API_LOGIN, Ok(""));
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        store.put("b", Watched { position: 900.0, is_fully_watched: false });
        let eps = vec![ep("a", 1, 2700), ep("b", 2, 2700), ep("c", 3, 2700)];
        let before = apply(&store, &eps, Mark::Seen);
        assert_eq!(series::count(&eps, |id: &str| store.get(id)).seen, 3);
        let r = report(&acc, &store, &before, &eps, Mark::Seen, |_| 0);
        assert_eq!(r, Err(crate::misc::toasts::toast_marks_failed(1, 3)));
        assert_eq!(r.unwrap_err(), "DR fik ikke besked om 1 af 3 afsnit, så det er ikke markeret. Prøv igen.");
        // a and c are marked (DR took them), b is back where it stood
        assert_eq!(series::seen(store.get("a").as_ref(), 2700.0), Seen::Done);
        assert_eq!(series::seen(store.get("c").as_ref(), 2700.0), Seen::Done);
        assert_eq!(store.get("b"), Some(Watched { position: 900.0, is_fully_watched: false }));
        assert_eq!(events.try_recv().unwrap(), PersonalEvent::RefreshPersonal);

        // One title, DR refuses: no mark left, the screens are told, the toast says to try again
        let (acc, http) = account(true);
        let events = acc.subscribe();
        http.on(Method::Put, API_LOGIN, Err(crate::api::http::mock::err(500, "")));
        let store = StoreResume::new(Arc::new(Store::in_memory()));
        let before = apply(&store, &eps[..1], Mark::Seen);
        assert_eq!(report(&acc, &store, &before, &eps[..1], Mark::Seen, |_| 0), Err(crate::misc::toasts::toast_marks_failed(1, 1)));
        assert_eq!(store.get("a"), None);
        assert_eq!(events.try_recv().unwrap(), PersonalEvent::RefreshPersonal);
    }
}
