//! Resume, watched and seek bookkeeping of the on-demand player, as pure functions and small state machines
//! (from `src/dr/player/vod-player.ts`, `api/playback.ts` `watchedPosition`/`reportPosition`,
//! `api/catalog.ts` `withProgress`). No I/O: the UI phase feeds in the media server's position and the clock,
//! and acts on what comes back (a seek, a position to report with `api::playback::report_position`).
//!
//! The rules:
//!  - Where to resume: the position DR has saved for the profile (`/account/profile/watched`: `position` in
//!    seconds, `isFullyWatched`), ignored when fully watched, under 30 s (a title just started) or within the
//!    last minute of a title whose duration is known (`start_from`). A resume shows the toast
//!    `resume_toast`; the menu's "Start forfra" restarts.
//!  - What to save: the playing position in whole seconds (`Reporter`): every 30 s while playing, on pause,
//!    on leaving (Back, Home, another title) and at the end, each only when it differs from the last report and
//!    is above 0. Reporting the end position is what takes the title out of "Se videre"; DR sets
//!    `isFullyWatched` itself: nothing is marked locally.
//!  - Progress bar on tiles: position / duration of items not fully watched (`progress`).

use serde_json::Value;
use std::collections::HashMap;

/// Resume only from this position on, and not within the last minute (seconds)
pub const RESUME_MIN_S: f64 = 30.0;
pub const END_MARGIN_S: f64 = 60.0;
/// The end card's countdown to the next episode (seconds)
pub const NEXT_COUNTDOWN_S: u32 = 10;
/// After Back the title may stay loaded and paused this long, so playing it again continues at once
pub const LEFT_MS: u64 = 60 * 1000;
/// How often the position is reported to DR while playing
pub const REPORT_MS: u64 = 30 * 1000;
/// Seconds of frozen picture before reloading at that position; a second stall within a minute fails
pub const STALL_S: u64 = 10;

/// An entry of DR's watched map
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Watched {
    /// Seconds
    pub position: f64,
    pub is_fully_watched: bool,
}

