//! Watching a live picture (src/player/video.ts `watchStill`, src/core/perf.ts `noteZap` / `noteStall`, live-player.ts
//! `STALL_S`, `stalled`): the TV's player does not always resume after a gap in a stream and the sound stops too, so a
//! picture whose position has not moved for STALL_S seconds is loaded again at the live edge; a second stall within a
//! minute (the reload did not help) goes on to the channel's next stream. Pure, with the clock passed in. The position
//! is the player's (on the TV the media server's `currentTime`, whether it reports one for live is still to be read in
//! the log: `live position: first currentTime ...`).
//!
//! `LiveGuard` puts the still watch together with the other ways a live picture stops without an error (buffering that
//! does not end, a load that never shows a picture, a live stream that "ends") and tells when a stream has played long
//! enough for the fallback ladder to start over. DR's live playlists hold only 18 s (three 6 s segments), so a player
//! that falls behind loses its place and waits for ever; both apps reload it at the live edge.

/// Seconds of frozen picture before a live stream is reloaded (live-player.ts `STALL_S`)
pub const STALL_S: u64 = 4;
/// A picture standing still again this soon after the last time is "again" (video.ts `STILL_AGAIN_MS`)
pub const STILL_AGAIN_MS: u64 = 60 * 1000;
const CHECK_MS: u64 = 1000;

#[derive(Debug, Default)]
pub struct StillWatch {
    armed: bool,
    was_playing: bool,
    last: Option<u64>,
    still: u64,
    /// The position moved at least once since the watch was armed: the media server reports it for this stream
    moved: bool,
    next_check: u64,
    fired_at: Option<u64>,
}

impl StillWatch {
    /// Every turn. `playing`: the picture runs (playing, not paused, not loading); `position_ms`: the media server's
    /// position. Counts only from "playing" to the next pause or load, so loading and pauses are not stalls, and checks
    /// once a second. After a stall it waits for the picture to stop and run again (the reload). Returns `Some(again)`
    /// when the picture has stood still for STALL_S seconds; `again`: it also stalled within the last minute.
    ///
    /// A stream whose position never moves while it plays is one the media server reports no position for: it is never
    /// called a stall (that would reload every channel every four seconds).
    pub fn tick(&mut self, now_ms: u64, playing: bool, position_ms: u64) -> Option<bool> {
        let rising = playing && !self.was_playing;
        self.was_playing = playing;
        if !playing {
            self.armed = false;
            return None;
        }
        if rising {
            self.armed = true;
            self.last = None;
            self.still = 0;
            self.moved = false;
            self.next_check = now_ms + CHECK_MS;
            return None;
        }
        if !self.armed || now_ms < self.next_check {
            return None;
        }
        self.next_check = now_ms + CHECK_MS;
        match self.last {
            Some(last) if last == position_ms => self.still += 1,
            Some(_) => {
                self.moved = true;
                self.still = 0;
            }
            None => {}
        }
        self.last = Some(position_ms);
        if self.still >= STALL_S && self.moved {
            self.armed = false;
            let again = self.fired_at.is_some_and(|t| now_ms.saturating_sub(t) < STILL_AGAIN_MS);
            self.fired_at = Some(now_ms);
            return Some(again);
        }
        None
    }

    /// A new load started (a zap): nothing counts until it plays
    pub fn reset(&mut self) {
        self.armed = false;
        self.was_playing = false;
        self.last = None;
        self.still = 0;
    }
}

/// A live stream buffering this long after it has played is stuck, not slow: DR's live playlists hold three 6 s
/// segments (18 s), so a player still waiting after this has most likely lost its place in the window
pub const BUFFERING_STALL_MS: u64 = 12_000;
/// A load that has not shown a picture after this long is stuck (a first picture takes about a second)
pub const LOAD_STALL_MS: u64 = 20_000;
/// A stream that has run this long without a stop has recovered: the fallback ladder starts over
/// (`live::player::Ladder::steady`)
pub const STEADY_MS: u64 = 60_000;

/// After every stream of a channel failed, the player tries the channel again by itself (as a stop and start by hand
/// would) after this long: `tries` automatic tries since it last played steadily, waiting longer each time
pub fn retry_after_ms(tries: u32) -> u64 {
    match tries {
        0 => 5_000,
        1 => 15_000,
        2 => 30_000,
        _ => 60_000,
    }
}

/// What the player shows, as the live guard reads it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// Loading, before the first picture of this load
    Loading,
    /// The picture runs
    Running,
    /// Paused by the user: nothing counts
    Paused,
    /// The player waits for data
    Buffering,
    /// The player says the stream ended (a live stream never ends: it lost the stream)
    Ended,
}

