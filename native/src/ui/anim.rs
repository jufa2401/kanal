//! Animated values (the web app's CSS transitions): a value moves to its target over a duration, eased.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Anim {
    from: f32,
    to: f32,
    start: Instant,
    dur: Duration,
}

/// CSS "ease"-like: quick start, soft landing
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

impl Anim {
    pub fn new(v: f32) -> Anim {
        Anim { from: v, to: v, start: Instant::now(), dur: Duration::ZERO }
    }

    pub fn value_at(&self, now: Instant) -> f32 {
        if self.dur.is_zero() {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.dur.as_secs_f32();
        self.from + (self.to - self.from) * ease(t)
    }

    pub fn value(&self) -> f32 {
        self.value_at(Instant::now())
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Move to `to` over dur, from where it is now
    pub fn set(&mut self, to: f32, dur: Duration) {
        if to == self.to {
            return;
        }
        let now = Instant::now();
        self.from = self.value_at(now);
        self.to = to;
        self.start = now;
        self.dur = dur;
    }

    /// Jump to v
    pub fn jump(&mut self, v: f32) {
        self.from = v;
        self.to = v;
        self.dur = Duration::ZERO;
    }

    pub fn moving(&self) -> bool {
        !self.dur.is_zero() && self.start.elapsed() < self.dur
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_and_lands() {
        let mut a = Anim::new(0.0);
        a.set(100.0, Duration::from_millis(100));
        let start = a.start;
        assert_eq!(a.value_at(start), 0.0);
        let mid = a.value_at(start + Duration::from_millis(50));
        assert!(mid > 50.0 && mid < 100.0);
        assert_eq!(a.value_at(start + Duration::from_millis(200)), 100.0);
        a.jump(5.0);
        assert_eq!(a.value(), 5.0);
        assert!(!a.moving());
    }
}
