//! The full-screen live player (src/dr/player/live-player.ts, full mode): the channel plays in the video window under
//! the app's transparent surface; the info bar (logo, channel, programme, time and progress, "Næste ...", quality)
//! shows on a zap and OK. Keys: CH+/CH− zap (skipping channels off air), the number keys 1-4 pick a channel, OK
//! shows or hides the bar, Up shows it with the programme's text (again: the menu), Down the menu (subtitles, DR1syn,
//! "Se fra start", "Gå til programsiden"), Left/Right/Blue the bar, Back returns. What plays, the fallback ladder and
//! the wishes live in `livehub` (`Tuner`); the stream the Live screen's preview plays goes on when this opens.
//!
//! Leaving does not stop the stream: the shell stops it (`App::sync_video`) unless the screen under is Live or the
//! guide, which keep it as their preview.

use crate::api::catalog::Item;
use crate::live::actions;
use crate::live::player as lp;
use crate::ui::gfx::white;
use crate::ui::osd::{self, OsdContent, OsdTimer};
use crate::ui::pmenu::{Entry, PlayerMenu, PmKey};
use crate::ui::theme::*;
use crate::ui::view::{Action, Ctx, Key, View};
use crate::views::livehub::{Hub, item_of, live_key, wish_access, wish_subtitles};
use crate::views::player::VodPlayerView;
use crate::danish_time::now_ms;
use std::time::{Duration, Instant};

/// What the menu's lines do
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pm {
    Sub(lp::Subtitles),
    Acc(lp::Access),
    StartOver,
    Page,
}

/// The live player's menu entries as the shared menu widget takes them
fn menu_of(entries: Vec<lp::MenuEntry>) -> Vec<Entry<Pm>> {
    entries
        .into_iter()
        .map(|e| match e {
            lp::MenuEntry::Heading(h) => Entry::Heading(h),
            lp::MenuEntry::Note(n) => Entry::Note(n),
            lp::MenuEntry::Option { label, chosen, action } => {
                let id = match action {
                    lp::MenuAction::Subtitles(s) => Pm::Sub(s),
                    lp::MenuAction::Access(a) => Pm::Acc(a),
                    lp::MenuAction::StartOver => Pm::StartOver,
                    lp::MenuAction::ProgrammePage(_) => Pm::Page,
                };
                Entry::item(&label, chosen, id)
            }
        })
        .collect()
}

/// Whether a menu line is the option in use for the stream that plays (None: not a choice of the live stream)
fn chosen_for(id: Pm, variant: lp::Variant) -> Option<bool> {
    match id {
        Pm::Sub(s) => Some(s == if variant == lp::Variant::Subtitles { lp::Subtitles::All } else { lp::Subtitles::Foreign }),
        Pm::Acc(a) => Some(a == if variant == lp::Variant::Syn { lp::Access::Syn } else { lp::Access::Off }),
        _ => None,
    }
}

pub struct LivePlayerView {
    hub: Hub,
    /// The channel playing (index in the channel list)
    index: usize,
    base: Instant,
    now_ms: u64,
    osd: OsdTimer,
    menu: PlayerMenu<Pm>,
    /// What the bar last showed (the media thread changes the status without waking the loop)
    seen: String,
    tick_rev: u64,
}

impl LivePlayerView {
    pub fn new(hub: Hub, index: usize) -> LivePlayerView {
        LivePlayerView { hub, index, base: Instant::now(), now_ms: 0, osd: OsdTimer::default(), menu: PlayerMenu::default(), seen: String::new(), tick_rev: 0 }
    }

    fn tick_clock(&mut self, ctx: &Ctx) {
        self.now_ms = ctx.now.saturating_duration_since(self.base).as_millis() as u64;
    }

    fn show_osd(&mut self, ctx: &mut Ctx, with_text: bool) {
        self.osd.show(self.now_ms, with_text);
        ctx.animate(Duration::from_millis(osd::SHOW_MS + 100));
    }

    /// Plays channel `index` (a zap, a number key): the bar comes with it
    fn zap_to(&mut self, ctx: &mut Ctx, index: usize) {
        self.index = index;
        self.menu.close();
        self.hub.borrow_mut().tune(ctx, index);
        self.show_osd(ctx, false);
    }

    fn open_menu(&mut self, ctx: &mut Ctx) {
        let hub = self.hub.clone();
        let hub = hub.borrow();
        let Some(c) = hub.data.channels.get(self.index) else { return };
        let programme = hub.data.now_next(c, now_ms()).now;
        let variant = hub.tuner.variant().unwrap_or(lp::Variant::Standard);
        let entries = menu_of(lp::menu_entries(c, variant, programme));
        drop(hub);
        self.show_osd(ctx, false);
        self.menu.show(entries);
    }

