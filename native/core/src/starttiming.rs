//! How long a playback takes to start, from the key press to the first picture, as one log line per start (the TV
//! app logs it; the numbers are for measuring on the TV later):
//!
//! `start: <title> ok->picture <ms> ms (prepared, fetch <ms> ms, load <ms> ms, loadCompleted <ms> ms)`
//!
//! - `prepared` / `cold` (on demand only; a live zap has neither): whether the start had been prepared when the key
//!   was pressed (the focus rested on the tile or on Afspil: prefetch.rs `PreparedStart`) or paid the playback info
//!   and playlists itself
//! - `ok->picture`: the key press to the media server's first decoded picture
//! - `fetch`: the key press to the load command handed to the media server (on demand: the playback info, the stream
//!   choice and the playlist check; live: only the hand-over, the streams are known)
//! - `load`: the command to the media server's reply to `load`
//! - `loadCompleted`: the command to the media server's `loadCompleted` event
//!
//! The last two are the media thread's own clock from the moment it takes the command; a part the media server did
//! not report (a title held loaded paused, for one) says `n/a`.

use std::sync::Mutex;
use std::time::Instant;

/// A start counts from the key press only when the press is this recent; later (an episode following the last one,
/// a retry, the channel at start-up) it counts from the start itself
pub const KEY_FRESH_MS: u64 = 2000;

static LAST_KEY: Mutex<Option<Instant>> = Mutex::new(None);

/// A key was pressed (the shell calls this for every key)
pub fn mark_key() {
    *LAST_KEY.lock().unwrap() = Some(Instant::now());
}

/// Milliseconds since the key press that a start now is caused by; 0 when no key is that recent
pub fn key_lead_ms() -> u64 {
    lead_of(LAST_KEY.lock().unwrap().map(|k| k.elapsed().as_millis() as u64))
}

fn lead_of(age_ms: Option<u64>) -> u64 {
    age_ms.filter(|a| *a < KEY_FRESH_MS).unwrap_or(0)
}

/// What one start is made of (ms)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartTimes {
    /// Some: an on-demand start, and whether it was prepared before the key press (None: live, nothing to prepare)
    pub prepared: Option<bool>,
    /// The key press to the command handed to the media server
    pub fetch: u64,
    /// The command to the media server's picture
    pub picture_after_command: u64,
    pub load: Option<u64>,
    pub load_completed: Option<u64>,
}

impl StartTimes {
    pub fn ok_to_picture(&self) -> u64 {
        self.fetch + self.picture_after_command
    }
}

fn part(v: Option<u64>) -> String {
    v.map(|v| format!("{v} ms")).unwrap_or_else(|| "n/a".to_string())
}

/// `prepared, ` / `cold, ` / nothing
fn prep_label(prepared: Option<bool>) -> &'static str {
    match prepared {
        Some(true) => "prepared, ",
        Some(false) => "cold, ",
        None => "",
    }
}

/// The log line (without the log's own time stamp)
pub fn start_line(title: &str, t: &StartTimes) -> String {
    format!(
        "start: {title} ok->picture {} ms ({}fetch {} ms, load {}, loadCompleted {})",
        t.ok_to_picture(),
        prep_label(t.prepared),
        t.fetch,
        part(t.load),
        part(t.load_completed)
    )
}

/// The line for a title that was held loaded and continued: it has no load of its own
pub fn held_line(title: &str, ok_to_picture: u64) -> String {
    format!("start: {title} ok->picture {ok_to_picture} ms (fetch n/a, load n/a, loadCompleted n/a)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_has_the_asked_shape() {
        let t = StartTimes { prepared: None, fetch: 420, picture_after_command: 1830, load: Some(95), load_completed: Some(1410) };
        assert_eq!(t.ok_to_picture(), 2250);
        assert_eq!(start_line("Testprogram", &t), "start: Testprogram ok->picture 2250 ms (fetch 420 ms, load 95 ms, loadCompleted 1410 ms)");
    }

    #[test]
    fn an_on_demand_start_says_prepared_or_cold() {
        let t = StartTimes { prepared: Some(true), fetch: 40, picture_after_command: 900, load: Some(60), load_completed: Some(700) };
        assert_eq!(start_line("Testprogram", &t), "start: Testprogram ok->picture 940 ms (prepared, fetch 40 ms, load 60 ms, loadCompleted 700 ms)");
        let t = StartTimes { prepared: Some(false), fetch: 650, ..t };
        assert_eq!(start_line("Testprogram", &t), "start: Testprogram ok->picture 1550 ms (cold, fetch 650 ms, load 60 ms, loadCompleted 700 ms)");
    }

    #[test]
    fn what_the_media_server_did_not_say_is_n_a() {
        let t = StartTimes { prepared: None, fetch: 10, picture_after_command: 5, load: None, load_completed: None };
        assert_eq!(start_line("DR1", &t), "start: DR1 ok->picture 15 ms (fetch 10 ms, load n/a, loadCompleted n/a)");
        assert_eq!(held_line("Testserie", 120), "start: Testserie ok->picture 120 ms (fetch n/a, load n/a, loadCompleted n/a)");
    }

    #[test]
    fn only_a_recent_key_leads_a_start() {
        assert_eq!(lead_of(None), 0);
        assert_eq!(lead_of(Some(35)), 35);
        assert_eq!(lead_of(Some(KEY_FRESH_MS - 1)), KEY_FRESH_MS - 1);
        assert_eq!(lead_of(Some(KEY_FRESH_MS)), 0);
        assert_eq!(lead_of(Some(60_000)), 0);
    }

    #[test]
    fn a_key_press_is_remembered() {
        mark_key();
        assert!(key_lead_ms() < KEY_FRESH_MS);
    }
}
