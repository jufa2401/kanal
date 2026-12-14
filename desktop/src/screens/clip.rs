//! A screen's preview clip (core's `clip`: when it starts and stops) on the app's one video player: Forside's hero
//! tile and a detail page's backdrop play DR's short clip muted and looping once the focus has rested there, in the
//! place of the picture, which fades out over it.
//!
//! The desktop has one video player under the window (docs/video.md), so a clip plays only where no other video is:
//! the pages of rows and the detail pages, never next to the Live box, the guide's picture or a player. A clip never
//! takes the video from anything else (it starts only while no address plays, and stops only its own), and anything
//! else takes it from a clip: a player pushed on top hides the screen, which stops the clip first.

use std::cell::Cell;
use std::rc::Rc;

use kanal_core::clip::{ClipCmd, ClipRest};

use super::Env;
use crate::player::{PlayState, Seek, VideoRect};

/// Where the clip's picture lands on screen, as the last frame laid it out (`ui::clip_spot` writes it)
pub type Spot = Rc<Cell<Option<VideoRect>>>;

/// Before the first layout: a video nobody sees (the screen still wants the video, so the app does not stop it)
const NOWHERE: VideoRect = VideoRect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };

#[derive(Default)]
pub struct Clip {
    rest: ClipRest,
    pub spot: Spot,
    /// The screen had the focus at its last frame (false while the section menu has it)
    pub focused: bool,
    /// The picture's opacity over the clip, as of the last update
    alpha: f32,
    /// The spot the app was last asked to draw: a change (scrolling) draws again
    drawn_at: Option<VideoRect>,
    /// The app's clock at the last update
    now: u64,
    /// The address this clip set playing (what it may stop: the video may have gone to something else since)
    started: Option<String>,
}

impl Clip {
    /// Every update: `want` is the clip of what the focus rests on (None for none). True when the screen should be
    /// drawn again.
    pub fn update(&mut self, want: Option<&str>, env: &mut Env) -> bool {
        let now = env.mono_ms;
        self.now = now;
        let mut changed = false;
        if let Some(url) = self.rest.playing().map(str::to_string) {
            if env.video.url.as_deref() != Some(url.as_str()) {
                // Something else has the video now: the clip is over (and must not stop what plays)
                self.rest.failed();
                self.started = None;
                changed = true;
            } else {
                match env.video.state() {
                    PlayState::Playing if !self.rest.is_shown() => {
                        self.rest.shown(now);
                        changed = true;
                    }
                    // It loops: from the start again
                    PlayState::Ended => {
                        if let Some(p) = env.video.p() {
                            p.seek(0.0, Seek::Exact);
                            p.play();
                        }
                    }
                    PlayState::Failed => {
                        eprintln!("kanal: clip {url}: failed");
                        let cmd = self.rest.failed();
                        self.apply(cmd, env);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        // Free: no video plays, or this clip does (Indstillinger's switch is in `want`)
        let mine = env.video.url.is_some() && env.video.url.as_deref() == self.rest.playing();
        let free = self.focused && (env.video.url.is_none() || mine);
        if let Some(cmd) = self.rest.update(want, free, now) {
            self.apply(Some(cmd), env);
            changed = true;
        }
        let alpha = self.rest.picture_alpha(now);
        if alpha != self.alpha {
            self.alpha = alpha;
            changed = true;
        }
        let at = self.rect();
        if at != self.drawn_at {
            self.drawn_at = at;
            changed = true;
        }
        changed
    }

    fn apply(&mut self, cmd: Option<ClipCmd>, env: &mut Env) {
        let mine = env.video.url.is_some() && env.video.url == self.started;
        match cmd {
            Some(ClipCmd::Start(url)) => {
                eprintln!("kanal: clip {url}");
                match env.video.play_clip(&url) {
                    Ok(()) => self.started = Some(url),
                    Err(e) => {
                        eprintln!("kanal: clip {url}: {e}");
                        self.rest.failed();
                    }
                }
            }
            // Only the clip is stopped: never something the user is watching
            Some(ClipCmd::Stop) => {
                if mine {
                    env.video.stop();
                }
                self.started = None;
            }
            None => {}
        }
    }

    /// The screen is left (hidden under another, the section changed): the clip stops, the picture is back
    pub fn leave(&mut self, env: &mut Env) {
        self.rest.leave();
        if let Some(url) = self.started.take()
            && env.video.url.as_deref() == Some(url.as_str())
        {
            env.video.stop();
        }
        self.alpha = 1.0;
        self.drawn_at = None;
    }

    /// A clip is playing (or loading): the screen leaves its spot unpainted and wants the video there
    pub fn on(&self) -> bool {
        self.rest.playing().is_some()
    }

    /// Where the video goes (None: no clip)
    pub fn rect(&self) -> Option<VideoRect> {
        self.on().then(|| self.spot.get().unwrap_or(NOWHERE))
    }

    /// The picture's opacity over the clip (1 until the clip's first frame shows)
    pub fn alpha(&self) -> f32 {
        if self.on() { self.alpha } else { 1.0 }
    }

    /// How soon `update` wants calling (None: no hurry)
    pub fn tick_ms(&self) -> Option<u64> {
        self.rest.wake_in(self.now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::{Live, Video};
    use kanal_core::clip::REST_MS;
    use kanal_core::jobs::Jobs;
    use kanal_core::net::Net;

    const A: &str = "https://cdn.example.invalid/a/master.m3u8";

    fn env<'a>(jobs: &'a Jobs, video: &'a mut Video, live: &'a mut Live, mono_ms: u64) -> Env<'a> {
        Env { jobs, video, live, actions: Vec::new(), now_ms: 0, mono_ms }
    }

    #[test]
    fn nothing_starts_without_the_focus_or_while_something_else_plays() {
        let (jobs, mut live) = (Jobs::new(Net::new(), 1), Live::default());
        let mut video = Video::default();
        let mut c = Clip::default();
        // The section menu has the focus
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, 0));
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, 10 * REST_MS));
        assert!(!c.on());
        // The screen has it, but the video is someone else's (a player's title)
        c.focused = true;
        video.url = Some("https://example.invalid/title.m3u8".into());
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, 11 * REST_MS));
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, 13 * REST_MS));
        assert!(!c.on());
        assert_eq!(video.url.as_deref(), Some("https://example.invalid/title.m3u8"), "not touched");
        assert_eq!(c.rect(), None);
        assert_eq!(c.alpha(), 1.0);
    }

    #[test]
    fn a_clip_that_cannot_play_gives_up_and_leaves_the_video_alone() {
        let (jobs, mut live) = (Jobs::new(Net::new(), 1), Live::default());
        // No player (as in a test, or when the OS has none): the start fails
        let mut video = Video::default();
        let mut c = Clip { focused: true, ..Default::default() };
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, 0));
        c.update(Some(A), &mut env(&jobs, &mut video, &mut live, REST_MS));
        assert!(!c.on());
        assert!(video.url.is_none());
        c.leave(&mut env(&jobs, &mut video, &mut live, REST_MS));
        assert_eq!(c.tick_ms(), None);
    }
}
