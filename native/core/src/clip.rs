//! Preview clips: DR's short clip of a title (`Item::preview`, `customFields.ShortVideoUrl`: an HLS master of about
//! 8 s on roughly one title in five) played muted and looping in place of its picture, once the focus has rested on a
//! hero tile or a detail page is open. This is when it starts and stops; the app plays it on its one video player.
//!
//! - It starts only after the focus has rested `REST_MS` on the same clip, so running over a row of banners starts
//!   nothing on the way.
//! - It stops as soon as the focus moves to something else, the screen is left, or the video is not free any more
//!   (`free`: Indstillinger › Forhåndsvisninger is on, the screen has the focus, and no other video plays: the real
//!   player and the live player always win, and a clip never takes over a stream something else started).
//! - A clip that failed is not tried again until the focus has moved away.
//! - The picture stays on until the clip's first frame is on screen, then fades out over `FADE_MS` to show it.
//!
//! The desktop app plays it (`desktop/src/screens/clip.rs`) and so does the TV (`native/src/views/clip.rs`); see
//! `native/docs/vod.md` ("Preview clips").

use crate::api::catalog::Item;

/// How long the focus rests on a title before its clip starts
pub const REST_MS: u64 = 1800;
/// How long the picture takes to fade out once the clip shows
pub const FADE_MS: u64 = 500;

/// What the player is told
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipCmd {
    /// Play this clip muted (anew: another one may be playing)
    Start(String),
    Stop,
}

/// The clip of `item` when previews are on (`on`: `Settings::previews`), else None
pub fn of(item: &Item, on: bool) -> Option<&str> {
    (on && !item.preview.is_empty()).then_some(item.preview.as_str())
}

/// One screen's clip: what the focus rests on, since when, and what plays
#[derive(Debug, Default)]
pub struct ClipRest {
    /// The clip of what the focus rests on and when it came there (the app's monotonic ms)
    want: Option<(String, u64)>,
    playing: Option<String>,
    /// When the playing clip's picture first showed (the picture fades out from here)
    shown_at: Option<u64>,
    /// A clip that would not play: not asked again while the focus stays on it
    failed: Option<String>,
}

impl ClipRest {
    /// Every update: `clip` is the clip of what the focus rests on now (None or '' for none), `free` whether a clip
    /// may play now (see the module's text). Returns what the player must do, if anything.
    pub fn update(&mut self, clip: Option<&str>, free: bool, now: u64) -> Option<ClipCmd> {
        // Not free (the menu has the focus, something else plays): as if the focus rested on nothing, so the wait
        // starts over when it comes back
        let clip = clip.filter(|c| free && !c.is_empty());
        if self.want.as_ref().map(|w| w.0.as_str()) != clip {
            self.want = clip.map(|c| (c.to_string(), now));
            if self.failed.as_deref() != clip {
                self.failed = None;
            }
        }
        let due = self.want.as_ref().filter(|(c, since)| now >= since + REST_MS && self.failed.as_ref() != Some(c)).map(|(c, _)| c.clone());
        match (&self.playing, due) {
            (Some(p), Some(d)) if *p == d => None,
            (_, Some(d)) => {
                self.playing = Some(d.clone());
                self.shown_at = None;
                Some(ClipCmd::Start(d))
            }
            (Some(_), None) => {
                self.playing = None;
                self.shown_at = None;
                Some(ClipCmd::Stop)
            }
            (None, None) => None,
        }
    }

    /// The clip playing (asked to play) now
    pub fn playing(&self) -> Option<&str> {
        self.playing.as_deref()
    }

    /// The player shows the clip's picture: the fade starts (once)
    pub fn shown(&mut self, now: u64) {
        if self.playing.is_some() && self.shown_at.is_none() {
            self.shown_at = Some(now);
        }
    }

    /// Whether the clip's picture is on screen (the picture over it is fading or gone)
    pub fn is_shown(&self) -> bool {
        self.shown_at.is_some()
    }

    /// The playing clip failed: stopped, and not asked again until the focus moves. Returns Stop when one played.
    pub fn failed(&mut self) -> Option<ClipCmd> {
        let p = self.playing.take()?;
        self.failed = Some(p);
        self.shown_at = None;
        Some(ClipCmd::Stop)
    }

    /// The screen is left (another one on top, the section changed): everything forgotten; true when a clip was
    /// playing (the caller stops it)
    pub fn leave(&mut self) -> bool {
        self.want = None;
        self.failed = None;
        self.shown_at = None;
        self.playing.take().is_some()
    }

    /// How opaque the picture over the clip is: 1 until its first frame shows, then down to 0 over `FADE_MS`
    pub fn picture_alpha(&self, now: u64) -> f32 {
        match self.shown_at {
            Some(at) => 1.0 - (now.saturating_sub(at) as f32 / FADE_MS as f32).clamp(0.0, 1.0),
            None => 1.0,
        }
    }

