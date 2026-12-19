//! The programme page's Min liste button, for both apps: whether the page's title is on Min liste decides its icon and
//! label (a plus and "Min liste", or a check and "På Min liste"), and pressing it adds or removes. Pure state plus
//! the three blocking calls the apps run on a worker; no drawing.
//!
//! - The state starts as "not on it" and is asked of DR when the page is up (`check_job`, a worker; DR's whole list,
//!   cached a minute, so it is cheap to ask again when the page is shown again or the account says the lists changed).
//!   The caller says `checking()` when it starts one; an answer to a check started before the last press (or the last
//!   change heard) is older than what the button shows and is dropped.
//! - A press switches at once (`ListButton::press`) and DR is asked in the background; its answer (`Toggled`) is what
//!   the button ends up as, so a failure turns it back with the failure as a toast.
//! - `ListButton::heard` follows the account's `ListChanged` (added or removed on another screen) while the page is open.
//! - Logged out the button stays a plus and a press says to log in.

use crate::api::account::{Account, ListKey};
use crate::api::catalog::{Item, UserList};
use crate::misc::toasts::{list_name, toast_removed};
use crate::session::to_account;

/// What the button says when the title is not on Min liste, and when it is
pub const LABEL_OFF: &str = "Min liste";
pub const LABEL_ON: &str = "På Min liste";

/// The widest label, so the button keeps its width when it changes (and the focus does not jump)
pub fn widest_label() -> &'static str {
    if LABEL_ON.chars().count() >= LABEL_OFF.chars().count() { LABEL_ON } else { LABEL_OFF }
}

/// The button's icon, which both apps draw as a shape
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Plus,
    Check,
}

/// What a press comes to
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// Logged out: say so (the button does not change)
    Login,
    /// Put it on Min liste (the button is a check already)
    Add,
    /// Take it off (the button is a plus already)
    Remove,
    /// DR has not answered the last press yet
    Wait,
}

/// What DR says the list is after an add or a remove, and the toast for it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toggled {
    pub on: bool,
    pub toast: String,
}

/// What Min liste keeps for a title: the series of an episode or a season (as `Account::add_to_list` does)
pub fn list_key_of(item: &Item) -> String {
    crate::api::account::list_id(&to_account(item)).to_string()
}

/// The button's state for the page's title
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListButton {
    /// `list_key_of` the page's title
    id: String,
    on: bool,
    busy: bool,
    /// Counts the presses and the changes heard
    generation: u64,
    /// `generation` when the check on its way started
    checked_at: u64,
}

impl ListButton {
    pub fn new(item: &Item) -> ListButton {
        ListButton { id: list_key_of(item), on: false, busy: false, generation: 0, checked_at: 0 }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn icon(&self) -> Icon {
        if self.on { Icon::Check } else { Icon::Plus }
    }

    pub fn label(&self) -> &'static str {
        if self.on { LABEL_ON } else { LABEL_OFF }
    }

    /// A check (`check_job`) starts now: its answer counts unless the user presses (or a change is heard) first
    pub fn checking(&mut self) {
        self.checked_at = self.generation;
    }

    /// DR's answer to "is it on Min liste" (not while a press is waiting for its own answer, and not when the check
    /// started before the last press or change heard); true when it changed
    pub fn known(&mut self, on: bool) -> bool {
        if self.busy || self.checked_at != self.generation || self.on == on {
            return false;
        }
        self.on = on;
        true
    }

    /// OK on the button: switches at once; the caller runs `add_job` / `remove_job` (Add / Remove) or toasts the login hint
    pub fn press(&mut self, logged_in: bool) -> Press {
        if self.busy {
            return Press::Wait;
        }
        if !logged_in {
            return Press::Login;
        }
        self.busy = true;
        self.generation += 1;
        self.on = !self.on;
        if self.on { Press::Add } else { Press::Remove }
    }

    /// The answer of the add or remove that a press started
    pub fn done(&mut self, answer: &Toggled) {
        self.busy = false;
        self.on = answer.on;
    }

    /// The account says one of the lists changed (`index` -1: removed): follow it when it is this title on Min liste;
    /// true when the button changed
    pub fn heard(&mut self, list: UserList, item_id: &str, index: i64) -> bool {
        if list != UserList::Bookmarks || item_id != self.id || self.on == (index >= 0) {
            return false;
        }
        self.on = index >= 0;
        self.generation += 1;
        true
    }

