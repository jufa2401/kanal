//! "Spring intro over" / "Spring resumé over" and the moment the end credits start, from DR's time codes
//! (`Playback::intro`, `summary`, `credits`). Pure: the players feed in the position and whether their controls show,
//! and draw what comes out.
//!
//! As in DR's web app, the button shows for the first `HIDE_AFTER_S` seconds of the segment, then hides; it comes back
//! while the player's controls show and the picture is still in the segment. Entering by a seek counts as entering.

use crate::api::playback::Playback;

/// How long the button shows by itself after the segment begins (DR's config `playback.skipButtonHideThreshold`: 10;
/// a constant here rather than a fetch of that config)
pub const HIDE_AFTER_S: f64 = 10.0;
/// A segment shorter than this is not worth a button (and is most likely a stray time code)
pub const MIN_SEGMENT_S: f64 = 2.0;
/// A jump in the position bigger than this (either way) is a seek, not the clock's carrying on or a late report
const JUMP_S: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipKind {
    Intro,
    /// The summary of earlier episodes ("previously on")
    Summary,
}

impl SkipKind {
    pub fn label(self) -> &'static str {
        match self {
            SkipKind::Intro => "Spring intro over",
            SkipKind::Summary => "Spring resumé over",
        }
    }
}

/// A segment the picture is in, and where skipping it lands (seconds)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub kind: SkipKind,
    pub start: f64,
    pub target: f64,
}

/// The skip on offer now: `shown` is whether the button shows (a dedicated key may skip while it is hidden)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offer {
    pub kind: SkipKind,
    pub target: f64,
    pub shown: bool,
}

impl Offer {
    pub fn label(&self) -> &'static str {
        self.kind.label()
    }
}

/// A time code worth a button: long enough, and ending before the title does (`duration` 0: unknown, not checked)
fn usable((start, end): (f64, f64), duration: f64) -> bool {
    end - start >= MIN_SEGMENT_S && (duration <= 0.0 || end < duration)
}

/// The segment `position` (seconds) is in: the summary first (it comes before the intro when a title has both)
pub fn segment_at(pb: &Playback, position: f64, duration: f64) -> Option<Segment> {
    [(SkipKind::Summary, pb.summary), (SkipKind::Intro, pb.intro)].into_iter().find_map(|(kind, span)| {
        let (start, end) = span.filter(|s| usable(*s, duration))?;
        (position >= start && position < end).then_some(Segment { kind, start, target: end })
    })
}

/// Whether the end credits have begun at `position`: the moment to offer the next episode. A credits time code at the
/// very start or past the end is not believed.
pub fn in_credits(pb: &Playback, position: f64, duration: f64) -> bool {
    pb.credits.is_some_and(|(start, _)| start > 0.0 && (duration <= 0.0 || start < duration) && position >= start)
}

/// Follows the position through the segments: when the button shows, and a segment once skipped stays quiet until
/// the picture has left it (a seek lands on a keyframe, maybe a few seconds before the end it was asked for)
#[derive(Debug, Default)]
pub struct SkipWatch {
    /// The segment the picture is in (its start) and the position it entered at
    entered: Option<(SkipKind, f64, f64)>,
    /// The segment skipped (its start), quiet until left
    skipped: Option<(SkipKind, f64)>,
    last: Option<f64>,
}

impl SkipWatch {
    /// Every update: the title's time codes (None until known), the position and duration (seconds), and whether the
    /// player's controls show
    pub fn update(&mut self, pb: Option<&Playback>, position: f64, duration: f64, controls: bool) -> Option<Offer> {
        let jumped = self.last.is_some_and(|last| (position - last).abs() > JUMP_S);
        self.last = Some(position);
        let Some(seg) = pb.and_then(|pb| segment_at(pb, position, duration)) else {
            self.entered = None;
            self.skipped = None;
            return None;
        };
        let id = (seg.kind, seg.start);
        if self.skipped.is_some_and(|s| s != id) {
            self.skipped = None;
        }
        if self.skipped.is_some() {
            return None;
        }
        // A new segment, or a seek within it: the button's time starts over
        let entry = match self.entered {
            Some((k, s, at)) if (k, s) == id && !jumped => at,
            _ => position,
        };
        self.entered = Some((seg.kind, seg.start, entry));
        Some(Offer { kind: seg.kind, target: seg.target, shown: controls || position - entry < HIDE_AFTER_S })
    }

