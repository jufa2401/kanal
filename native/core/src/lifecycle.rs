//! The app going to the background and coming back, and the app making way for a full-screen player
//! (src/dr/main.ts: `visibilitychange`, `tick`'s fresh start, `hideApp` / `unhideApp`; src/core/keys.ts `releaseOk`),
//! as pure decisions with the clock passed in. `app.rs` feeds it the SDL events and does what it says.
//!
//! How a native app learns it was hidden (research, no TV): LG's SDL sends the application events
//! `SDL_APP_WILLENTERBACKGROUND` (0x103) / `DIDENTERBACKGROUND` (0x104) when the compositor takes the screen (another app
//! launched, Recent list) and `WILLENTERFOREGROUND` (0x105) / `DIDENTERFOREGROUND` (0x106) when it is given back; plx-native
//! (github.com/plxnative/plx-native: `rust-modules/shell-sdl/src/event.rs` `Lifecycle`, `docs/measurements/
//! pr84-wayland-lifecycle-2026-09-11.md`, device-measured on webOS 4.10) acts on exactly those four, treats WILL and DID
//! as the same edge and says a platform that sends only DID background is enough, and measured that the app keeps
//! presenting (up to 60 fps) in the background unless it stops, and that the webOS 4 Home ribbon does not background the
//! app at all. The window events (`SDL_WINDOWEVENT_HIDDEN` 2 / `SHOWN` 1 / `MINIMIZED` 9 / `RESTORED` 10) are accepted
//! as the same edges; focus lost / gained are not (a volume bar or the screensaver takes focus without hiding the app).
//! A relaunch while the app runs: SAM sends it to the `registerApp` subscription that LG's SDL holds, SDL raises the
//! window and never hands the parameters on (plx-native `docs/launch-links.md`; only a hook on a pointer slot of LG's SDL
//! reads them, absent on webOS 4-6), so for this app a relaunch is a return to the foreground: `unhide`'s decision (the
//! app is where it was; after FRESH_MS in the background it was started afresh meanwhile) is all there is to port.

/// In the background this long, the screens are built again (still hidden) with DR's current pages, so the app opens
/// as fresh as a new start (main.ts `FRESH_MS`)
pub const FRESH_MS: u64 = 60 * 60 * 1000;
/// Behind a full-screen player this long, the app lets go of its pictures (main.ts `RELEASE_MS`)
pub const RELEASE_MS: u64 = 10 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Background,
    Foreground,
}

/// What to do about a change of visibility (the web app's `visibilitychange` handler and `releaseOk`)
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Visibility {
    /// Back in front the app is where it was, without the key help over it
    pub close_help: bool,
    /// An OK release while hidden never arrives
    pub release_ok: bool,
    /// A live channel is stopped: the TV would only pause it, falling behind live and keeping the video decoder from
    /// other apps (an on-demand title stays: it is paused, see `pause_vod`)
    pub stop_live: bool,
    /// On-demand playback is paused (the web app's `<video>` is paused by the engine when hidden)
    pub pause_vod: bool,
    /// Back: a live channel starts again at the live edge (the full-screen player, else the Live screen's preview)
    pub restart_live: bool,
    /// Back: the clock, live texts and schedules catch up at once (`tick()`)
    pub tick: bool,
}

#[derive(Debug)]
pub struct Lifecycle {
    /// When the app went to the background (None: it shows)
    hidden_since: Option<u64>,
    /// When the screens were last built afresh
    fresh_at: u64,
}

impl Lifecycle {
    pub fn new(now_ms: u64) -> Lifecycle {
        Lifecycle { hidden_since: None, fresh_at: now_ms }
    }

    pub fn hidden(&self) -> bool {
        self.hidden_since.is_some()
    }

    /// `visibilitychange`. `vod_playing`: an on-demand player is in front (it is paused, not stopped).
    /// Nothing happens for an edge the app is in already (WILL and DID both arrive).
    pub fn on_edge(&mut self, edge: Edge, now_ms: u64, vod_playing: bool) -> Visibility {
        match (edge, self.hidden_since) {
            (Edge::Background, None) => {
                self.hidden_since = Some(now_ms);
                Visibility { close_help: true, release_ok: true, stop_live: !vod_playing, pause_vod: vod_playing, ..Default::default() }
            }
            (Edge::Foreground, Some(_)) => {
                self.hidden_since = None;
                Visibility { release_ok: true, restart_live: true, tick: true, ..Default::default() }
            }
            _ => Visibility::default(),
        }
    }

    /// The periodic tick while hidden: the fresh start when it has been hidden for FRESH_MS and the screens are that old
    /// too, and nothing plays (a title paused behind is not thrown away)
    pub fn fresh_due(&self, now_ms: u64, playing: bool) -> bool {
        self.hidden_since.is_some_and(|since| now_ms.saturating_sub(since) >= FRESH_MS && now_ms.saturating_sub(self.fresh_at) >= FRESH_MS && !playing)
    }

    /// The screens were built afresh (by the hidden tick, or by red)
    pub fn fresh_started(&mut self, now_ms: u64) {
        self.fresh_at = now_ms;
    }
}

/// `hideApp` / `unhideApp`: behind a full-screen player for RELEASE_MS the app lets go of its pictures
#[derive(Debug, Default)]
pub struct ImageRelease {
    behind_since: Option<u64>,
    released: bool,
}

