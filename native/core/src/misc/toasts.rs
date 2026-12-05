//! Toasts and load status: `src/ui/toast.ts`, `src/ui/status.ts`, and the confirm-by-pressing-twice of
//! `src/dr/ui/actions.ts`, as pure state with the clock passed in.
//!
//! - `Toast`: one short message at the bottom of the screen (over the player too). A new one replaces the old and
//!   restarts the 3.5 s timer; there is no queue (the web app has none).
//! - `StatusBoard`: the line a screen shows while its content loads ("Henter …") and when that failed (what failed and
//!   "Tryk OK for at prøve igen"). OK on the screen, or the internet coming back, tries again.
//! - `RemoveConfirm`: 0 on a "Se videre"/"Min liste" tile asks first, a second press within 4 s removes it.

use std::collections::HashMap;

pub const TOAST_MS: u64 = 3500;

#[derive(Debug, Default)]
pub struct Toast {
    text: Option<String>,
    until: u64,
}

impl Toast {
    pub fn new() -> Toast {
        Toast::default()
    }

    /// Shows text for `TOAST_MS`, replacing any toast showing
    pub fn show(&mut self, text: &str, now_ms: u64) {
        self.text = Some(text.to_string());
        self.until = now_ms + TOAST_MS;
    }

    /// The text to draw now, if any
    pub fn text(&self, now_ms: u64) -> Option<&str> {
        match &self.text {
            Some(t) if now_ms < self.until => Some(t),
            _ => None,
        }
    }

    /// When it goes away, for a loop that sleeps
    pub fn hides_at(&self) -> Option<u64> {
        self.text.as_ref().map(|_| self.until)
    }

    /// Drops an expired toast (optional: `text` already hides it)
    pub fn tick(&mut self, now_ms: u64) {
        if self.text.is_some() && now_ms >= self.until {
            self.text = None;
        }
    }
}

// ---- Danish texts of the list actions (`actions.ts`)

pub const NO_TEXT: &str = "DR har ingen beskrivelse af programmet.";
pub const TOAST_LOGIN_FOR_LIST: &str = "Log ind for at bruge Min liste.";
pub const TOAST_ALREADY_ON_LIST: &str = "Den er allerede på Min liste.";
pub const TOAST_ADD_FAILED: &str = "Kunne ikke tilføje den lige nu. Prøv igen.";
pub const TOAST_REMOVE_FAILED: &str = "Kunne ikke fjerne den lige nu. Prøv igen.";
pub const TOAST_LOGIN_ENDED: &str = "DR har afsluttet dit login. Log ind igen fra logoet øverst til venstre.";

pub fn toast_added(title: &str) -> String {
    format!("\"{title}\" er tilføjet til Min liste")
}

pub fn toast_removed(title: &str, list: &str) -> String {
    format!("\"{title}\" er fjernet fra {list}")
}

/// The held-OK panel's "Markér som set" / "Markér som ikke set" (`seen`: which)
pub fn toast_marked(title: &str, seen: bool) -> String {
    format!("\"{title}\" er markeret som {}", if seen { "set" } else { "ikke set" })
}

/// "Markér sæsonen som set" / "... ikke set"
pub fn toast_season_marked(seen: bool) -> String {
    format!("Sæsonen er markeret som {}", if seen { "set" } else { "ikke set" })
}

/// The mark is kept here, but DR could not be told (it comes back as the local state at the next sync)
pub const TOAST_MARK_NOT_SENT: &str = "Kunne ikke give DR besked lige nu. Det er kun markeret her.";

/// DR refused `failed` of `total` marks; those are put back as they were (not marked here either)
pub fn toast_marks_failed(failed: usize, total: usize) -> String {
    if total <= 1 {
        "Kunne ikke give DR besked lige nu, så det er ikke markeret. Prøv igen.".to_string()
    } else {
        format!("DR fik ikke besked om {failed} af {total} afsnit, så det er ikke markeret. Prøv igen.")
    }
}

/// `NAMES`: "continue" → "Se videre", "bookmarks" → "Min liste"
pub fn list_name(list: &str) -> &str {
    match list {
        "continue" => "Se videre",
        "bookmarks" => "Min liste",
        other => other,
    }
}

pub const CONFIRM_MS: u64 = 4000;

/// 0 on a tile of a user list: the first press asks, a second press on the same tile within `CONFIRM_MS` removes it
#[derive(Debug, Default)]
pub struct RemoveConfirm {
    asked_for: String,
    asked_until: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoveStep {
    /// Show this toast ("Tryk 0 igen for at fjerne "<title>" fra <list>")
    Ask(String),
    /// Remove it now
    Remove,
}

impl RemoveConfirm {
    pub fn new() -> Self {
        Self::default()
    }