    fn pick(&mut self, ctx: &mut Ctx, id: Pm) {
        match id {
            Pm::Sub(s) => {
                wish_subtitles(s);
                self.replay(ctx);
            }
            Pm::Acc(a) => {
                wish_access(a);
                self.replay(ctx);
            }
            Pm::StartOver => {
                let hub = self.hub.borrow();
                let Some(c) = hub.data.channels.get(self.index) else { return };
                let start = hub.data.now_next(c, now_ms()).now.and_then(|p| actions::start_over(p, c));
                drop(hub);
                if let Some(s) = start {
                    // The player is left (Back: the Live screen on this channel), then the title plays from its start.
                    // (Logged out the login opens instead, over the Live screen: `Action::Play`.)
                    ctx.act(Action::Back);
                    ctx.act(Action::Play(Box::new(VodPlayerView::new(item_of(&s.item), Vec::new()).starting_at(s.from_s as f64))));
                }
            }
            Pm::Page => {
                let hub = self.hub.borrow();
                let Some(c) = hub.data.channels.get(self.index) else { return };
                let page = hub.data.now_next(c, now_ms()).now.map(|p| (p.path.clone(), p.title.clone()));
                drop(hub);
                if let Some((path, title)) = page.filter(|(p, _)| !p.is_empty()) {
                    ctx.act(Action::Back);
                    ctx.act(Action::OpenPage(Item { kind: "episode".into(), path, title, ..Default::default() }));
                }
            }
        }
    }

    /// A subtitle or access choice: the stream changes when it has to, and the menu's marks follow
    fn replay(&mut self, ctx: &mut Ctx) {
        let variant = {
            let mut hub = self.hub.borrow_mut();
            hub.retune(ctx, self.index);
            hub.tuner.variant().unwrap_or(lp::Variant::Standard)
        };
        self.menu.set_chosen(|id| chosen_for(id, variant));
        self.show_osd(ctx, false);
    }

    fn content(&self, ctx: &Ctx) -> Option<OsdContent> {
        let hub = self.hub.borrow();
        let c = hub.data.channels.get(self.index)?;
        let gave_up = hub.tuner.gave_up;
        let o = lp::osd(c, hub.data.schedule(c), now_ms(), gave_up);
        let st = &ctx.live.status;
        let running = hub.running(st, self.index);
        Some(OsdContent {
            label: o.channel,
            logo: o.logo_url,
            title: o.title,
            time: o.time,
            share: o.progress as f32,
            marker: None,
            description: o.description,
            show_description: self.osd.asked(),
            line: o.line,
            quality: if running { osd::quality_tag(st.height, st.frame_rate) } else { String::new() },
            message: if gave_up { lp::GAVE_UP.to_string() } else { String::new() },
            scrubbing: false,
})
    }
}

impl View for LivePlayerView {
    fn show(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        {
            let mut hub = self.hub.borrow_mut();
            hub.handoff = false;
            hub.player_open = true;
            let n = hub.data.channels.len();
            if n > 0 {
                self.index %= n;
                hub.tune(ctx, self.index);
            }
            self.tick_rev = hub.tick_rev;
        }
        ctx.live.video.set([0; 4]);
        self.menu.close();
        self.show_osd(ctx, false);
    }

    /// Back in front after the background: the channel starts again at the live edge (the app stopped the stream)
    fn foreground(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        let n = self.hub.borrow().data.channels.len();
        if n > 0 {
            self.hub.borrow_mut().tune(ctx, self.index % n);
        }
        self.show_osd(ctx, false);
    }

    /// The internet is back: a channel given up on tries again (live-player.ts `onNetwork` → `retry`)
    fn network_back(&mut self, ctx: &mut Ctx) {
        if self.hub.borrow().tuner.gave_up {
            self.hub.borrow_mut().retune(ctx, self.index);
            self.tick_clock(ctx);
            self.show_osd(ctx, false);
        }
    }

    /// Leaving: the Live screen comes back on this channel. The stream is left to the shell (it stops it unless the
    /// screen under keeps it as its preview)
    fn hide(&mut self, _ctx: &mut Ctx) {
        let mut hub = self.hub.borrow_mut();
        hub.player_open = false;
        hub.watched = Some(self.index);
        hub.watched_rev += 1;
        drop(hub);
        self.menu.close();
        self.osd.hide();
    }

    fn update(&mut self, ctx: &mut Ctx) {
        self.tick_clock(ctx);
        let (gave_up, tick_rev) = {
            let hub = self.hub.borrow();
            (hub.tuner.gave_up, hub.tick_rev)
        };
        // The bar stays while the menu is open and after giving up
        if self.osd.tick(self.now_ms, self.menu.is_open() || gave_up) {
            ctx.animate(Duration::from_millis(50));
        }
        let st = &ctx.live.status;
        let now = format!("{}|{}|{}|{}|{}", st.state, st.height, st.picture_ms.is_some(), gave_up, tick_rev);
        if now != self.seen {
            self.seen = now;
            self.tick_rev = tick_rev;
            if self.osd.shown() {
                ctx.animate(Duration::from_millis(100));
            }
        }
    }

