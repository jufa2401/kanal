//! A screen's preview clip on the TV (core's `clip`: when it starts and stops): Forside's hero banner and a detail
//! page's backdrop play DR's short clip muted and looping once the focus has rested there, in the place of the
//! picture, which fades out over it (docs/vod.md, "Preview clips").
//!
//! The TV has one media-server pipeline, so a clip never takes it from anything: it starts only while nothing is
//! loaded (`Status::idle`: no live stream, no title, no title held after Back) or its own clip is, and it stops only
//! its own clip. Anything else takes the pipeline from a clip: a player pushed on top hides the screen, which stops the
//! clip before the player's load (the media thread boils the Stop and the load down to the load). The media thread
//! mutes the clip before it plays and never plays one it could not mute (`Cmd::PlayClip`).
//!
//! The video window is moved to the picture's place while a clip plays and back to full screen after; the screen
//! clears the picture's rectangle to transparent (`Gfx::punch`) and draws the picture over it at the fading opacity.

use crate::media::Cmd;
use crate::sdl::Rect;
use crate::ui::view::Ctx;
use kanal_core::clip::{ClipCmd, ClipRest};
use std::time::{Duration, Instant};

/// The status may be this old after a command was sent: the media thread picks it up within 20 ms, but may be busy
/// unloading what played before (as livehub's FAIL_GATE_MS)
const STATUS_GATE: Duration = Duration::from_millis(1500);

pub struct Clip {
    rest: ClipRest,
    base: Instant,
    /// The clip this screen started, and when (what it may stop: the pipeline may have gone to something else since)
    started: Option<(String, Instant)>,
    /// Where the video window was put (None: left as it was)
    placed: Option<[i32; 4]>,
}

impl Default for Clip {
    fn default() -> Self {
        Clip { rest: ClipRest::default(), base: Instant::now(), started: None, placed: None }
    }
}

impl Clip {
    fn now(&self) -> u64 {
        self.base.elapsed().as_millis() as u64
    }

    /// Every update while the screen is in front: `want` is the clip of what the focus rests on (None for none),
    /// `focused` whether the screen has the focus (not the section menu), `at` where the picture is on screen (the
    /// video window goes there; the clip's 16:9 frame is centred over it, cut by the screen around it)
    pub fn update(&mut self, ctx: &mut Ctx, want: Option<&str>, focused: bool, at: Rect) {
        let now = self.now();
        let st = &ctx.live.status;
        let fresh = self.started.as_ref().is_some_and(|(_, t)| t.elapsed() < STATUS_GATE);
        let mine = self.started.as_ref().is_some_and(|(u, _)| st.clip == *u);
        if let Some(url) = self.rest.playing().map(str::to_string) {
            if !fresh && !mine {
                // Something else has the pipeline now, or the clip could not even load: over, and nothing stopped
                crate::log(&format!("clip {url}: gone ({}{})", st.state, if st.error.is_empty() { String::new() } else { format!(": {}", st.error) }));
                self.rest.failed();
                self.started = None;
            } else if mine && st.state == "fejl" {
                crate::log(&format!("clip {url}: failed: {}", st.error));
                let cmd = self.rest.failed();
                self.apply(ctx, cmd);
            } else if mine && st.picture_ms.is_some() && st.state == "spiller" && !self.rest.is_shown() {
                self.rest.shown(now);
            }
        }
        let free = focused && !crate::vodhold::global().is_held() && (st.idle() || mine);
        if let Some(cmd) = self.rest.update(want, free, now) {
            self.apply(ctx, Some(cmd));
        }
        self.place(ctx, at);
        if let Some(ms) = self.rest.wake_in(now) {
            ctx.animate(Duration::from_millis(ms.max(16)));
        }
    }

    fn apply(&mut self, ctx: &mut Ctx, cmd: Option<ClipCmd>) {
        match cmd {
            Some(ClipCmd::Start(url)) => {
                crate::log(&format!("clip {url}"));
                ctx.media(Cmd::PlayClip { url: url.clone() });
                self.started = Some((url, Instant::now()));
            }
            Some(ClipCmd::Stop) => self.stop(ctx),
            None => {}
        }
    }

    /// Only the clip is stopped: never something the user is watching
    fn stop(&mut self, ctx: &mut Ctx) {
        if let Some((url, at)) = self.started.take()
            && (ctx.live.status.clip == url || at.elapsed() < STATUS_GATE)
        {
            ctx.media(Cmd::Stop);
        }
    }

    /// The video window under the picture while a clip plays, full screen again after
    fn place(&mut self, ctx: &mut Ctx, at: Rect) {
        let want = self.on().then(|| {
            // 16:9 over the picture's width, centred on it
            let h = at.w * 9 / 16;
            [at.x, at.y + (at.h - h) / 2, at.w, h]
        });
        if want != self.placed {
            ctx.live.video.set(want.unwrap_or([0; 4]));
            self.placed = want;
        }
    }

    /// The screen is left (another on top, the section changed, the app hidden): the clip stops, the picture is back
    pub fn leave(&mut self, ctx: &mut Ctx) {
        self.rest.leave();
        self.stop(ctx);
        if self.placed.take().is_some() {
            ctx.live.video.set([0; 4]);
        }
    }

    /// A clip is playing (or loading)
    pub fn on(&self) -> bool {
        self.rest.playing().is_some()
    }

    /// The picture's opacity over the clip (1 until the clip's first frame shows)
    pub fn alpha(&self) -> f32 {
        if self.on() { self.rest.picture_alpha(self.now()) } else { 1.0 }
    }

    /// Before the picture is drawn: its rectangle cleared to transparent once the clip shows, so the video under the
    /// surface shows where the picture fades
    pub fn punch(&self, ctx: &mut Ctx, r: Rect) {
        if self.on() && self.rest.is_shown() {
            ctx.gfx.punch(r);
        }
    }
}