    /// `list`: "continue" or "bookmarks"
    pub fn press(&mut self, list: &str, item_id: &str, title: &str, now_ms: u64) -> RemoveStep {
        let key = format!("{list} {item_id}");
        if self.asked_for != key || now_ms > self.asked_until {
            self.asked_for = key;
            self.asked_until = now_ms + CONFIRM_MS;
            return RemoveStep::Ask(format!("Tryk 0 igen for at fjerne \"{title}\" fra {}", list_name(list)));
        }
        self.asked_for.clear();
        RemoveStep::Remove
    }
}

// ---- load status

pub const LOADING: &str = "Henter …";
pub const RETRY_HINT: &str = "Tryk OK for at prøve igen";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatusId(pub u64);

/// What a screen's status line shows
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadStatus {
    pub text: String,
    /// "Tryk OK for at prøve igen" shows
    pub hint: bool,
    /// A failure with something to try again (`again`)
    pub retryable: bool,
}

/// All the screens' statuses; the ones that failed are tried again when the internet is back. The screens keep their
/// own `again` closures, keyed by `StatusId`: whenever this says a status retries, call that screen's loader.
#[derive(Debug, Default)]
pub struct StatusBoard {
    next: u64,
    items: HashMap<StatusId, LoadStatus>,
    /// The statuses that failed, in order
    failed: Vec<StatusId>,
}

impl StatusBoard {
    pub fn new() -> Self {
        Self::default()
    }

    /// A new status, saying "Henter …"
    pub fn create(&mut self) -> StatusId {
        let id = StatusId(self.next);
        self.next += 1;
        self.items.insert(id, LoadStatus { text: LOADING.to_string(), hint: false, retryable: false });
        id
    }

    pub fn get(&self, id: StatusId) -> Option<&LoadStatus> {
        self.items.get(&id)
    }

    /// Loaded: the line goes, or says text ("Listen er tom.")
    pub fn done(&mut self, id: StatusId, text: Option<&str>) {
        self.stop(id);
        if let Some(s) = self.items.get_mut(&id) {
            s.text = text.unwrap_or("").to_string();
        }
    }

    /// Failed: says so; the screen's `again` is tried on OK (`retry`) or when the internet is back (`on_network`)
    pub fn fail(&mut self, id: StatusId, text: &str) {
        self.stop(id);
        if let Some(s) = self.items.get_mut(&id) {
            s.text = text.to_string();
            s.hint = true;
            s.retryable = true;
            self.failed.push(id);
        }
    }

    /// After a failure: shows "Henter …"; true means call the screen's `again` (false: nothing to retry)
    pub fn retry(&mut self, id: StatusId) -> bool {
        if !self.items.get(&id).is_some_and(|s| s.retryable) {
            return false;
        }
        self.stop(id);
        if let Some(s) = self.items.get_mut(&id) {
            s.text = LOADING.to_string();
        }
        true
    }

    /// Stops retrying (also when the screen is gone)
    pub fn stop(&mut self, id: StatusId) {
        if let Some(s) = self.items.get_mut(&id) {
            s.retryable = false;
            s.hint = false;
        }
        self.failed.retain(|f| *f != id);
    }

    /// The screen is gone
    pub fn remove(&mut self, id: StatusId) {
        self.stop(id);
        self.items.remove(&id);
    }

    /// The internet changed: when it is back, every failed status retries (each now says "Henter …"); the returned
    /// ids are those whose screens must call their `again`
    pub fn on_network(&mut self, online: bool) -> Vec<StatusId> {
        if !online {
            return vec![];
        }
        let list = self.failed.clone();
        list.into_iter().filter(|id| self.retry(*id)).collect()
    }