/// What `set` found
#[derive(Debug, PartialEq, Eq)]
pub enum Behind {
    Same,
    /// A player came up: note which pictures are in sight
    Up,
    /// The player went: the pictures come back as the screen asks for them (true: they were let go)
    Down { released: bool },
}

impl ImageRelease {
    /// Every turn: whether a full-screen player is in front
    pub fn set(&mut self, player_up: bool, now_ms: u64) -> Behind {
        match (player_up, self.behind_since) {
            (true, None) => {
                self.behind_since = Some(now_ms);
                self.released = false;
                Behind::Up
            }
            (false, Some(_)) => {
                self.behind_since = None;
                Behind::Down { released: std::mem::take(&mut self.released) }
            }
            _ => Behind::Same,
        }
    }

    /// True once, when the player has been up for RELEASE_MS (a zap and back lets go of nothing)
    pub fn due(&mut self, now_ms: u64) -> bool {
        match self.behind_since {
            Some(since) if !self.released && now_ms.saturating_sub(since) >= RELEASE_MS => {
                self.released = true;
                true
            }
            _ => false,
        }
    }

    /// When `due` next matters (for a loop that sleeps)
    pub fn next_due(&self) -> Option<u64> {
        self.behind_since.filter(|_| !self.released).map(|s| s + RELEASE_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_stops_live_and_pauses_a_title() {
        let mut l = Lifecycle::new(0);
        let v = l.on_edge(Edge::Background, 1000, false);
        assert_eq!(v, Visibility { close_help: true, release_ok: true, stop_live: true, pause_vod: false, restart_live: false, tick: false });
        assert!(l.hidden());
        let mut l = Lifecycle::new(0);
        let v = l.on_edge(Edge::Background, 1000, true);
        assert!(v.pause_vod && !v.stop_live, "an on-demand title stays loaded, paused: {v:?}");
    }

    #[test]
    fn coming_back_restarts_live_and_catches_up() {
        let mut l = Lifecycle::new(0);
        l.on_edge(Edge::Background, 1000, false);
        let v = l.on_edge(Edge::Foreground, 5000, false);
        assert_eq!(v, Visibility { release_ok: true, restart_live: true, tick: true, ..Default::default() });
        assert!(!l.hidden());
    }

    #[test]
    fn will_and_did_are_one_edge() {
        let mut l = Lifecycle::new(0);
        assert!(l.on_edge(Edge::Background, 10, false).stop_live);
        assert_eq!(l.on_edge(Edge::Background, 12, false), Visibility::default(), "DID after WILL");
        assert!(l.on_edge(Edge::Foreground, 100, false).restart_live);
        assert_eq!(l.on_edge(Edge::Foreground, 101, false), Visibility::default());
        // A foreground edge at start (the window was shown) while showing changes nothing
        assert_eq!(Lifecycle::new(0).on_edge(Edge::Foreground, 5, false), Visibility::default());
    }

    #[test]
    fn long_in_the_background_the_screens_start_afresh_once() {
        let mut l = Lifecycle::new(0);
        assert!(!l.fresh_due(FRESH_MS + 5, false), "not hidden");
        l.on_edge(Edge::Background, 1000, false);
        assert!(!l.fresh_due(1000 + FRESH_MS - 1, false));
        assert!(l.fresh_due(1000 + FRESH_MS, false));
        assert!(!l.fresh_due(1000 + FRESH_MS, true), "not while something plays");
        l.fresh_started(1000 + FRESH_MS);
        assert!(!l.fresh_due(1000 + FRESH_MS + 60_000, false), "the screens are new");
        assert!(l.fresh_due(1000 + 2 * FRESH_MS, false), "an hour later again");
    }

    #[test]
    fn an_app_that_was_fresh_recently_is_not_rebuilt_on_a_second_hide() {
        let mut l = Lifecycle::new(0);
        l.fresh_started(2 * FRESH_MS);
        l.on_edge(Edge::Background, 2 * FRESH_MS + 10, false);
        l.on_edge(Edge::Foreground, 2 * FRESH_MS + 20, false);
        l.on_edge(Edge::Background, 3 * FRESH_MS - 5, false);
        assert!(!l.fresh_due(3 * FRESH_MS + 100, false), "hidden for 105 ms only");
    }

    #[test]
    fn pictures_go_after_ten_seconds_behind_a_player_not_after_a_zap() {
        let mut r = ImageRelease::default();
        assert_eq!(r.set(false, 0), Behind::Same);
        assert_eq!(r.set(true, 100), Behind::Up);
        assert_eq!(r.set(true, 200), Behind::Same);
        assert_eq!(r.next_due(), Some(100 + RELEASE_MS));
        assert!(!r.due(100 + RELEASE_MS - 1));
        assert!(r.due(100 + RELEASE_MS));
        assert!(!r.due(100 + RELEASE_MS + 1), "once");
        assert_eq!(r.next_due(), None);
        assert_eq!(r.set(false, 20_000), Behind::Down { released: true });
        // A short look: nothing was let go
        assert_eq!(r.set(true, 30_000), Behind::Up);
        assert!(!r.due(32_000));
        assert_eq!(r.set(false, 33_000), Behind::Down { released: false });
        assert_eq!(r.next_due(), None);
    }
}
