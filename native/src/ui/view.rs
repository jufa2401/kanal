//! The UI framework the screens plug into: keys, the View trait, and the context a view gets each frame (drawing,
//! images, background jobs, live data, and actions for the app shell: open an item, push a view, go back, toast).
//! See native/PARITY.md "UI API" for how to add a screen.

use super::gfx::Gfx;
use super::images::Images;
use crate::api::catalog::Item;
use crate::dr::Channel;
use crate::jobs::Jobs;
use crate::media::{Cmd, MediaHandle, Status};
use std::time::{Duration, Instant};

/// The remote's keys (the SDL scancode table is `misc/sdlkeys.rs`; LG's SDL event layout: src/sdl.rs)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    /// CH+ / CH− (PAGE_UP / PAGE_DOWN, the Magic Remote's rocker 480/481)
    ChUp,
    ChDown,
    Digit(u8),
    Red,
    Green,
    Yellow,
    Blue,
    /// LIST (next to 0: puts the tile on Min liste) and GUIDE (the key help): their scancodes are unmeasured, the table
    /// holds the web app's codes as candidates (`misc/sdlkeys.rs`)
    List,
    Guide,
    /// OK held down (Google TV's remote: `KeyInput` makes it from key-down and key-up times)
    Hold,
    /// The remote's ▶ and ⏸ (measured on the CX: scancodes 450 and 72; not in the web app, which has no media keys)
    Play,
    Pause,
    Other(i32),
}

impl Key {
    /// A key event's scancode and keycode as a key: Back by its keycode too, then the scancode table, else `Other`
    pub fn from_sdl(scan: i32, keycode: i32) -> Key {
        if keycode == crate::misc::sdlkeys::KEYCODE_BACK {
            return Key::Back;
        }
        match scan {
            crate::misc::sdlkeys::SCAN_PLAY => return Key::Play,
            crate::misc::sdlkeys::SCAN_PAUSE => return Key::Pause,
            _ => {}
        }
        match crate::misc::sdlkeys::lookup(scan) {
            Some(k) => Key::from_misc(k),
            None => Key::Other(scan),
        }
    }

    /// `misc::keymap`'s key as this one (the web app's search key has no key on a TV remote: `Other(-1)`)
    pub fn from_misc(key: crate::misc::keymap::Key) -> Key {
        use crate::misc::keymap::Key as M;
        match key {
            M::Up => Key::Up,
            M::Down => Key::Down,
            M::Left => Key::Left,
            M::Right => Key::Right,
            M::Ok => Key::Ok,
            M::Back => Key::Back,
            M::ChUp => Key::ChUp,
            M::ChDown => Key::ChDown,
            M::Digit(n) => Key::Digit(n),
            M::Red => Key::Red,
            M::Green => Key::Green,
            M::Yellow => Key::Yellow,
            M::Blue => Key::Blue,
            M::List => Key::List,
            M::Guide => Key::Guide,
            M::Hold => Key::Hold,
            M::Voice => Key::Other(-1),
        }
    }

