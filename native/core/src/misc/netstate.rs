//! Internet connectivity model: `src/core/network.ts`. On webOS the connection manager reports it (it checks the
//! route out, not only the cable or Wi-Fi): `luna://com.palm.connectionmanager/getStatus`, subscribed. While offline
//! the manager is also polled every `RECHECK_MS` and when the app becomes visible: after a TV start its subscription
//! can report "no internet" and then stay silent once the check passes, while a direct query already says yes.
//!
//! Usage (UI side owns the Luna calls):
//! - subscribe with `{subscribe: true}` and feed each reply to `told(reply, now)`;
//! - every frame: `if net.poll(now) { query getStatus once; net.answered(reply, now) }` (`poll` already marked the
//!   query as running; `answered` is also called with `None` when the call failed, to free the slot);
//! - on the app becoming visible: `if net.visible(now) { query ... }` the same way;
//! - each returned `Some(online)` is a change to tell listeners (the offline screen, `status::StatusBoard::on_network`).
//!
//! Without a connection manager (no Luna) use `Network::without_manager` and `set_online` from whatever else tells.
//!
//! Changes are logged once each: `told`/`answered` return the line to log through `take_note`.

use serde_json::Value;

pub const URI: &str = "luna://com.palm.connectionmanager/getStatus";
pub const RECHECK_MS: u64 = 2 * 1000;

#[derive(Debug)]
pub struct Network {
    online: bool,
    /// The manager is subscribed to (otherwise the browser-style online/offline events decide)
    managed: bool,
    /// A direct query is on its way (one at a time)
    asking: bool,
    next_recheck: Option<u64>,
    /// The last line logged: a repeated line is logged only after a different one
    last_note: String,
    notes: Vec<String>,
}

impl Network {
    /// Online until told otherwise
    pub fn new() -> Network {
        Network { online: true, managed: true, asking: false, next_recheck: None, last_note: String::new(), notes: vec![] }
    }

    /// No connection manager to subscribe to
    pub fn without_manager(online: bool) -> Network {
        Network { online, managed: false, ..Network::new() }
    }

    pub fn is_online(&self) -> bool {
        self.online
    }

    fn note(&mut self, line: String) {
        if line != self.last_note {
            self.last_note = line.clone();
            self.notes.push(line);
        }
    }