    /// Logged out (or a login that ended): nothing is on the list as far as this user knows
    pub fn logged_out(&mut self) {
        self.on = false;
        self.busy = false;
    }
}

/// "Is it on Min liste?" (blocks: a worker); None when DR could not be asked
pub fn check_job(account: &Account, item: &Item) -> Option<bool> {
    account.on_list(&to_account(item)).ok()
}

/// Puts the title on Min liste (blocks: a worker). It is on the list also when it was there already.
pub fn add_job(account: &Account, item: &Item) -> Toggled {
    let key = account.list_key(&to_account(item), false);
    let on = matches!(key, ListKey::Added { .. } | ListKey::AlreadyThere);
    Toggled { on, toast: key.toast().unwrap_or_default() }
}

/// Takes the title off Min liste (blocks: a worker); `title`: what the page calls it, for the toast. A failed removal
/// leaves it on the list.
pub fn remove_job(account: &Account, item: &Item, title: &str) -> Toggled {
    match account.remove_from_list(&to_account(item)) {
        Ok(_) => Toggled { on: false, toast: toast_removed(title, list_name("bookmarks")) },
        Err(toast) => Toggled { on: true, toast },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::account::{API_LOGIN, SHORT_LOGIN};
    use crate::api::auth::{Auth, Session, Token};
    use crate::api::http::mock::{MockHttp, err};
    use crate::api::http::Method;
    use crate::api::store::{Store, keys};
    use std::sync::Arc;

    fn episode() -> Item {
        Item { id: "4001".into(), kind: "episode".into(), title: "Testprogram".into(), show_id: "77".into(), ..Default::default() }
    }

    fn rig() -> (Account, Arc<MockHttp>) {
        let store = Arc::new(Store::in_memory());
        let now = crate::api::auth::now_ms();
        let t = |v: &str| Token { value: v.into(), issued: now, expires: now + 48 * 3_600_000, refreshable: true };
        store.save(keys::SESSION, &Session { refresh_token: "r".into(), account: Some(t("acc")), profile: Some(t("prof")), profile_id: "p".into(), name: "J".into(), api: crate::api::auth::API.into() });
        let http = Arc::new(MockHttp::new());
        (Account::new(Auth::new(store, http.clone())), http)
    }

    #[test]
    fn the_icon_and_label_follow_the_list() {
        let mut b = ListButton::new(&episode());
        assert_eq!((b.icon(), b.label(), b.is_on()), (Icon::Plus, "Min liste", false));
        assert!(b.known(true));
        assert_eq!((b.icon(), b.label(), b.is_on()), (Icon::Check, "På Min liste", true));
        // Nothing changes when DR says what is shown
        assert!(!b.known(true));
        // The wider label sets the width, so the button does not change size
        assert_eq!(widest_label(), "På Min liste");
    }

    #[test]
    fn a_press_switches_at_once_and_dr_has_the_last_word() {
        let mut b = ListButton::new(&episode());
        assert_eq!(b.press(true), Press::Add);
        assert!(b.is_on(), "optimistic");
        // Another press while DR answers does nothing, and DR's check cannot undo it
        assert_eq!(b.press(true), Press::Wait);
        assert!(!b.known(false));
        assert!(b.is_on());
        // The add failed: back to a plus
        b.done(&Toggled { on: false, toast: "Kunne ikke tilføje den lige nu. Prøv igen.".into() });
        assert!(!b.is_on());
        // Added: stays a check; the next press removes
        assert_eq!(b.press(true), Press::Add);
        b.done(&Toggled { on: true, toast: String::new() });
        assert_eq!(b.press(true), Press::Remove);
        assert!(!b.is_on());
        // The removal failed: still on the list
        b.done(&Toggled { on: true, toast: "Kunne ikke fjerne den lige nu. Prøv igen.".into() });
        assert!(b.is_on());
    }

    #[test]
    fn a_check_older_than_the_last_press_is_dropped() {
        // The page asked DR (a slow GET) before the user pressed; the press finished first
        let mut b = ListButton::new(&episode());
        assert_eq!(b.press(true), Press::Add);
        b.done(&Toggled { on: true, toast: String::new() });
        assert!(!b.known(false), "the check's answer is older than the press");
        assert!(b.is_on());
        // A check started after the press is DR's word again
        b.checking();
        assert!(b.known(false));
        assert!(!b.is_on());
        // The list changed on another screen after a check started: that check is old too
        b.checking();
        assert!(b.heard(UserList::Bookmarks, "77", 0));
        assert!(!b.known(false) && b.is_on());
    }

    #[test]
    fn logged_out_a_press_asks_for_the_login_and_keeps_the_plus() {
        let mut b = ListButton::new(&episode());
        assert_eq!(b.press(false), Press::Login);
        assert_eq!((b.icon(), b.press(false)), (Icon::Plus, Press::Login));
        // A login that ended
        b.known(true);
        b.logged_out();
        assert_eq!(b.icon(), Icon::Plus);
    }

    #[test]
    fn it_follows_the_list_changing_elsewhere() {
        let mut b = ListButton::new(&episode());
        // Min liste keeps the series of an episode
        assert!(b.heard(UserList::Bookmarks, "77", 3));
        assert!(b.is_on());
        assert!(!b.heard(UserList::Bookmarks, "77", 0), "already on it");
        assert!(b.heard(UserList::Bookmarks, "77", -1));
        assert!(!b.is_on());
        // Another title, or another list (Se videre): nothing
        assert!(!b.heard(UserList::Bookmarks, "4001", 0));
        assert!(!b.heard(UserList::Continue, "77", 0));
        assert!(!b.is_on());
        // A single title is on the list as itself
        let film = Item { id: "9".into(), kind: "movie".into(), ..Default::default() };
        let mut f = ListButton::new(&film);
        assert!(f.heard(UserList::Bookmarks, "9", 0));
    }

    #[test]
    fn the_jobs_ask_dr_and_say_what_the_list_is() {
        let marks = format!("{API_LOGIN}/account/profile/bookmarks?");
        // Check
        let (acc, http) = rig();
        http.on(Method::Get, &marks, Ok(r#"{"77": {}}"#));
        assert_eq!(check_job(&acc, &episode()), Some(true));
        assert_eq!(check_job(&acc, &Item { id: "5".into(), kind: "show".into(), ..Default::default() }), Some(false));
        let (acc, http) = rig();
        http.on(Method::Get, API_LOGIN, Err(err(504, "")));
        assert_eq!(check_job(&acc, &episode()), None);
        // Add: the series goes on, the title in the toast is DR's
        let (acc, http) = rig();
        http.once(Method::Get, &marks, Ok("{}"));
        http.on(Method::Put, API_LOGIN, Ok(""));
        http.on(Method::Get, &format!("{API_LOGIN}/account/profile/bookmarks/list"), Ok(r#"{"items": [{"id": 77, "type": "show", "title": "Testprogram (serie)"}]}"#));
        let added = add_job(&acc, &episode());
        assert_eq!(added, Toggled { on: true, toast: "\"Testprogram (serie)\" er tilføjet til Min liste".into() });
        assert_eq!(http.requests().iter().find(|r| r.method == Method::Put).unwrap().url, format!("{API_LOGIN}/account/profile/bookmarks/77?{SHORT_LOGIN}"));
        // Already there (the button was stale): it is on
        let (acc, http) = rig();
        http.on(Method::Get, &marks, Ok(r#"{"77": {}}"#));
        assert_eq!(add_job(&acc, &episode()), Toggled { on: true, toast: "Den er allerede på Min liste.".into() });
        // DR fails: not on it, and the toast says so
        let (acc, http) = rig();
        http.on(Method::Get, API_LOGIN, Err(err(500, "")));
        assert_eq!(add_job(&acc, &episode()), Toggled { on: false, toast: "Kunne ikke tilføje den lige nu. Prøv igen.".into() });
        // Remove: the series comes off, the toast names what the page shows
        let (acc, http) = rig();
        http.on(Method::Delete, API_LOGIN, Ok(""));
        assert_eq!(remove_job(&acc, &episode(), "Testprogram"), Toggled { on: false, toast: "\"Testprogram\" er fjernet fra Min liste".into() });
        assert_eq!(http.requests()[0].url, format!("{API_LOGIN}/account/profile/bookmarks/77?{SHORT_LOGIN}"));
        // DR fails: it stays on the list
        let (acc, http) = rig();
        http.on(Method::Delete, API_LOGIN, Err(err(500, "")));
        assert_eq!(remove_job(&acc, &episode(), "Testprogram"), Toggled { on: true, toast: "Kunne ikke fjerne den lige nu. Prøv igen.".into() });
    }
}