    /// The same key in `misc::keymap` (key routing, key help, the Søg model); None for a key it has no name for
    pub fn misc(self) -> Option<crate::misc::keymap::Key> {
        use crate::misc::keymap::Key as M;
        Some(match self {
            Key::Up => M::Up,
            Key::Down => M::Down,
            Key::Left => M::Left,
            Key::Right => M::Right,
            Key::Ok => M::Ok,
            Key::Back => M::Back,
            Key::ChUp => M::ChUp,
            Key::ChDown => M::ChDown,
            Key::Digit(n) => M::Digit(n),
            Key::Red => M::Red,
            Key::Green => M::Green,
            Key::Yellow => M::Yellow,
            Key::Blue => M::Blue,
            Key::List => M::List,
            Key::Guide => M::Guide,
            Key::Hold => M::Hold,
            Key::Play | Key::Pause | Key::Other(_) => return None,
        })
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn sdl_keys_come_through_the_table() {
        assert_eq!(Key::from_sdl(40, 13), Key::Ok);
        assert_eq!(Key::from_sdl(0, crate::misc::sdlkeys::KEYCODE_BACK), Key::Back);
        assert_eq!(Key::from_sdl(33, 0), Key::Digit(4));
        assert_eq!(Key::from_sdl(480, 0), Key::ChUp);
        assert_eq!(Key::from_sdl(458, 0), Key::Guide);
        assert_eq!(Key::from_sdl(1056, 0), Key::List);
        assert_eq!(Key::from_sdl(999, 0), Key::Other(999));
        assert_eq!(Key::from_sdl(450, 0), Key::Play);
        assert_eq!(Key::from_sdl(72, 0x4000_0048), Key::Pause);
        assert_eq!(Key::Play.misc(), None);
    }

    #[test]
    fn both_key_types_map_to_each_other() {
        for k in [Key::Up, Key::Ok, Key::Back, Key::ChDown, Key::Digit(7), Key::Blue, Key::List, Key::Guide, Key::Hold] {
            assert_eq!(k.misc().map(Key::from_misc), Some(k));
        }
        assert_eq!(Key::Other(3).misc(), None);
    }
}

/// What a view asks the app shell to do (handled after the key or frame)
#[allow(dead_code)] // Toast: for the screens of later phases (account, settings)
pub enum Action {
    /// OK on a tile: a "Se alle" grid, a channel, a link's page, a programme (main.ts openItem)
    Open(Item),
    /// OK on a tile of a row of the user's lists (`Some`: Se videre / Min liste): as `Open`, but a title in Se videre
    /// plays at once
    OpenIn(Item, Option<crate::api::catalog::UserList>),
    /// The programme's own page, never its playback (\"Åbn programside\", the player's \"Gå til programsiden\")
    OpenPage(Item),
    /// A screen on top of the current one
    Push(Box<dyn View>),
    /// As the Back key: pop the top screen, else to Forside, else exit
    Back,
    /// Live channel by its index in the channel list (zap)
    Zap(usize),
    Toast(String),
    /// The key help (GUIDE's panel; Indstillinger › Fjernbetjening › "Vis fjernbetjeningen" opens it too)
    KeyHelp,
    /// A setting was changed in Indstillinger: what the app must do about it
    Setting(crate::settings::Effect),
    /// An on-demand player on top: logged out, the login comes first (main.ts `playItem`), and the title is not played
    /// after it (as there)
    Play(Box<dyn View>),
    /// The login on top of the current screen (one at a time), and on to `then` once logged in (main.ts `openAccount`)
    Login(Option<AfterLogin>),
    /// The focus is on this tile of this list of the user's (None: on nothing that opens a page): once it rests,
    /// what it opens is fetched ahead (catalog.ts `prefetchSoon`), and a tile that OK plays has its start prepared
    Prefetch(Option<Item>, Option<crate::api::catalog::UserList>),
    /// OK held on a tile: its text and actions in the panel (actions.ts `holdKey`)
    Hold(crate::views::live_panel::PanelContent<crate::views::holdpanel::HoldAction>),
}

/// Where the login goes on to
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AfterLogin {
    /// Green: "Mit indhold"
    MitIndhold,
}

/// The live channels and the media server's state, owned by the app (the Live section shows them)
#[derive(Default)]
pub struct LiveState {
    pub channels: Vec<Channel>,
    /// The channel playing (or to play when Live opens). The live data and stream are `views/livehub.rs`'s now.
    #[allow(dead_code)]
    pub index: usize,
    pub status: Status,
    /// Fetching the channels failed (shown in Live)
    pub error: String,
    /// Commands for the media server (a player view sends its own: PlayVod, Seek, Stop)
    pub media: Option<MediaHandle>,
    /// Where the video window shows on screen, x y w h (the Live preview box); all zero: full screen. A view
    /// sets it, the shell moves the exported window when it changed (`SDL_webOSSetExportedWindow`)
    pub video: std::cell::Cell<[i32; 4]>,
}

pub struct Ctx<'a> {
    pub gfx: &'a mut Gfx,
    pub images: &'a mut Images,
    pub jobs: &'a Jobs,
    pub live: &'a LiveState,
    pub now: Instant,
    pub actions: &'a mut Vec<Action>,
    /// Draw frames until then (animations); the loop sleeps when nothing moves
    pub redraw_until: &'a mut Instant,
}

