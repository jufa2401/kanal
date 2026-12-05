//! Scrubbing in an on-demand title (both apps; `docs/scrubbing.md` has the design and the options turned down).
//! Left/Right do not seek: they move a target marker along the bar while the picture holds still, steps grow
//! while the presses keep coming (10 s, then 30 s, 1 min, 2 min, never more than a 30th of the title), and the
//! preview (`thumbs`) shows the keyframe at the target. ONE seek goes to the player when the presses rest
//! (`REST_MS`) or on OK, and then the title plays, also when it was paused before. Back puts everything back as it
//! was (no seek; playing again if it played). Pure: the caller feeds in the clock and the player's position.

use crate::vod::clock;

/// Presses resting this long: the seek goes (ms)
pub const REST_MS: u64 = 1000;
/// Presses closer than this are one streak (a held key repeats every ~80 ms, quick taps come every ~250 ms)
pub const STREAK_MS: u64 = 500;
/// The step (seconds) from this far into a streak (ms)
pub const STEPS: [(u64, f64); 4] = [(0, 10.0), (1500, 30.0), (3000, 60.0), (5000, 120.0)];
/// Never a step bigger than this share of the title (a 10-minute clip goes in 20 s steps at most), nor under 10 s
pub const MAX_SHARE: f64 = 1.0 / 30.0;

/// The step for a press this far into its streak, for a title this long (seconds; 0 = unknown, no cap)
pub fn step_for(streak_ms: u64, duration: f64) -> f64 {
    let step = STEPS.iter().rev().find(|(from, _)| streak_ms >= *from).map_or(STEPS[0].1, |s| s.1);
    if duration > 0.0 {
        let cap = ((duration * MAX_SHARE) / 10.0).floor() * 10.0;
        step.min(cap.max(STEPS[0].1))
    } else {
        step
    }
}

/// "+1:30" / "-0:30": how far the target is from where the picture stands
pub fn delta_label(seconds: f64) -> String {
    let sign = if seconds < 0.0 { "-" } else { "+" };
    format!("{sign}{}", clock(seconds.abs().round()))
}