    fn draw(&mut self, ctx: &mut Ctx) {
        let no_channels = self.hub.borrow().data.channels.is_empty();
        if no_channels {
            ctx.gfx.text(F_TEXT, "Henter kanaler…", PAD, 180, white(0.8));
            return;
        }
        if self.osd.shown() {
            if let Some(c) = self.content(ctx) {
                osd::draw(ctx, &c);
            }
        }
        self.menu.draw(ctx);
    }

    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool {
        self.tick_clock(ctx);
        if self.menu.is_open() {
            return match self.menu.key(key) {
                PmKey::Pick(id) => {
                    self.pick(ctx, id);
                    true
                }
                PmKey::Used | PmKey::Closed => true,
                PmKey::Unused => false,
            };
        }
        // The number keys 1-4 pick a channel from the player too (5, Live, is the shell's)
        if let Key::Digit(n) = key {
            let target = self.hub.borrow().data.channel_for_digit(n as u32);
            return match target {
                Some(i) => {
                    self.zap_to(ctx, i);
                    true
                }
                None => false,
            };
        }
        // ⏸ holds the picture; ▶ goes on at the live edge (DR's live playlists keep only ~18 s, so resuming where it
        // stopped would run off the end of the window)
        match key {
            Key::Pause => {
                if !ctx.live.status.paused {
                    ctx.media(crate::media::Cmd::Pause);
                }
                self.show_osd(ctx, false);
                return true;
            }
            Key::Play => {
                if ctx.live.status.paused {
                    self.hub.borrow_mut().retune(ctx, self.index);
                }
                self.show_osd(ctx, false);
                return true;
            }
            _ => {}
        }
        let Some(k) = live_key(key) else { return false };
        let gave_up = self.hub.borrow().tuner.gave_up;
        match lp::player_key(k, gave_up, self.osd.shown(), self.osd.asked()) {
            lp::PlayerKey::Zap(step) => {
                let target = lp::zap_target(&self.hub.borrow().data, self.index, step, now_ms());
                if let Some(i) = target {
                    self.zap_to(ctx, i);
                }
            }
            lp::PlayerKey::OpenMenu => self.open_menu(ctx),
            lp::PlayerKey::Retry => {
                self.hub.borrow_mut().retune(ctx, self.index);
                self.show_osd(ctx, false);
            }
            lp::PlayerKey::HideOsd => {
                self.osd.hide();
                ctx.animate(Duration::from_millis(100));
            }
            lp::PlayerKey::ShowOsd { with_text } => self.show_osd(ctx, with_text),
            lp::PlayerKey::Back => {
                self.osd.hide();
                ctx.act(Action::Back);
            }
            lp::PlayerKey::Ignore => return false,
        }
        true
    }

    fn transparent(&self) -> bool {
        true
    }

    fn menu_hidden(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schedules::tests::sample_channels;

    #[test]
    fn menu_entries_map_onto_the_shared_widget() {
        let c = sample_channels().remove(0);
        let entries = menu_of(lp::menu_entries(&c, lp::Variant::Standard, None));
        // "Undertekster" heading, the foreign option, a note
        assert_eq!(entries[0], Entry::Heading("Undertekster".into()));
        assert!(entries.iter().any(|e| matches!(e, Entry::Item { id: Pm::Sub(lp::Subtitles::Foreign), chosen: true, .. })));
        assert!(entries.iter().any(|e| matches!(e, Entry::Note(n) if n.contains("Fremmedsprog"))));
    }

    #[test]
    fn menu_with_a_programme_has_start_over_and_the_page() {
        let c = sample_channels().remove(0);
        let p = crate::api::schedules::Programme { title: "Nyhederne".into(), item_id: "5".into(), path: "/episode/n_5".into(), ..Default::default() };
        let entries = menu_of(lp::menu_entries(&c, lp::Variant::Standard, Some(&p)));
        assert!(entries.iter().any(|e| matches!(e, Entry::Item { id: Pm::StartOver, label, .. } if label == "Se fra start: Nyhederne")));
        assert!(entries.iter().any(|e| matches!(e, Entry::Item { id: Pm::Page, label, .. } if label == "Gå til programsiden")));
    }

    #[test]
    fn check_marks_follow_the_stream_that_plays() {
        assert_eq!(chosen_for(Pm::Sub(lp::Subtitles::All), lp::Variant::Subtitles), Some(true));
        assert_eq!(chosen_for(Pm::Sub(lp::Subtitles::Foreign), lp::Variant::Subtitles), Some(false));
        assert_eq!(chosen_for(Pm::Sub(lp::Subtitles::Foreign), lp::Variant::Standard), Some(true));
        assert_eq!(chosen_for(Pm::Acc(lp::Access::Syn), lp::Variant::Syn), Some(true));
        assert_eq!(chosen_for(Pm::Acc(lp::Access::Off), lp::Variant::Syn), Some(false));
        assert_eq!(chosen_for(Pm::Acc(lp::Access::Off), lp::Variant::Standard), Some(true));
        assert_eq!(chosen_for(Pm::StartOver, lp::Variant::Standard), None);
        assert_eq!(chosen_for(Pm::Page, lp::Variant::Syn), None);
    }
}