/// DR's `/account/profile/watched` map of item id to position; anything unreadable gives an empty map
pub fn parse_watched(raw: &Value) -> HashMap<String, Watched> {
    raw.as_object()
        .map(|m| {
            m.iter()
                .map(|(id, w)| {
                    let w = Watched { position: w["position"].as_f64().unwrap_or(0.0), is_fully_watched: w["isFullyWatched"].as_bool().unwrap_or(false) };
                    (id.clone(), w)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Where the user stopped watching (seconds; 0 = from the start)
pub fn watched_position(w: Option<&Watched>) -> f64 {
    match w {
        Some(w) if w.position > 0.0 && !w.is_fully_watched => w.position,
        _ => 0.0,
    }
}

/// The resume position, or 0 when it is near the start or the end. duration: seconds, 0 when unknown.
pub fn start_from(position: f64, duration: f64) -> f64 {
    if position < RESUME_MIN_S || (duration > 0.0 && position > duration - END_MARGIN_S) {
        0.0
    } else {
        position
    }
}

/// How far the user has watched an item (0..1), for "Se videre" tiles; None when not at all, fully watched or
/// the duration is unknown
pub fn progress(w: Option<&Watched>, duration: f64) -> Option<f64> {
    let w = w?;
    if w.position > 0.0 && duration > 0.0 && !w.is_fully_watched { Some((w.position / duration).min(1.0)) } else { None }
}

/// "1:05:09" or "5:09" (`core/time.ts` `clock`)
pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() { seconds.max(0.0).floor() as u64 } else { 0 };
    let (hours, min) = (s / 3600, s / 60 % 60);
    if hours > 0 { format!("{hours}:{min:02}:{:02}", s % 60) } else { format!("{min}:{:02}", s % 60) }
}

/// The toast when a title continues from a saved position
pub fn resume_toast(start: f64) -> String {
    format!("Fortsætter fra {}. Start forfra findes i menuen (ned).", clock(start))
}

/// "Næste afsnit" for an episode, else "Næste"
pub fn next_label(item_type: &str) -> &'static str {
    if item_type == "episode" { "Næste afsnit" } else { "Næste" }
}

/// The end card's line while counting down: "Næste afsnit  ·  om 7 s"
pub fn countdown_line(item_type: &str, seconds_left: u32) -> String {
    format!("{}  ·  om {} s", next_label(item_type), seconds_left)
}

/// Decides when the playing position goes to DR
#[derive(Debug, Default)]
pub struct Reporter {
    /// The last position reported (whole seconds)
    reported: Option<u64>,
    /// When the last periodic report was due (ms, the caller's clock)
    last_tick_ms: Option<u64>,
}

impl Reporter {
    pub fn new() -> Reporter {
        Reporter::default()
    }

    /// A new title: nothing reported yet
    pub fn reset(&mut self) {
        *self = Reporter::default();
    }

    /// Now: on pause, leaving or the end. Returns the whole seconds to report, only when above 0 and different
    /// from the last report.
    pub fn report(&mut self, position_ms: u64) -> Option<u64> {
        let t = position_ms / 1000;
        if t > 0 && self.reported != Some(t) {
            self.reported = Some(t);
            Some(t)
        } else {
            None
        }
    }

    /// While playing: call with every position update; returns the seconds to report once REPORT_MS have passed
    /// since the last periodic report (the first position starts the clock). `now_ms`: any monotonic clock.
    pub fn tick(&mut self, now_ms: u64, position_ms: u64) -> Option<u64> {
        match self.last_tick_ms {
            None => {
                self.last_tick_ms = Some(now_ms);
                None
            }
            Some(last) if now_ms.saturating_sub(last) >= REPORT_MS => {
                self.last_tick_ms = Some(now_ms);
                self.report(position_ms)
            }
            Some(_) => None,
        }
    }

    pub fn last(&self) -> Option<u64> {
        self.reported
    }
}

/// Position in the media server's milliseconds as the bar's text and fill: ("12:03 / 58:10", 0.207)
pub fn time_line(position_ms: u64, duration_ms: u64) -> (String, f64) {
    let (p, d) = (position_ms as f64 / 1000.0, duration_ms as f64 / 1000.0);
    (format!("{} / {}", clock(p), clock(d)), if d > 0.0 { (p / d).min(1.0) } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watched_map_and_position() {
        let m = parse_watched(&json!({"1": {"position": 600, "isFullyWatched": false}, "2": {"position": 900, "isFullyWatched": true}, "3": {}}));
        assert_eq!(watched_position(m.get("1")), 600.0);
        assert_eq!(watched_position(m.get("2")), 0.0);
        assert_eq!(watched_position(m.get("3")), 0.0);
        assert_eq!(watched_position(m.get("4")), 0.0);
        assert!(parse_watched(&json!(null)).is_empty());
        assert!(parse_watched(&json!([1, 2])).is_empty());
    }

    #[test]
    fn resume_rules() {
        // Near the start: from the beginning
        assert_eq!(start_from(29.9, 3000.0), 0.0);
        assert_eq!(start_from(30.0, 3000.0), 30.0);
        // Within the last minute: from the beginning
        assert_eq!(start_from(2940.1, 3000.0), 0.0);
        assert_eq!(start_from(2940.0, 3000.0), 2940.0);
        // Unknown duration: only the start rule
        assert_eq!(start_from(5000.0, 0.0), 5000.0);
        assert_eq!(start_from(0.0, 0.0), 0.0);
    }

    #[test]
    fn progress_of_tiles() {
        let w = Watched { position: 750.0, is_fully_watched: false };
        assert_eq!(progress(Some(&w), 3000.0), Some(0.25));
        assert_eq!(progress(Some(&w), 500.0), Some(1.0));
        assert_eq!(progress(Some(&w), 0.0), None);
        assert_eq!(progress(Some(&Watched { position: 750.0, is_fully_watched: true }), 3000.0), None);
        assert_eq!(progress(None, 3000.0), None);
    }

    #[test]
    fn clock_and_texts() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(309.9), "5:09");
        assert_eq!(clock(3909.0), "1:05:09");
        assert_eq!(clock(-4.0), "0:00");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(resume_toast(125.0), "Fortsætter fra 2:05. Start forfra findes i menuen (ned).");
        assert_eq!(countdown_line("episode", 7), "Næste afsnit  ·  om 7 s");
        assert_eq!(next_label("movie"), "Næste");
        assert_eq!(time_line(723_000, 3_490_000).0, "12:03 / 58:10");
        assert!((time_line(723_000, 3_490_000).1 - 0.2072).abs() < 1e-3);
        assert_eq!(time_line(5_000, 0).1, 0.0);
    }

    #[test]
    fn reporter_dedupes_and_skips_zero() {
        let mut r = Reporter::new();
        assert_eq!(r.report(0), None);
        assert_eq!(r.report(999), None);
        assert_eq!(r.report(61_500), Some(61));
        assert_eq!(r.report(61_900), None);
        assert_eq!(r.report(62_000), Some(62));
        assert_eq!(r.last(), Some(62));
        r.reset();
        assert_eq!(r.report(62_000), Some(62));
    }

    #[test]
    fn reporter_ticks_every_30_s() {
        let mut r = Reporter::new();
        assert_eq!(r.tick(1_000, 10_000), None);
        assert_eq!(r.tick(20_000, 29_000), None);
        assert_eq!(r.tick(31_000, 40_000), Some(40));
        assert_eq!(r.tick(40_000, 49_000), None);
        // Paused: the same position at the next due time is not reported twice
        assert_eq!(r.report(50_000), Some(50));
        assert_eq!(r.tick(61_000, 50_400), None);
        assert_eq!(r.tick(92_000, 80_000), Some(80));
    }
}
