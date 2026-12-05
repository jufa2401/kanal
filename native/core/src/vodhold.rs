//! A title Back left stays loaded paused for a minute (src/dr/player/vod-player.ts `leave` / `letGo` / `LEFT_MS`), so
//! playing it again within that minute continues at once instead of loading it again (a fresh load takes ~2.5 s to the
//! first picture). The media server keeps the paused pipeline; this module only remembers which title it is and for how
//! long. Anything else that loads on the media server (a live channel, another title) or stops it ends the hold
//! (the host tells `global().let_go()`; the TV app's `vodhold::note_cmd` does it for every media-server command), as the web app's `player.onTake` → `vod.letGo()` does.
//!
//! Not ported: the next episode held paused during the end countdown (`kind: 'next'`): the TV's media server has one
//! pipeline and the played title has ended, so the next one simply loads when the countdown ends.

use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

/// After Back the title stays loaded and paused this long (vod-player.ts `LEFT_MS`)
pub const LEFT_MS: u64 = 60 * 1000;

#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub id: String,
    /// Where the picture stood (ms)
    pub position_ms: u64,
    pub since: u64,
}

#[derive(Debug, Default)]
pub struct Hold {
    held: Option<Held>,
}

impl Hold {
    /// Back from `id`: whether it stays loaded paused. Only a title whose picture ran, that has not ended and has no
    /// problem, with nothing else held (vod-player.ts `leave`). True: pause it instead of stopping it.
    pub fn leave(&mut self, id: &str, position_ms: u64, picture_ran: bool, ended: bool, problem: bool, now_ms: u64) -> bool {
        if id.is_empty() || !picture_ran || position_ms == 0 || ended || problem || self.held.is_some() {
            return false;
        }
        self.held = Some(Held { id: id.to_string(), position_ms, since: now_ms });
        true
    }

    /// Playing `id`: the position it continues at when it is the title held (and no start position was asked for)
    pub fn take(&mut self, id: &str, explicit_from: Option<f64>, now_ms: u64) -> Option<u64> {
        let held = self.held.as_ref()?;
        if held.id != id || explicit_from.is_some() || now_ms.saturating_sub(held.since) >= LEFT_MS {
            return None;
        }
        self.held.take().map(|h| h.position_ms)
    }

    /// The minute is over: true once, then the media server's load is to be stopped
    pub fn expire(&mut self, now_ms: u64) -> bool {
        if self.held.as_ref().is_some_and(|h| now_ms.saturating_sub(h.since) >= LEFT_MS) {
            self.held = None;
            return true;
        }
        false
    }

    /// Something else loads or stops the media server: nothing is held any more
    pub fn let_go(&mut self) {
        self.held = None;
    }

    pub fn holds(&self, id: &str) -> bool {
        self.held.as_ref().is_some_and(|h| h.id == id)
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }
}

// ---- the one hold of the app

static HOLD: Mutex<Hold> = Mutex::new(Hold { held: None });

pub fn global() -> MutexGuard<'static, Hold> {
    HOLD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Milliseconds on the clock the hold counts in
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_whose_picture_ran_is_held_for_a_minute() {
        let mut h = Hold::default();
        assert!(h.leave("42", 95_000, true, false, false, 1000));
        assert!(h.holds("42") && h.is_held());
        assert_eq!(h.take("42", None, 1000 + LEFT_MS - 1), Some(95_000));
        assert!(!h.is_held(), "taken");
    }

    #[test]
    fn it_is_not_held_when_it_never_ran_ended_failed_or_another_is_held() {
        let mut h = Hold::default();
        assert!(!h.leave("42", 0, true, false, false, 0), "no position");
        assert!(!h.leave("42", 5000, false, false, false, 0), "the picture never ran");
        assert!(!h.leave("42", 5000, true, true, false, 0), "ended");
        assert!(!h.leave("42", 5000, true, false, true, 0), "a problem");
        assert!(!h.leave("", 5000, true, false, false, 0));
        assert!(h.leave("42", 5000, true, false, false, 0));
        assert!(!h.leave("43", 5000, true, false, false, 10), "one at a time");
    }

    #[test]
    fn only_the_same_title_without_a_start_position_continues() {
        let mut h = Hold::default();
        h.leave("42", 5000, true, false, false, 0);
        assert_eq!(h.take("43", None, 10), None);
        assert_eq!(h.take("42", Some(0.0), 10), None, "\"Start forfra\" loads afresh");
        assert!(h.holds("42"), "a miss does not drop it");
        assert_eq!(h.take("42", None, 20), Some(5000));
    }

    #[test]
    fn after_the_minute_it_is_let_go_once() {
        let mut h = Hold::default();
        h.leave("42", 5000, true, false, false, 1000);
        assert!(!h.expire(1000 + LEFT_MS - 1));
        assert!(h.expire(1000 + LEFT_MS));
        assert!(!h.expire(1000 + LEFT_MS + 1), "once");
        assert_eq!(h.take("42", None, 1000 + LEFT_MS + 2), None);
        // Too late to take even before the app noticed
        h.leave("42", 5000, true, false, false, 0);
        assert_eq!(h.take("42", None, LEFT_MS), None);
    }

    #[test]
    fn let_go_ends_it() {
        let mut h = Hold::default();
        h.leave("42", 5000, true, false, false, 0);
        h.let_go();
        assert!(!h.is_held());
    }
}