    /// The user skipped: the segment at the last position stays quiet until the picture leaves it
    pub fn skipped(&mut self) {
        if let Some((k, s, _)) = self.entered.take() {
            self.skipped = Some((k, s));
        }
    }

    /// Another title
    pub fn reset(&mut self) {
        *self = SkipWatch::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pb(summary: Option<(f64, f64)>, intro: Option<(f64, f64)>, credits: Option<(f64, f64)>) -> Playback {
        Playback { summary, intro, credits, ..Default::default() }
    }

    #[test]
    fn the_segment_the_position_is_in() {
        let p = pb(Some((0.0, 41.5)), Some((42.0, 90.5)), None);
        assert_eq!(segment_at(&p, 0.0, 2400.0), Some(Segment { kind: SkipKind::Summary, start: 0.0, target: 41.5 }));
        assert_eq!(segment_at(&p, 41.4, 2400.0).map(|s| s.kind), Some(SkipKind::Summary));
        // The end is not inside: between the two, nothing
        assert_eq!(segment_at(&p, 41.5, 2400.0), None);
        assert_eq!(segment_at(&p, 42.0, 2400.0), Some(Segment { kind: SkipKind::Intro, start: 42.0, target: 90.5 }));
        assert_eq!(segment_at(&p, 90.5, 2400.0), None);
        assert_eq!(segment_at(&p, 600.0, 2400.0), None);
        // Overlapping codes: the summary wins
        let both = pb(Some((10.0, 30.0)), Some((20.0, 60.0)), None);
        assert_eq!(segment_at(&both, 25.0, 0.0).map(|s| s.kind), Some(SkipKind::Summary));
        assert_eq!(segment_at(&both, 30.0, 0.0).map(|s| s.kind), Some(SkipKind::Intro));
        // No time codes
        assert_eq!(segment_at(&Playback::default(), 5.0, 100.0), None);
    }

    #[test]
    fn short_segments_and_ones_ending_at_the_end_are_not_offered() {
        assert_eq!(segment_at(&pb(None, Some((10.0, 11.9)), None), 10.5, 2400.0), None);
        assert!(segment_at(&pb(None, Some((10.0, 12.0)), None), 10.5, 2400.0).is_some());
        // Skipping would land at or after the end
        assert_eq!(segment_at(&pb(None, Some((100.0, 200.0)), None), 150.0, 200.0), None);
        assert_eq!(segment_at(&pb(None, Some((100.0, 250.0)), None), 150.0, 200.0), None);
        assert!(segment_at(&pb(None, Some((100.0, 199.0)), None), 150.0, 200.0).is_some());
        // Duration not known yet: only the length counts
        assert!(segment_at(&pb(None, Some((100.0, 250.0)), None), 150.0, 0.0).is_some());
    }

    #[test]
    fn labels_are_danish() {
        assert_eq!(SkipKind::Intro.label(), "Spring intro over");
        assert_eq!(SkipKind::Summary.label(), "Spring resumé over");
    }

    #[test]
    fn the_button_shows_for_ten_seconds_then_with_the_controls() {
        let p = pb(None, Some((60.0, 120.0)), None);
        let mut w = SkipWatch::default();
        // Before the intro: nothing
        assert_eq!(w.update(Some(&p), 59.0, 2400.0, false), None);
        // In: shown, skipping lands at its end
        assert_eq!(w.update(Some(&p), 60.2, 2400.0, false), Some(Offer { kind: SkipKind::Intro, target: 120.0, shown: true }));
        let mut t = 60.2;
        while t < 70.0 {
            t += 0.5;
            let o = w.update(Some(&p), t, 2400.0, false).unwrap();
            assert_eq!(o.shown, t - 60.2 < HIDE_AFTER_S, "at {t}");
        }
        // Hidden, still on offer (a dedicated key may skip)
        for t in 71..80 {
            w.update(Some(&p), t as f64, 2400.0, false);
        }
        let o = w.update(Some(&p), 80.0, 2400.0, false).unwrap();
        assert!(!o.shown);
        assert_eq!(o.target, 120.0);
        // The controls show: so does the button; they hide: it hides again
        assert!(w.update(Some(&p), 80.5, 2400.0, true).unwrap().shown);
        assert!(!w.update(Some(&p), 81.0, 2400.0, false).unwrap().shown);
        // Past the intro: nothing
        for t in 82..120 {
            assert!(w.update(Some(&p), t as f64, 2400.0, false).is_some());
        }
        assert_eq!(w.update(Some(&p), 120.0, 2400.0, true), None);
    }

    #[test]
    fn a_seek_into_or_within_the_segment_counts_as_entering() {
        let p = pb(None, Some((60.0, 120.0)), None);
        let mut w = SkipWatch::default();
        assert_eq!(w.update(Some(&p), 10.0, 2400.0, false), None);
        // Seek from 10 s to 100 s: entered there, shown for ten seconds from there
        assert!(w.update(Some(&p), 100.0, 2400.0, false).unwrap().shown);
        for t in 101..=109 {
            assert!(w.update(Some(&p), t as f64, 2400.0, false).unwrap().shown);
        }
        assert!(!w.update(Some(&p), 110.5, 2400.0, false).unwrap().shown);
        // Back within the intro (a jump): again
        assert!(w.update(Some(&p), 70.0, 2400.0, false).unwrap().shown);
        // A report a little behind the clock's guess is not a seek
        let mut w = SkipWatch::default();
        for t in 60..=73 {
            w.update(Some(&p), t as f64, 2400.0, false);
        }
        assert!(!w.update(Some(&p), 71.2, 2400.0, false).unwrap().shown, "1.8 s back is the clock, not a seek");
        assert!(!w.update(Some(&p), 74.0, 2400.0, false).unwrap().shown);
    }

    #[test]
    fn the_summary_then_the_intro_each_get_their_ten_seconds() {
        let p = pb(Some((0.0, 40.0)), Some((40.0, 90.0)), None);
        let mut w = SkipWatch::default();
        assert_eq!(w.update(Some(&p), 0.0, 2400.0, false).map(|o| (o.kind, o.shown)), Some((SkipKind::Summary, true)));
        for t in 1..40 {
            w.update(Some(&p), t as f64, 2400.0, false);
        }
        assert!(!w.update(Some(&p), 39.5, 2400.0, false).unwrap().shown);
        assert_eq!(w.update(Some(&p), 40.0, 2400.0, false), Some(Offer { kind: SkipKind::Intro, target: 90.0, shown: true }));
    }

    #[test]
    fn a_skipped_segment_stays_quiet_until_left() {
        let p = pb(None, Some((60.0, 120.0)), None);
        let mut w = SkipWatch::default();
        assert!(w.update(Some(&p), 61.0, 2400.0, false).is_some());
        w.skipped();
        // The seek landed on a keyframe a little early: no button
        assert_eq!(w.update(Some(&p), 117.0, 2400.0, true), None);
        assert_eq!(w.update(Some(&p), 119.0, 2400.0, true), None);
        assert_eq!(w.update(Some(&p), 121.0, 2400.0, true), None);
        // Back into it later: offered again
        assert!(w.update(Some(&p), 65.0, 2400.0, false).unwrap().shown);
        // Skipping the summary does not quiet the intro after it
        let p = pb(Some((0.0, 40.0)), Some((40.0, 90.0)), None);
        let mut w = SkipWatch::default();
        w.update(Some(&p), 5.0, 2400.0, false);
        w.skipped();
        assert_eq!(w.update(Some(&p), 38.0, 2400.0, false), None);
        assert_eq!(w.update(Some(&p), 40.0, 2400.0, false).map(|o| o.kind), Some(SkipKind::Intro));
    }

    #[test]
    fn no_time_codes_or_another_title() {
        let mut w = SkipWatch::default();
        assert_eq!(w.update(None, 61.0, 2400.0, true), None);
        let p = pb(None, Some((60.0, 120.0)), None);
        for t in 60..75 {
            w.update(Some(&p), t as f64, 2400.0, false);
        }
        assert!(!w.update(Some(&p), 75.0, 2400.0, false).unwrap().shown);
        // The next title starts in its intro: a fresh ten seconds, even at the same position
        w.reset();
        assert!(w.update(Some(&p), 75.0, 2400.0, false).unwrap().shown);
    }

    #[test]
    fn the_credits_begin_at_their_time_code() {
        let p = pb(None, None, Some((2300.0, 2400.0)));
        assert!(!in_credits(&p, 2299.9, 2400.0));
        assert!(in_credits(&p, 2300.0, 2400.0));
        assert!(in_credits(&p, 2399.0, 0.0));
        // None, at the very start, or past the end: not believed
        assert!(!in_credits(&Playback::default(), 2350.0, 2400.0));
        assert!(!in_credits(&pb(None, None, Some((0.0, 30.0))), 10.0, 2400.0));
        assert!(!in_credits(&pb(None, None, Some((2500.0, 2600.0))), 2450.0, 2400.0));
    }
}