/// Why a live stream counts as stalled
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallKind {
    /// The position stood still while the player said it plays (`StillWatch`)
    Frozen,
    /// Buffering for BUFFERING_STALL_MS after it had played
    Buffering,
    /// No picture LOAD_STALL_MS after the load
    Loading,
    /// The player reported the end of a live stream
    Ended,
}

impl StallKind {
    pub fn name(self) -> &'static str {
        match self {
            StallKind::Frozen => "frozen",
            StallKind::Buffering => "buffering too long",
            StallKind::Loading => "no picture",
            StallKind::Ended => "stream ended",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// Load the stream again at the live edge; `again`: it also stalled within the last minute (STILL_AGAIN_MS), so the
    /// reload did not help and the next stream is due
    Stalled { kind: StallKind, again: bool },
    /// The load has played STEADY_MS without a stop (once per load)
    Steady,
}

/// Watches one live load for every way a picture stops that the players do not report as an error: a frozen
/// position, buffering that does not end, a load that never shows a picture, and the "end" of a live stream. Both
/// apps feed it once per turn and call `reset` at every load; after a stall it stays quiet until that reset. Pure,
/// with the clock passed in (ms, monotonic).
#[derive(Debug, Default)]
pub struct LiveGuard {
    still: StillWatch,
    loaded_at: Option<u64>,
    played: bool,
    buffering_since: Option<u64>,
    running_since: Option<u64>,
    steady_told: bool,
    fired: bool,
    last_stall: Option<u64>,
}

impl LiveGuard {
    /// Every turn. `position_ms`: the player's position (any clock; only whether it moves counts)
    pub fn tick(&mut self, now_ms: u64, picture: Picture, position_ms: u64) -> Option<Health> {
        if self.fired {
            return None;
        }
        let loaded_at = *self.loaded_at.get_or_insert(now_ms);
        let running = picture == Picture::Running;
        if running {
            self.played = true;
        } else {
            self.running_since = None;
        }
        if picture != Picture::Buffering {
            self.buffering_since = None;
        }
        let kind = match picture {
            Picture::Ended => Some(StallKind::Ended),
            Picture::Buffering if self.played => {
                let since = *self.buffering_since.get_or_insert(now_ms);
                (now_ms.saturating_sub(since) >= BUFFERING_STALL_MS).then_some(StallKind::Buffering)
            }
            Picture::Loading | Picture::Buffering if !self.played => {
                (now_ms.saturating_sub(loaded_at) >= LOAD_STALL_MS).then_some(StallKind::Loading)
            }
            _ => None,
        };
        let frozen = self.still.tick(now_ms, running, position_ms).is_some();
        if let Some(kind) = kind.or(frozen.then_some(StallKind::Frozen)) {
            self.fired = true;
            let again = self.last_stall.is_some_and(|t| now_ms.saturating_sub(t) < STILL_AGAIN_MS);
            self.last_stall = Some(now_ms);
            return Some(Health::Stalled { kind, again });
        }
        if running {
            let since = *self.running_since.get_or_insert(now_ms);
            if !self.steady_told && now_ms.saturating_sub(since) >= STEADY_MS {
                self.steady_told = true;
                return Some(Health::Steady);
            }
        }
        None
    }

    /// A new load of the same channel (a reload after a stall, the next stream): everything counts afresh, but a
    /// stall within the last minute is remembered (the next one is `again`)
    pub fn reset(&mut self) {
        *self = LiveGuard { last_stall: self.last_stall, ..LiveGuard::default() };
    }

    /// Another channel: nothing is remembered
    pub fn forget(&mut self) {
        *self = LiveGuard::default();
    }
}

/// The zap times and stalls seen (perf.ts `zaps` / `stalls`; the web app keeps them for its debug hook): the last
/// few, and a line for the log
#[derive(Debug, Default)]
pub struct PerfLog {
    pub zaps: Vec<(String, u64)>,
    pub stalls: Vec<(String, String)>,
}

const KEEP: usize = 50;

impl PerfLog {
    /// `noteZap`: the line for the log, "zap DR1: 1234 ms (n 5, median 1500)"
    pub fn note_zap(&mut self, channel: &str, ms: u64) -> String {
        self.zaps.push((channel.to_string(), ms));
        if self.zaps.len() > KEEP {
            self.zaps.remove(0);
        }
        let mut all: Vec<u64> = self.zaps.iter().map(|z| z.1).collect();
        all.sort_unstable();
        format!("zap {channel}: {ms} ms (n {}, median {})", all.len(), all[all.len() / 2])
    }