    /// Lines to log since the last call
    pub fn take_note(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// A reply to the subscription. `Some(online)` when this changed what is known.
    pub fn told(&mut self, reply: &str, now_ms: u64) -> Option<bool> {
        self.heard("told", serde_json::from_str(reply).ok().as_ref(), now_ms)
    }

    /// `from`: 'told' (the subscription) or 'asked'
    fn heard(&mut self, from: &str, status: Option<&Value>, now_ms: u64) -> Option<bool> {
        let available = status.and_then(|s| s.get("isInternetConnectionAvailable")).and_then(Value::as_bool);
        let wired = status.and_then(|s| s.get("wired"));
        let field = |k: &str| wired.and_then(|w| w.get(k)).and_then(Value::as_str).unwrap_or("undefined").to_string();
        let line = format!(
            "{from}: internet {}, wired {} {}",
            available.map_or("undefined".to_string(), |b| b.to_string()),
            field("state"),
            field("onInternet")
        );
        self.note(line);
        available.and_then(|a| self.set_online(a, now_ms))
    }

    /// The state changed (also the DevTools-style simulation): `Some(now)` when it differs from what was known
    pub fn set_online(&mut self, now: bool, now_ms: u64) -> Option<bool> {
        if now == self.online {
            return None;
        }
        self.online = now;
        self.next_recheck = if !now && self.managed { Some(now_ms + RECHECK_MS) } else { None };
        Some(now)
    }

    /// Call every frame: true when the manager should be asked now (while offline, every `RECHECK_MS`). Marks the
    /// query as running; answer it with `answered`.
    pub fn poll(&mut self, now_ms: u64) -> bool {
        match self.next_recheck {
            Some(at) if now_ms >= at => {}
            _ => return false,
        }
        // setInterval: the next one is a full period after this
        self.next_recheck = Some(now_ms + RECHECK_MS);
        self.begin_ask()
    }

    /// When `poll` next needs to run (a recheck is pending), for a loop that sleeps
    pub fn next_poll(&self) -> Option<u64> {
        self.next_recheck
    }

    /// The app became visible (`visibilitychange`): ask at once if the manager is subscribed to and offline
    pub fn visible(&mut self, _now_ms: u64) -> bool {
        self.managed && !self.online && self.begin_ask()
    }

    /// One query at a time: false when the last has not answered
    fn begin_ask(&mut self) -> bool {
        if self.asking {
            self.note("not asked: still waiting for the last answer".to_string());
            return false;
        }
        self.asking = true;
        true
    }

    /// The query's reply (`None`: it failed or never answered); frees the slot
    pub fn answered(&mut self, reply: Option<&str>, now_ms: u64) -> Option<bool> {
        self.asking = false;
        let status: Option<Value> = reply.and_then(|r| serde_json::from_str(r).ok());
        self.heard("asked", status.as_ref(), now_ms)
    }
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: &str = r#"{"returnValue":true,"isInternetConnectionAvailable":true,"wired":{"state":"connected","onInternet":"yes"}}"#;
    const DOWN: &str = r#"{"returnValue":true,"isInternetConnectionAvailable":false,"wired":{"state":"disconnected"}}"#;

    #[test]
    fn starts_online_and_reports_changes_only() {
        let mut n = Network::new();
        assert!(n.is_online());
        assert_eq!(n.told(UP, 0), None, "no change");
        assert_eq!(n.told(DOWN, 10), Some(false));
        assert!(!n.is_online());
        assert_eq!(n.told(DOWN, 20), None);
        assert_eq!(n.told(UP, 30), Some(true));
    }

    #[test]
    fn replies_without_the_flag_change_nothing() {
        let mut n = Network::new();
        assert_eq!(n.told(r#"{"returnValue":true}"#, 0), None);
        assert_eq!(n.told("garbage", 0), None);
        assert_eq!(n.told(r#"{"isInternetConnectionAvailable":"no"}"#, 0), None);
        assert!(n.is_online());
    }

    #[test]
    fn offline_rechecks_every_two_seconds_one_query_at_a_time() {
        let mut n = Network::new();
        assert!(!n.poll(0), "online: nothing to recheck");
        n.told(DOWN, 1000);
        assert_eq!(n.next_poll(), Some(3000));
        assert!(!n.poll(2999));
        assert!(n.poll(3000));
        // Still waiting for the answer at the next period: not asked again
        assert!(!n.poll(5000));
        assert_eq!(n.take_note().last().map(String::as_str), Some("not asked: still waiting for the last answer"));
        // The answer says online: change, and rechecking stops
        assert_eq!(n.answered(Some(UP), 5100), Some(true));
        assert_eq!(n.next_poll(), None);
        assert!(!n.poll(9000));
    }

    #[test]
    fn a_failed_query_frees_the_slot() {
        let mut n = Network::new();
        n.told(DOWN, 0);
        assert!(n.poll(2000));
        assert_eq!(n.answered(None, 2100), None);
        assert!(n.poll(4000), "asks again");
        assert_eq!(n.answered(Some(DOWN), 4100), None, "still offline");
        assert!(n.poll(6000));
    }

    #[test]
    fn visibility_asks_at_once_only_when_offline() {
        let mut n = Network::new();
        assert!(!n.visible(0));
        n.told(DOWN, 0);
        assert!(n.visible(500));
        assert!(!n.visible(600), "one at a time");
        n.answered(Some(UP), 700);
        assert!(!n.visible(800), "online again");
    }

    #[test]
    fn without_a_manager_nothing_is_polled() {
        let mut n = Network::without_manager(true);
        assert_eq!(n.set_online(false, 0), Some(false));
        assert_eq!(n.next_poll(), None);
        assert!(!n.poll(10_000));
        assert!(!n.visible(10_000));
        assert_eq!(n.set_online(false, 1), None);
        assert_eq!(n.set_online(true, 2), Some(true));
        assert!(!Network::without_manager(false).is_online());
    }

    #[test]
    fn notes_are_logged_once_per_change() {
        let mut n = Network::new();
        n.told(UP, 0);
        n.told(UP, 1);
        assert_eq!(n.take_note(), vec!["told: internet true, wired connected yes".to_string()]);
        n.told(DOWN, 2);
        n.told(DOWN, 3);
        assert_eq!(n.take_note(), vec!["told: internet false, wired disconnected undefined".to_string()]);
        // The same line after a different one is logged again
        n.told(UP, 4);
        n.told(DOWN, 5);
        assert_eq!(n.take_note().len(), 2);
        assert!(n.take_note().is_empty());
    }
}