impl Ctx<'_> {
    pub fn act(&mut self, a: Action) {
        self.actions.push(a);
    }

    /// A command for the TV's media server, sent at once (the shell's own live commands go through the same queue)
    pub fn media(&self, cmd: Cmd) {
        if let Some(m) = &self.live.media {
            m.send(cmd);
        }
    }

    #[allow(dead_code)]
    pub fn toast(&mut self, text: &str) {
        self.actions.push(Action::Toast(text.to_string()));
    }

    /// Keep drawing for d (an animation started)
    pub fn animate(&mut self, d: Duration) {
        let until = self.now + d;
        if until > *self.redraw_until {
            *self.redraw_until = until;
        }
    }
}

/// A screen (src/core/view.ts). Sections stay alive while hidden; pushed screens are dropped when Back leaves them.
pub trait View {
    /// Every frame while shown, before draw: poll jobs, timers
    fn update(&mut self, _ctx: &mut Ctx) {}
    fn draw(&mut self, ctx: &mut Ctx);
    /// A key; true when used (else the shell routes it: Up to the menu at the top, Back, number keys)
    fn key(&mut self, ctx: &mut Ctx, key: Key) -> bool;
    fn show(&mut self, _ctx: &mut Ctx) {}
    fn hide(&mut self, _ctx: &mut Ctx) {}
    /// Focus is on the top element, so Up moves to the menu
    fn at_top(&self) -> bool {
        true
    }
    /// The user is down in the content: the menu slides away
    fn menu_hidden(&self) -> bool {
        false
    }
    /// False while the menu has focus: the view shows no focus of its own
    fn set_focused(&mut self, _focused: bool) {}
    /// The video plane shows through (the surface is cleared transparent under this view)
    fn transparent(&self) -> bool {
        false
    }
    /// The catalogue path a detail screen shows (the shell does not open one that is already in front)
    fn path(&self) -> Option<&str> {
        None
    }
    /// One of the user's lists (Min liste, Se videre) changed on some screen: the tile comes or goes here too
    fn list_changed(&mut self, _ctx: &mut Ctx, _change: &crate::session::ListChange) {}
    /// A title or a season was marked seen / not seen (the held-OK panel): checks, counts and Afspil are worked out again
    fn watched_changed(&mut self, _ctx: &mut Ctx) {}
    /// After watching: the user's own rows ("Se videre") are fetched again
    fn refresh_personal(&mut self, _ctx: &mut Ctx) {}
    /// OK on a screen whose content failed: try again (false if it had not failed)
    fn retry(&mut self, _ctx: &mut Ctx) -> bool {
        false
    }
    /// The internet is back (src/ui/status.ts `onNetwork`): what failed to load tries again. Screens with more to do
    /// (a live picture, a channel given up on) override it.
    fn network_back(&mut self, ctx: &mut Ctx) {
        self.retry(ctx);
    }
    /// The shell is about to pop this screen because Back was pressed (not for another way out: a number key, a page
    /// opened from a menu): an on-demand player keeps its title loaded paused for a minute
    fn left_by_back(&mut self) {}
    /// The app is back in front after being in the background (main.ts `visibilitychange`): a live picture the app
    /// stopped when it went starts again at the live edge. Only the screen in front is told.
    fn foreground(&mut self, _ctx: &mut Ctx) {}
}