    /// `noteStall`: what was done about a picture that stood still
    pub fn note_stall(&mut self, channel: &str, action: &str) -> String {
        self.stalls.push((channel.to_string(), action.to_string()));
        if self.stalls.len() > KEEP {
            self.stalls.remove(0);
        }
        format!("stall {channel}: {action}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the watch every 250 ms with a position function until it fires or `until` ms pass
    fn run(w: &mut StillWatch, from: u64, until: u64, playing: bool, pos: impl Fn(u64) -> u64) -> Option<(u64, bool)> {
        let mut t = from;
        while t <= until {
            if let Some(again) = w.tick(t, playing, pos(t)) {
                return Some((t, again));
            }
            t += 250;
        }
        None
    }

    #[test]
    fn a_moving_picture_is_never_a_stall() {
        let mut w = StillWatch::default();
        assert_eq!(run(&mut w, 0, 60_000, true, |t| t), None);
    }

    #[test]
    fn a_picture_that_stops_after_moving_stalls_after_four_seconds() {
        let mut w = StillWatch::default();
        // Moves until 3000 ms, then stands still at 3000
        let fired = run(&mut w, 0, 20_000, true, |t| t.min(3000)).unwrap();
        assert!(!fired.1, "the first time");
        assert!((7000..=8500).contains(&fired.0), "fired at {}", fired.0);
    }

    #[test]
    fn loading_and_pauses_are_not_stalls() {
        let mut w = StillWatch::default();
        assert_eq!(run(&mut w, 0, 30_000, false, |_| 5), None, "not playing");
        // Playing again after a pause starts the count afresh
        run(&mut w, 30_000, 33_000, true, |t| t);
        assert_eq!(run(&mut w, 33_250, 60_000, false, |_| 5), None);
    }

    #[test]
    fn a_position_the_media_server_never_moves_is_not_a_stall() {
        let mut w = StillWatch::default();
        assert_eq!(run(&mut w, 0, 120_000, true, |_| 0), None);
        let mut w = StillWatch::default();
        assert_eq!(run(&mut w, 0, 120_000, true, |_| 77), None, "never moved since armed");
    }

    #[test]
    fn a_second_stall_within_a_minute_is_again_and_the_watch_waits_for_the_reload() {
        let mut w = StillWatch::default();
        let first = run(&mut w, 0, 30_000, true, |t| t.min(2000)).unwrap();
        assert!(!first.1);
        // Still "playing" and frozen after the stall: the watch stays quiet until it stops and runs again
        assert_eq!(run(&mut w, first.0 + 250, first.0 + 20_000, true, |_| 2000), None);
        // The reload: loading, then playing and moving, then frozen again
        let load = first.0 + 20_250;
        assert_eq!(w.tick(load, false, 0), None);
        let second = run(&mut w, load + 250, load + 30_000, true, |t| 5000 + (t - load).min(2000)).unwrap();
        assert!(second.1, "again: within a minute of the first");
        // A stall long after is a first one again
        let mut w2 = StillWatch::default();
        let a = run(&mut w2, 0, 30_000, true, |t| t.min(2000)).unwrap();
        w2.tick(a.0 + 100, false, 0);
        let later = a.0 + 120_000;
        let b = run(&mut w2, later, later + 30_000, true, |t| (t - later).min(2000)).unwrap();
        assert!(!b.1);
    }

    #[test]
    fn reset_forgets_the_count() {
        let mut w = StillWatch::default();
        run(&mut w, 0, 3500, true, |t| t.min(1000));
        w.reset();
        assert_eq!(w.tick(3750, true, 1000), None, "arming again takes a turn");
    }

    /// Feeds the guard every 250 ms from `from` to `until` with a picture and a position function; the first verdict
    fn guard(g: &mut LiveGuard, from: u64, until: u64, pic: impl Fn(u64) -> Picture, pos: impl Fn(u64) -> u64) -> Option<(u64, Health)> {
        let mut t = from;
        while t <= until {
            if let Some(h) = g.tick(t, pic(t), pos(t)) {
                return Some((t, h));
            }
            t += 250;
        }
        None
    }

    #[test]
    fn guard_a_healthy_stream_is_steady_once() {
        let mut g = LiveGuard::default();
        let (at, h) = guard(&mut g, 0, 200_000, |_| Picture::Running, |t| t).unwrap();
        assert_eq!(h, Health::Steady);
        assert!((STEADY_MS..STEADY_MS + 500).contains(&at));
        assert_eq!(guard(&mut g, at + 250, 400_000, |_| Picture::Running, |t| t), None, "told once");
    }

    #[test]
    fn guard_a_pause_or_buffering_restarts_the_steady_clock() {
        let mut g = LiveGuard::default();
        let pic = |t: u64| if (40_000..41_000).contains(&t) { Picture::Paused } else { Picture::Running };
        let (at, _) = guard(&mut g, 0, 200_000, pic, |t| t).unwrap();
        assert!(at >= 41_000 + STEADY_MS, "steady at {at}");
    }

    #[test]
    fn guard_frozen_picture_stalls_like_the_still_watch() {
        let mut g = LiveGuard::default();
        let (at, h) = guard(&mut g, 0, 30_000, |_| Picture::Running, |t| t.min(3000)).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Frozen, again: false });
        assert!((7000..=8500).contains(&at));
        // Quiet until the reload resets it
        assert_eq!(guard(&mut g, at + 250, at + 30_000, |_| Picture::Running, |_| 3000), None);
    }

