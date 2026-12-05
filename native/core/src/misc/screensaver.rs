//! Screensaver model: `src/core/screensaver.ts`. LG's screensaver comes after a few minutes without a key press and
//! blacks out everything but a playing video (OLED care). The TV first asks the apps registered with its power
//! service (`registerScreenSaverRequest`, subscribed), and one "no" keeps it away: the app answers
//! (`responseScreenSaverRequest`) `ack: false` while a picture runs; paused, or without video, `ack: true`.
//!
//! The TV keeps a registration after its app has gone (a second one under the same name is refused), so each start
//! registers under a unique `client_name` and cancels the subscription when the app closes.
//!
//! This module builds the Luna URIs and payloads and decides the answer; the UI makes the calls with `luna::Luna`
//! (`subscribe` for the registration; for each reply with a `timestamp`, a `call` of the response). Keep the
//! subscription token and cancel it (`Luna::cancel`) on exit.
//!
//! `KeepOn` is the Android variant (keep the screen on while a picture runs, checked every `CHECK_MS` while the app is
//! visible); a TV does not use it, but it is a faithful part of the module.

use serde_json::{Value, json};

pub const POWER: &str = "luna://com.webos.service.tvpower/power/";
pub const REGISTER_URI: &str = "luna://com.webos.service.tvpower/power/registerScreenSaverRequest";
pub const RESPOND_URI: &str = "luna://com.webos.service.tvpower/power/responseScreenSaverRequest";
pub const CHECK_MS: u64 = 5000;

fn base36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// A unique name per start: the app's id and the time (`<id>.<base36 ms>`)
pub fn client_name(app_id: &str, now_epoch_ms: u64) -> String {
    format!("{}.{}", if app_id.is_empty() { "kanal" } else { app_id }, base36(now_epoch_ms))
}

/// The payload of the subscription
pub fn register_params(client: &str) -> Value {
    json!({ "subscribe": true, "clientName": client })
}

/// What the app answers when the TV wants to start the screensaver: "no" (`ack: false`) while a picture runs
pub fn ack(watching: bool) -> bool {
    !watching
}

/// A reply of the subscription: `Some(response payload)` when it is a request (it has a `timestamp`), `None` for the
/// subscription's own confirmation. `watching` is asked only for requests.
pub fn answer(reply: &str, client: &str, watching: impl FnOnce() -> bool) -> Option<Value> {
    let v: Value = serde_json::from_str(reply).ok()?;
    let timestamp = v.get("timestamp").filter(|t| !t.is_null())?;
    Some(json!({ "clientName": client, "ack": ack(watching()), "timestamp": timestamp }))
}

/// What the video says about itself (the web app's `<video>`)
#[derive(Clone, Copy, Debug, Default)]
pub struct VideoState {
    pub paused: bool,
    pub ended: bool,
    pub failed: bool,
    /// HTMLMediaElement.readyState (3 = enough data to play)
    pub ready_state: u8,
    pub has_source: bool,
}

/// Not a failed or stalled stream (it stays unpaused with its src): a picture is running
pub fn watching(v: &VideoState) -> bool {
    !v.paused && !v.ended && !v.failed && v.ready_state > 2 && v.has_source
}

/// Android: keep the screen on while a picture runs
#[derive(Debug, Default)]
pub struct KeepOn {
    on: bool,
    visible: bool,
    next_check: Option<u64>,
}

impl KeepOn {
    pub fn new(visible: bool, now_ms: u64) -> KeepOn {
        let mut k = KeepOn { on: false, visible, next_check: None };
        k.follow(now_ms);
        k
    }

    /// Hidden, the app's window has no say: no checks until it is visible again
    fn follow(&mut self, now_ms: u64) {
        self.next_check = if self.visible { Some(now_ms + CHECK_MS) } else { None };
    }

    pub fn set_visible(&mut self, visible: bool, now_ms: u64) {
        self.visible = visible;
        self.follow(now_ms);
    }

    /// Call every frame: `Some(on)` when the keep-screen-on flag should change
    pub fn tick(&mut self, now_ms: u64, watching: impl FnOnce() -> bool) -> Option<bool> {
        match self.next_check {
            Some(at) if now_ms >= at => {}
            _ => return None,
        }
        self.next_check = Some(now_ms + CHECK_MS);
        let now = watching();
        if now != self.on {
            self.on = now;
            return Some(now);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_names_are_unique_per_start() {
        assert_eq!(client_name("dk.kanal.tv", 36), "dk.kanal.tv.10");
        assert_ne!(client_name("a", 1_800_000_000_000), client_name("a", 1_800_000_000_001));
        assert_eq!(client_name("", 0), "kanal.0");
    }

    #[test]
    fn registration_payload() {
        assert_eq!(register_params("x.1"), json!({"subscribe": true, "clientName": "x.1"}));
        assert!(REGISTER_URI.starts_with(POWER) && RESPOND_URI.starts_with(POWER));
    }

    #[test]
    fn says_no_while_a_picture_runs() {
        assert!(!ack(true), "no screensaver while watching");
        assert!(ack(false));
    }

    #[test]
    fn answers_requests_only() {
        // The subscription's own confirmation has no timestamp
        assert_eq!(answer(r#"{"returnValue":true,"subscribed":true}"#, "c", || panic!("not asked")), None);
        assert_eq!(answer("not json", "c", || panic!("not asked")), None);
        assert_eq!(answer(r#"{"timestamp":null}"#, "c", || panic!("not asked")), None);
        let r = answer(r#"{"returnValue":true,"timestamp":"2026-12-03 20:00:00.123"}"#, "c.1", || true).unwrap();
        assert_eq!(r, json!({"clientName": "c.1", "ack": false, "timestamp": "2026-12-03 20:00:00.123"}));
        // Numeric timestamps are echoed as they came; paused: ack true
        let r = answer(r#"{"timestamp":12345}"#, "c.1", || false).unwrap();
        assert_eq!(r, json!({"clientName": "c.1", "ack": true, "timestamp": 12345}));
    }

    #[test]
    fn watching_needs_a_healthy_playing_stream() {
        let ok = VideoState { paused: false, ended: false, failed: false, ready_state: 4, has_source: true };
        assert!(watching(&ok));
        assert!(!watching(&VideoState { paused: true, ..ok }));
        assert!(!watching(&VideoState { ended: true, ..ok }));
        assert!(!watching(&VideoState { failed: true, ..ok }));
        assert!(!watching(&VideoState { ready_state: 2, ..ok }), "stalled");
        assert!(!watching(&VideoState { has_source: false, ..ok }));
        assert!(!watching(&VideoState::default()));
    }

    #[test]
    fn keep_on_checks_every_five_seconds_while_visible() {
        let mut k = KeepOn::new(true, 0);
        assert_eq!(k.tick(4999, || true), None);
        assert_eq!(k.tick(5000, || true), Some(true));
        assert_eq!(k.tick(5001, || false), None, "next check is 5 s later");
        assert_eq!(k.tick(10_000, || true), None, "unchanged");
        assert_eq!(k.tick(15_000, || false), Some(false));
        // Hidden: no checks; visible again: a fresh wait
        k.set_visible(false, 20_000);
        assert_eq!(k.tick(100_000, || true), None);
        k.set_visible(true, 100_000);
        assert_eq!(k.tick(104_999, || true), None);
        assert_eq!(k.tick(105_000, || true), Some(true));
    }
}