/// How a scrub ended
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct End {
    /// Seconds: where to seek (`commit`), or where the picture stands (`cancel`: no seek needed)
    pub at: f64,
    /// The title played when the scrub began (`cancel` plays it again only then)
    pub was_playing: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Run {
    origin: f64,
    target: f64,
    duration: f64,
    was_playing: bool,
    dir: i32,
    streak_from: u64,
    last_ms: u64,
    step: f64,
}

/// The scrub of one player: idle, or a target moving with the presses
#[derive(Debug, Default)]
pub struct Scrubber {
    run: Option<Run>,
}

impl Scrubber {
    pub fn new() -> Scrubber {
        Scrubber::default()
    }

    pub fn active(&self) -> bool {
        self.run.is_some()
    }

    /// The target (seconds) while scrubbing
    pub fn target(&self) -> Option<f64> {
        self.run.as_ref().map(|r| r.target)
    }

    /// Where the picture stood when the scrub began (seconds)
    pub fn origin(&self) -> Option<f64> {
        self.run.as_ref().map(|r| r.origin)
    }

    /// The target as a share of the title (0..1) for the marker; 0 when the duration is unknown
    pub fn share(&self) -> Option<f32> {
        self.run.as_ref().map(|r| if r.duration > 0.0 { (r.target / r.duration).clamp(0.0, 1.0) as f32 } else { 0.0 })
    }

    /// "+1:30" while scrubbing
    pub fn delta(&self) -> Option<String> {
        self.run.as_ref().map(|r| delta_label(r.target - r.origin))
    }

    /// A Left (-1) or Right (+1) press: the new target (seconds). The first press of a scrub takes `current` (the
    /// player's position, seconds), `duration` (0 = unknown) and `playing` (whether the title moves now: the caller
    /// holds the picture while scrubbing and the scrub's end says whether to play again).
    pub fn press(&mut self, now_ms: u64, dir: i32, current: f64, duration: f64, playing: bool) -> f64 {
        let dir = if dir < 0 { -1 } else { 1 };
        let run = self.run.get_or_insert_with(|| {
            let origin = if current.is_finite() { current.max(0.0) } else { 0.0 };
            Run { origin, target: origin, duration: duration.max(0.0), was_playing: playing, dir, streak_from: now_ms, last_ms: now_ms, step: 0.0 }
        });
        // A pause or a turn starts a new streak (small steps again)
        if now_ms.saturating_sub(run.last_ms) >= STREAK_MS || dir != run.dir {
            run.streak_from = now_ms;
        }
        run.dir = dir;
        run.last_ms = now_ms;
        run.step = step_for(now_ms.saturating_sub(run.streak_from), run.duration);
        let want = run.target + dir as f64 * run.step;
        let top = if run.duration > 0.0 { (run.duration - 1.0).max(0.0) } else { f64::MAX };
        run.target = want.clamp(0.0, top);
        run.target
    }

    /// The last step (seconds; 0 before the first press)
    pub fn step(&self) -> f64 {
        self.run.as_ref().map_or(0.0, |r| r.step)
    }

    /// Where the next presses would go (for the preview to fetch ahead): `n` steps on in the scrub's direction
    pub fn ahead(&self, n: usize) -> Vec<f64> {
        let Some(r) = &self.run else { return Vec::new() };
        let top = if r.duration > 0.0 { (r.duration - 1.0).max(0.0) } else { f64::MAX };
        (1..=n).map(|k| (r.target + r.dir as f64 * r.step.max(STEPS[0].1) * k as f64).clamp(0.0, top)).collect()
    }

    /// The presses have rested `REST_MS`: time to `commit`
    pub fn due(&self, now_ms: u64) -> bool {
        self.run.as_ref().is_some_and(|r| now_ms.saturating_sub(r.last_ms) >= REST_MS)
    }

    /// When the presses rest long enough (ms, the caller's clock), for its timer
    pub fn due_at(&self) -> Option<u64> {
        self.run.as_ref().map(|r| r.last_ms + REST_MS)
    }

    /// Rest or OK: the scrub ends at the target (the caller seeks there and plays)
    pub fn commit(&mut self) -> Option<End> {
        self.run.take().map(|r| End { at: r.target, was_playing: r.was_playing })
    }

    /// Back: the scrub ends where it began (no seek; the caller plays again if it played)
    pub fn cancel(&mut self) -> Option<End> {
        self.run.take().map(|r| End { at: r.origin, was_playing: r.was_playing })
    }

    /// A new title, a reload: forget the scrub without ending it
    pub fn reset(&mut self) {
        self.run = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn steps_grow_with_the_streak_and_stay_within_the_title() {
        assert_eq!(step_for(0, 3600.0), 10.0);
        assert_eq!(step_for(1499, 3600.0), 10.0);
        assert_eq!(step_for(1500, 3600.0), 30.0);
        assert_eq!(step_for(3000, 3600.0), 60.0);
        assert_eq!(step_for(5000, 3600.0), 120.0);
        assert_eq!(step_for(60_000, 3600.0), 120.0);
        // A 10-minute clip: 20 s at most; a 2-minute one: 10 s; unknown length: no cap
        assert_eq!(step_for(5000, 600.0), 20.0);
        assert_eq!(step_for(5000, 120.0), 10.0);
        assert_eq!(step_for(5000, 0.0), 120.0);
    }

    #[test]
    fn taps_move_the_target_not_the_player_and_rest_commits() {
        let mut s = Scrubber::new();
        assert!(!s.active() && s.target().is_none() && !s.due(0));
        assert_eq!(s.press(1000, 1, 600.0, 3600.0, true), 610.0);
        assert_eq!(s.press(1300, 1, 999.0, 3600.0, true), 620.0, "the target moves on from itself, not from the player");
        assert_eq!(s.origin(), Some(600.0));
        assert_eq!(s.delta().as_deref(), Some("+0:20"));
        assert!(!s.due(2299));
        assert!(s.due(2300));
        assert_eq!(s.due_at(), Some(2300));
        assert_eq!(s.commit(), Some(End { at: 620.0, was_playing: true }));
        assert!(!s.active());
        assert_eq!(s.commit(), None);
    }

    #[test]
    fn a_held_key_accelerates_and_a_turn_starts_small_again() {
        let mut s = Scrubber::new();
        let mut t = 0;
        let mut at = 0.0;
        // Held right for 6 s at the repeat filter's 80 ms
        while t <= 6000 {
            at = s.press(t, 1, 100.0, 7200.0, false);
            t += 80;
        }
        // 19 presses of 10 s, 19 of 30, 25 of 60, 13 of 120 (the streak's clock decides)
        assert_eq!(at, 100.0 + 19.0 * 10.0 + 19.0 * 30.0 + 25.0 * 60.0 + 13.0 * 120.0);
        assert_eq!(s.step(), 120.0);
        // Turning: 10 s again
        assert_eq!(s.press(t, -1, 0.0, 7200.0, false), at - 10.0);
        // A pause of half a second: 10 s again too
        let back = s.press(t + 80, -1, 0.0, 7200.0, false);
        let _ = s.press(t + 3000, -1, 0.0, 7200.0, false);
        assert_eq!(s.step(), 10.0);
        assert_eq!(s.target(), Some(back - 10.0));
    }

    #[test]
    fn back_returns_to_the_start_and_says_whether_it_played() {
        let mut s = Scrubber::new();
        s.press(0, -1, 42.0, 3600.0, false);
        assert_eq!(s.target(), Some(32.0));
        assert_eq!(s.cancel(), Some(End { at: 42.0, was_playing: false }));
        assert!(!s.active());
        s.press(0, 1, 42.0, 3600.0, true);
        s.reset();
        assert_eq!(s.cancel(), None);
    }

    #[test]
    fn the_target_stays_inside_the_title() {
        let mut s = Scrubber::new();
        assert_eq!(s.press(0, -1, 4.0, 3600.0, true), 0.0);
        assert_eq!(s.share(), Some(0.0));
        s.reset();
        assert_eq!(s.press(0, 1, 3595.0, 3600.0, true), 3599.0);
        assert!((s.share().unwrap() - 3599.0 / 3600.0).abs() < 1e-6);
        assert_eq!(s.ahead(2), vec![3599.0, 3599.0]);
        s.reset();
        // Unknown duration: no top, marker at 0
        assert_eq!(s.press(0, 1, 5000.0, 0.0, true), 5010.0);
        assert_eq!(s.share(), Some(0.0));
        assert_eq!(s.ahead(2), vec![5020.0, 5030.0]);
        s.reset();
        // A nonsense position starts at 0
        assert_eq!(s.press(0, 1, f64::NAN, 100.0, true), 10.0);
    }

    #[test]
    fn labels() {
        assert_eq!(delta_label(90.0), "+1:30");
        assert_eq!(delta_label(-30.0), "-0:30");
        assert_eq!(delta_label(0.0), "+0:00");
        assert_eq!(delta_label(3725.4), "+1:02:05");
    }

    proptest! {
        #[test]
        fn any_presses_keep_the_target_in_range(
            presses in proptest::collection::vec((0u64..2000, prop::bool::ANY), 1..60),
            current in -100.0f64..10_000.0,
            duration in 0.0f64..10_000.0,
        ) {
            let mut s = Scrubber::new();
            let mut now = 0;
            for (gap, right) in presses {
                now += gap;
                let t = s.press(now, if right { 1 } else { -1 }, current, duration, true);
                prop_assert!(t >= 0.0);
                if duration > 0.0 {
                    prop_assert!(t <= (duration - 1.0).max(0.0));
                }
                prop_assert!(s.step() >= 10.0 && s.step() <= 120.0);
                for a in s.ahead(2) {
                    prop_assert!(a >= 0.0);
                }
            }
            let end = s.commit().unwrap();
            prop_assert!(end.at >= 0.0);
        }
    }
}