    #[test]
    fn guard_buffering_after_playing_stalls_after_twelve_seconds() {
        let mut g = LiveGuard::default();
        let pic = |t: u64| if t < 5000 { Picture::Running } else { Picture::Buffering };
        let (at, h) = guard(&mut g, 0, 60_000, pic, |t| t.min(5000)).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Buffering, again: false });
        assert!((5000 + BUFFERING_STALL_MS..5000 + BUFFERING_STALL_MS + 500).contains(&at), "at {at}");
        // A short buffering is not a stall
        let mut g = LiveGuard::default();
        let pic = |t: u64| if (5000..15_000).contains(&t) { Picture::Buffering } else { Picture::Running };
        assert!(matches!(guard(&mut g, 0, 100_000, pic, |t| t), Some((_, Health::Steady))));
    }

    #[test]
    fn guard_a_load_without_a_picture_stalls_after_twenty_seconds() {
        let mut g = LiveGuard::default();
        let (at, h) = guard(&mut g, 1000, 60_000, |_| Picture::Loading, |_| 0).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Loading, again: false });
        assert!((1000 + LOAD_STALL_MS..1000 + LOAD_STALL_MS + 500).contains(&at));
        // Buffering before the first picture counts as loading, not as the 12 s buffering stall
        let mut g = LiveGuard::default();
        assert_eq!(guard(&mut g, 0, LOAD_STALL_MS - 250, |_| Picture::Buffering, |_| 0), None);
        // Paused by the user: nothing counts
        let mut g = LiveGuard::default();
        assert_eq!(guard(&mut g, 0, 120_000, |t| if t < 2000 { Picture::Running } else { Picture::Paused }, |t| t.min(2000)), None);
    }

    #[test]
    fn guard_the_end_of_a_live_stream_is_a_stall_and_a_second_within_a_minute_is_again() {
        let mut g = LiveGuard::default();
        let pic = |t: u64| if t < 10_000 { Picture::Running } else { Picture::Ended };
        let (at, h) = guard(&mut g, 0, 20_000, pic, |t| t).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Ended, again: false });
        g.reset();
        let (_, h) = guard(&mut g, at + 250, at + 30_000, |t| if t < at + 5000 { Picture::Running } else { Picture::Ended }, |t| t).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Ended, again: true });
        // Another channel forgets it
        g.forget();
        let (_, h) = guard(&mut g, at + 40_000, at + 60_000, |_| Picture::Ended, |_| 0).unwrap();
        assert_eq!(h, Health::Stalled { kind: StallKind::Ended, again: false });
    }

    #[test]
    fn retries_wait_longer_each_time_up_to_a_minute() {
        let waits: Vec<u64> = (0..6).map(retry_after_ms).collect();
        assert_eq!(waits, vec![5_000, 15_000, 30_000, 60_000, 60_000, 60_000]);
    }

    #[test]
    fn zaps_and_stalls_are_logged_with_a_median() {
        let mut p = PerfLog::default();
        assert_eq!(p.note_zap("DR1", 1200), "zap DR1: 1200 ms (n 1, median 1200)");
        p.note_zap("DR2", 800);
        assert_eq!(p.note_zap("DR1", 2000), "zap DR1: 2000 ms (n 3, median 1200)");
        assert_eq!(p.note_stall("DR1", "reload"), "stall DR1: reload");
        for i in 0..60 {
            p.note_zap("DR1", i);
        }
        assert_eq!(p.zaps.len(), KEEP);
    }
}