    /// How soon something changes by itself (the rest is over, the fade moves on); None: not before the next key
    pub fn wake_in(&self, now: u64) -> Option<u64> {
        if let Some(at) = self.shown_at
            && now < at + FADE_MS
        {
            return Some(16);
        }
        if self.playing.is_some() {
            // The player's state (its first frame, the end to loop from, a failure) is polled
            return Some(if self.shown_at.is_some() { 250 } else { 50 });
        }
        let (c, since) = self.want.as_ref()?;
        (self.failed.as_ref() != Some(c)).then(|| (since + REST_MS).saturating_sub(now).max(16))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "https://cdn.example.invalid/a/master.m3u8";
    const B: &str = "https://cdn.example.invalid/b/master.m3u8";

    #[test]
    fn only_items_with_a_clip_and_only_when_the_setting_is_on() {
        let item = Item { preview: A.into(), ..Default::default() };
        assert_eq!(of(&item, true), Some(A));
        assert_eq!(of(&item, false), None);
        assert_eq!(of(&Item::default(), true), None);
    }

    #[test]
    fn a_clip_starts_once_the_focus_has_rested() {
        let mut r = ClipRest::default();
        assert_eq!(r.update(Some(A), true, 1000), None);
        assert_eq!(r.wake_in(1000), Some(REST_MS));
        assert_eq!(r.update(Some(A), true, 1000 + REST_MS - 1), None);
        assert_eq!(r.update(Some(A), true, 1000 + REST_MS), Some(ClipCmd::Start(A.into())));
        assert_eq!(r.playing(), Some(A));
        // Asked once
        assert_eq!(r.update(Some(A), true, 1000 + REST_MS + 500), None);
    }

    #[test]
    fn running_over_the_banners_starts_nothing() {
        let mut r = ClipRest::default();
        let mut t = 0;
        for c in [A, B, A, B, A] {
            assert_eq!(r.update(Some(c), true, t), None, "at {t}");
            t += REST_MS / 2;
        }
        // Nothing has a clip: nothing to wait for
        assert_eq!(r.update(None, true, t), None);
        assert_eq!(r.wake_in(t), None);
    }

    #[test]
    fn moving_on_stops_the_clip_and_the_next_one_waits_its_own_rest() {
        let mut r = ClipRest::default();
        r.update(Some(A), true, 0);
        assert_eq!(r.update(Some(A), true, REST_MS), Some(ClipCmd::Start(A.into())));
        r.shown(REST_MS + 100);
        assert_eq!(r.update(Some(B), true, 5000), Some(ClipCmd::Stop));
        assert!(!r.is_shown());
        assert_eq!(r.picture_alpha(5000), 1.0, "the picture is back at once");
        assert_eq!(r.update(Some(B), true, 5000 + REST_MS), Some(ClipCmd::Start(B.into())));
        // To a title without one
        assert_eq!(r.update(None, true, 9000), Some(ClipCmd::Stop));
        assert_eq!(r.playing(), None);
    }

    #[test]
    fn never_while_the_video_is_not_free() {
        let mut r = ClipRest::default();
        r.update(Some(A), false, 0);
        assert_eq!(r.update(Some(A), false, 10 * REST_MS), None, "the player or the live player has the video");
        // Free again: a rest of its own first
        assert_eq!(r.update(Some(A), true, 10 * REST_MS), None);
        assert_eq!(r.update(Some(A), true, 11 * REST_MS), Some(ClipCmd::Start(A.into())));
        // Something else takes the video (the menu gets the focus, the setting goes off): it stops
        assert_eq!(r.update(Some(A), false, 12 * REST_MS), Some(ClipCmd::Stop));
    }

    #[test]
    fn the_picture_fades_out_once_the_clip_shows() {
        let mut r = ClipRest::default();
        r.shown(0);
        assert!(!r.is_shown(), "nothing plays: nothing to show");
        r.update(Some(A), true, 0);
        r.update(Some(A), true, REST_MS);
        assert_eq!(r.picture_alpha(REST_MS + 1000), 1.0, "still loading");
        assert_eq!(r.wake_in(REST_MS + 1000), Some(50));
        r.shown(3000);
        r.shown(3400);
        assert_eq!(r.picture_alpha(3000), 1.0);
        assert!((r.picture_alpha(3000 + FADE_MS / 2) - 0.5).abs() < 0.01);
        assert_eq!(r.picture_alpha(3000 + FADE_MS), 0.0);
        assert_eq!(r.wake_in(3100), Some(16));
        assert_eq!(r.wake_in(3000 + FADE_MS), Some(250));
    }

    #[test]
    fn a_failed_clip_is_not_asked_again_until_the_focus_moves() {
        let mut r = ClipRest::default();
        r.update(Some(A), true, 0);
        r.update(Some(A), true, REST_MS);
        assert_eq!(r.failed(), Some(ClipCmd::Stop));
        assert_eq!(r.failed(), None);
        assert_eq!(r.update(Some(A), true, 10 * REST_MS), None);
        assert_eq!(r.wake_in(10 * REST_MS), None);
        // Away and back: tried again after a rest
        r.update(Some(B), true, 11 * REST_MS);
        r.update(Some(A), true, 12 * REST_MS);
        assert_eq!(r.update(Some(A), true, 13 * REST_MS), Some(ClipCmd::Start(A.into())));
    }

    #[test]
    fn leaving_the_screen_forgets_everything() {
        let mut r = ClipRest::default();
        assert!(!r.leave());
        r.update(Some(A), true, 0);
        r.update(Some(A), true, REST_MS);
        assert!(r.leave());
        assert_eq!(r.playing(), None);
        // Back on the screen: the rest starts over
        assert_eq!(r.update(Some(A), true, 2 * REST_MS), None);
        assert_eq!(r.update(Some(A), true, 3 * REST_MS), Some(ClipCmd::Start(A.into())));
    }
}
