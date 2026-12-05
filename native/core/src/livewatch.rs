//! Watching a live picture (src/player/video.ts `watchStill`, src/core/perf.ts `noteZap` / `noteStall`, live-player.ts
//! `STALL_S`, `stalled`): the TV's player does not always resume after a gap in a stream and the sound stops too, so a
//! picture whose position has not moved for STALL_S seconds is loaded again at the live edge; a second stall within a
//! minute (the reload did not help) goes on to the channel's next stream. Pure, with the clock passed in. The position
//! is the media server's `currentTime` for the load (it is reported for live too).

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