    pub fn failed(&self) -> &[StatusId] {
        &self.failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_shows_for_three_and_a_half_seconds() {
        let mut t = Toast::new();
        assert_eq!(t.text(0), None);
        assert_eq!(t.hides_at(), None);
        t.show("Hej", 1000);
        assert_eq!(t.text(1000), Some("Hej"));
        assert_eq!(t.text(4499), Some("Hej"));
        assert_eq!(t.text(4500), None);
        assert_eq!(t.hides_at(), Some(4500));
        t.tick(4500);
        assert_eq!(t.hides_at(), None);
    }

    #[test]
    fn a_new_toast_replaces_and_restarts_the_timer() {
        let mut t = Toast::new();
        t.show("Første", 0);
        t.show("Anden", 3000);
        assert_eq!(t.text(3500), Some("Anden"), "the first one's timer is gone");
        assert_eq!(t.text(6499), Some("Anden"));
        assert_eq!(t.text(6500), None);
        t.tick(3500);
        assert_eq!(t.text(3500), Some("Anden"), "tick keeps a live toast");
    }

    #[test]
    fn danish_texts() {
        assert_eq!(toast_added("Testserie"), "\"Testserie\" er tilføjet til Min liste");
        assert_eq!(toast_removed("Testserie", list_name("continue")), "\"Testserie\" er fjernet fra Se videre");
        assert_eq!(list_name("bookmarks"), "Min liste");
        assert_eq!(toast_removed("Testserie", list_name("bookmarks")), "\"Testserie\" er fjernet fra Min liste");
        assert_eq!(toast_marked("Testserie", true), "\"Testserie\" er markeret som set");
        assert_eq!(toast_marked("Testserie", false), "\"Testserie\" er markeret som ikke set");
        assert_eq!(toast_season_marked(true), "Sæsonen er markeret som set");
        assert_eq!(toast_season_marked(false), "Sæsonen er markeret som ikke set");
    }

    #[test]
    fn remove_asks_then_removes_within_four_seconds() {
        let mut c = RemoveConfirm::new();
        assert_eq!(
            c.press("continue", "42", "Testserie", 1000),
            RemoveStep::Ask("Tryk 0 igen for at fjerne \"Testserie\" fra Se videre".to_string())
        );
        assert_eq!(c.press("continue", "42", "Testserie", 4000), RemoveStep::Remove);
        // Asked again from scratch after a removal
        assert!(matches!(c.press("continue", "42", "Testserie", 4100), RemoveStep::Ask(_)));
    }

    #[test]
    fn remove_confirm_expires_and_is_per_tile() {
        let mut c = RemoveConfirm::new();
        c.press("bookmarks", "1", "A", 0);
        assert!(matches!(c.press("bookmarks", "1", "A", 4001), RemoveStep::Ask(_)), "too late");
        assert!(matches!(c.press("bookmarks", "2", "B", 4002), RemoveStep::Ask(_)), "another tile");
        assert!(matches!(c.press("continue", "2", "B", 4003), RemoveStep::Ask(_)), "another list");
        assert_eq!(c.press("continue", "2", "B", 4004), RemoveStep::Remove);
        assert_eq!(
            RemoveConfirm::new().press("bookmarks", "9", "X", 0),
            RemoveStep::Ask("Tryk 0 igen for at fjerne \"X\" fra Min liste".to_string())
        );
    }

    #[test]
    fn status_lifecycle() {
        let mut b = StatusBoard::new();
        let s = b.create();
        assert_eq!(b.get(s).unwrap().text, "Henter …");
        assert!(!b.get(s).unwrap().hint);
        b.done(s, None);
        assert_eq!(b.get(s).unwrap().text, "");
        b.done(s, Some("Listen er tom."));
        assert_eq!(b.get(s).unwrap().text, "Listen er tom.");
        assert!(!b.retry(s), "nothing to retry");
    }

    #[test]
    fn failed_status_retries_on_ok() {
        let mut b = StatusBoard::new();
        let s = b.create();
        b.fail(s, "Kunne ikke hente siden.");
        let st = b.get(s).unwrap();
        assert_eq!(st.text, "Kunne ikke hente siden.");
        assert!(st.hint && st.retryable);
        assert_eq!(b.failed(), [s]);
        assert!(b.retry(s));
        let st = b.get(s).unwrap();
        assert_eq!(st.text, "Henter …");
        assert!(!st.hint);
        assert!(b.failed().is_empty());
        assert!(!b.retry(s), "once");
    }

    #[test]
    fn network_back_retries_every_failed_status() {
        let mut b = StatusBoard::new();
        let (a, c, d) = (b.create(), b.create(), b.create());
        b.fail(a, "x");
        b.fail(c, "y");
        b.done(d, None);
        assert!(b.on_network(false).is_empty());
        assert_eq!(b.get(a).unwrap().text, "x", "going offline does nothing");
        assert_eq!(b.on_network(true), vec![a, c]);
        assert_eq!(b.get(a).unwrap().text, "Henter …");
        assert_eq!(b.get(c).unwrap().text, "Henter …");
        assert!(b.on_network(true).is_empty(), "retried already");
        // A retry that fails again goes back on the list
        b.fail(a, "x igen");
        assert_eq!(b.failed(), [a]);
        assert_eq!(b.on_network(true), vec![a]);
    }

    #[test]
    fn done_and_remove_stop_retrying() {
        let mut b = StatusBoard::new();
        let (a, c) = (b.create(), b.create());
        b.fail(a, "x");
        b.fail(c, "y");
        b.done(a, None);
        b.remove(c);
        assert!(b.failed().is_empty());
        assert!(b.on_network(true).is_empty());
        assert!(b.get(c).is_none());
        // Failing the same status twice lists it once
        b.fail(a, "x");
        b.fail(a, "x2");
        assert_eq!(b.failed(), [a]);
    }
}
