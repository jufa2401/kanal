//! Remote keys and how the app routes them: `src/core/keys.ts` (key codes, OK held, repeat filter), `colourKeys`,
//! `remoteKind`, `applyRemote` in `src/dr/views/settings.ts` and `route`/`numberKey`/`helpPlace` in `src/dr/main.ts`,
//! as pure functions and data. The UI owns the actual views; this says what each key means where.
//!
//! The web app's key codes are LG's (`from_web_code`). The TV app turns SDL scancodes into these keys with its own
//! table (`misc/sdlkeys.rs` in `kanal-tv`); a desktop app maps its toolkit's keys itself.

use crate::misc::keyhelp::{HelpKey, HelpPlace, help_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Ok,
    Back,
    ChUp,
    ChDown,
    Red,
    Green,
    Yellow,
    Blue,
    /// The number keys 0-9
    Digit(u8),
    /// LIST, next to 0
    List,
    Guide,
    /// OK held down (see `KeyInput`)
    Hold,
    /// A remote's search key (the Android app's; no TV remote sends it)
    Voice,
}

impl Key {
    /// LG's webOS codes, as in `KEY` in keys.ts
    pub fn from_web_code(code: i32) -> Option<Key> {
        Some(match code {
            37 => Key::Left,
            38 => Key::Up,
            39 => Key::Right,
            40 => Key::Down,
            13 => Key::Ok,
            461 => Key::Back,
            33 => Key::ChUp,
            34 => Key::ChDown,
            403 => Key::Red,
            404 => Key::Green,
            405 => Key::Yellow,
            406 => Key::Blue,
            48..=57 => Key::Digit((code - 48) as u8),
            1056 => Key::List,
            458 => Key::Guide,
            10013 => Key::Hold,
            10084 => Key::Voice,
            _ => return None,
        })
    }

    /// The number on a number key (`digit`)
    pub fn digit(self) -> Option<u8> {
        match self {
            Key::Digit(n) => Some(n),
            _ => None,
        }
    }

    pub fn is_colour(self) -> bool {
        matches!(self, Key::Red | Key::Green | Key::Yellow | Key::Blue)
    }

    pub fn is_arrow(self) -> bool {
        matches!(self, Key::Left | Key::Right | Key::Up | Key::Down)
    }
}

// ---- settings

/// Google TV's remote (arrows, OK, Back) or LG's (number, colour and list keys)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteKind {
    Gtv,
    Lg,
}

impl RemoteKind {
    /// `remoteKind()`: as chosen in Indstillinger ("gtv"/"lg"), else the device's own (Android: Google TV; a webOS
    /// TV, which is what the native app runs on: LG)
    pub fn resolve(chosen: Option<&str>, android: bool) -> RemoteKind {
        match chosen {
            Some("gtv") => RemoteKind::Gtv,
            Some("lg") => RemoteKind::Lg,
            _ if android => RemoteKind::Gtv,
            _ => RemoteKind::Lg,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RemoteKind::Gtv => "gtv",
            RemoteKind::Lg => "lg",
        }
    }

    /// `applyRemote()`: on Google TV's remote a held OK is a key of its own
    pub fn hold_ok(self) -> bool {
        self == RemoteKind::Gtv
    }
}

/// `colourKeys()`: on unless the saved setting is false
pub fn colour_keys_enabled(stored: Option<bool>) -> bool {
    stored != Some(false)
}

// ---- key input: repeat filter and OK held

/// A held arrow repeats faster than the TV can draw: repeats sooner than this after the last delivered key are dropped
pub const REPEAT_MS: u64 = 80;
/// OK held this long sends `Key::Hold`
pub const HOLD_MS: u64 = 500;

/// A fresh (not auto-repeat) key-down this soon after the last OK event is still a repeat the SDL did not flag
pub const OK_REPEAT_GAP_MS: u64 = 150;
/// A held OK whose key-up never came (no event this long) is let go, so the next press is not swallowed
pub const OK_STALE_MS: u64 = 1500;

/// `core/keys.ts`'s `down`/`up`/`press`: feed raw key down/up events and the clock; get the keys to dispatch.
/// A `Hold` nobody handles should be dispatched as `Ok` (the dispatcher's job: `if !dispatch(Hold) { dispatch(Ok) }`).
///
/// On the TV the events are SDL's: key-down with its auto-repeat flag (bit 0x100 of the state word on LG's SDL) and
/// key-up. OK held with `set_hold_ok(true)` (Google TV's remote): the first down starts the clock, repeats are only
/// noted (they prove the key is still down), `tick` sends `Hold` once it has been down `HOLD_MS`, the up sends `Ok`
/// only if no hold was sent. Two things the web app never needed, because the browser always delivers the up: a
/// fresh down while OK is thought down restarts the press (its up was lost), and a hold with no event for
/// `OK_STALE_MS` is released by `tick`.
#[derive(Debug, Default)]
pub struct KeyInput {
    hold_ok: bool,
    ok_down: bool,
    ok_held: bool,
    ok_since: u64,
    /// The last OK event (down, repeat), for the stale release
    ok_seen: u64,
    last: Option<(Key, u64)>,
}

impl KeyInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// OK acts on release, and held down sends `Key::Hold` (Google TV's remote). Cancels a pending hold.
    pub fn set_hold_ok(&mut self, on: bool) {
        self.hold_ok = on;
        self.release_ok();
    }

    /// OK released without a key event (the app was hidden)
    pub fn release_ok(&mut self) {
        self.ok_down = false;
    }

    /// The repeat filter: `None` for a repeat that arrives too soon (it counts as used)
    fn emit(&mut self, key: Key, now_ms: u64) -> Option<Key> {
        if let Some((last, at)) = self.last {
            if last == key && now_ms.saturating_sub(at) < REPEAT_MS {
                return None;
            }
        }
        self.last = Some((key, now_ms));
        Some(key)
    }

    pub fn down(&mut self, key: Key, now_ms: u64) -> Option<Key> {
        self.down_raw(key, false, now_ms)
    }

    /// A key-down event; `repeat`: SDL says it is an auto-repeat of a key still held
    pub fn down_raw(&mut self, key: Key, repeat: bool, now_ms: u64) -> Option<Key> {
        if key != Key::Ok || !self.hold_ok {
            return self.emit(key, now_ms);
        }
        // Auto-repeats while held are ignored until release
        let again = repeat || now_ms.saturating_sub(self.ok_seen) < OK_REPEAT_GAP_MS;
        if !self.ok_down || !again {
            self.ok_down = true;
            self.ok_held = false;
            self.ok_since = now_ms;
        }
        self.ok_seen = now_ms;
        None
    }

    pub fn up(&mut self, key: Key, now_ms: u64) -> Option<Key> {
        if key != Key::Ok || !self.ok_down {
            return None;
        }
        self.release_ok();
        if self.ok_held { None } else { self.emit(Key::Ok, now_ms) }
    }

    /// Call every frame: `Some(Key::Hold)` once OK has been down for `HOLD_MS`
    pub fn tick(&mut self, now_ms: u64) -> Option<Key> {
        if self.ok_down && self.ok_held && now_ms.saturating_sub(self.ok_seen) >= OK_STALE_MS {
            self.release_ok();
        }
        if self.ok_down && !self.ok_held && now_ms.saturating_sub(self.ok_since) >= HOLD_MS {
            self.ok_held = true;
            return self.emit(Key::Hold, now_ms);
        }
        None
    }

    /// When `tick` next needs to run (a pending hold or its stale release), for a frame loop that sleeps
    pub fn next_tick(&self) -> Option<u64> {
        if !self.ok_down {
            None
        } else if self.ok_held {
            Some(self.ok_seen + OK_STALE_MS)
        } else {
            Some(self.ok_since + HOLD_MS)
        }
    }
}

// ---- number keys

/// Number keys 1-4: the live channels, in the channel list's order
pub const CHANNEL_KEYS: usize = 4;
/// The Live section (the channel list or the Tv-guide)
pub const LIVE_KEY: u8 = 5;
/// Number keys that open a category page (DR's paths): 8 and 9
pub const PAGE_KEYS: [(u8, &str, &str); 2] =
    [(8, "/kategorier/dokumentar", "Dokumentar"), (9, "/kategorier/nyhederogdebat", "Nyheder")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NumberAction {
    /// Live channel at this index in the list: full screen (from a player: a zap)
    Channel(usize),
    /// The Live section; a live channel goes on in its preview
    Live,
    /// A category page (replaces another key page instead of piling up)
    Category { path: &'static str, title: &'static str },
}

/// `numberKey`: the remote's number keys from anywhere (unless the screen uses them, as Søg does for typing).
/// 0 is left to the screens (removes the focused tile from "Se videre"). The caller first leaves the menu and, for
/// Live and categories, the players. `channels`: how many live channels are loaded.
pub fn number_key(key: Key, channels: usize) -> Option<NumberAction> {
    let n = key.digit()?;
    if n >= 1 && (n as usize) <= CHANNEL_KEYS && (n as usize) <= channels {
        return Some(NumberAction::Channel(n as usize - 1));
    }
    if n == LIVE_KEY {
        return Some(NumberAction::Live);
    }
    PAGE_KEYS.iter().find(|(k, _, _)| *k == n).map(|(_, path, title)| NumberAction::Category { path, title })
}

// ---- the colour keys

/// What the colour keys do (`route` in main.ts, `Indstillinger › Farveknapper`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColourAction {
    /// Red: the app starts afresh on Forside (the login is kept)
    FreshStart,
    /// Green: "Mit indhold" (logged out: log in first, then on to it)
    MitIndhold,
    /// Yellow: Søg
    Search,
    /// Blue: depends on where the user is
    Blue(BlueAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlueAction {
    /// In a player: the info bar (live-player and vod-player: `showOsd(true)`)
    InfoBar,
    /// Live page and Tv-guide: the programme's text and actions (`askMore`/`onMore`)
    More,
    /// Anywhere else: nothing the app does (the help text says "hele teksten om programmet")
    Nothing,
}

pub fn blue_action(place: HelpPlace) -> BlueAction {
    match place {
        HelpPlace::LivePlayer | HelpPlace::VodPlayer => BlueAction::InfoBar,
        HelpPlace::Live | HelpPlace::Guide => BlueAction::More,
        _ => BlueAction::Nothing,
    }
}

pub fn colour_action(key: Key, place: HelpPlace) -> Option<ColourAction> {
    match key {
        Key::Red => Some(ColourAction::FreshStart),
        Key::Green => Some(ColourAction::MitIndhold),
        Key::Yellow => Some(ColourAction::Search),
        Key::Blue => Some(ColourAction::Blue(blue_action(place))),
        _ => None,
    }
}

// ---- routing (main.ts `route`)

/// What `route` looks at
#[derive(Clone, Debug)]
pub struct RouteCtx {
    pub colour_keys: bool,
    pub help_open: bool,
    pub online: bool,
    /// A live channel plays in full screen
    pub playing: bool,
    /// On-demand video plays
    pub vod_playing: bool,
    /// The text panel (held OK) is open
    pub panel_open: bool,
    pub menu_focused: bool,
    pub logged_in: bool,
    /// How many live channels are loaded
    pub channels: usize,
}

/// First half of `route`, up to the panel: what to do before any view sees the key
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// The key help was open and the key closes it (whether or not the key is also used up)
    pub close_help: bool,
    pub step: HeadStep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadStep {
    /// Used up here: colour keys off, the help took it, or the offline screen waits
    Used,
    /// GUIDE: open the key help for where the user is
    OpenHelp,
    /// Red: start afresh on Forside
    FreshStart,
    /// Back on the offline screen: close the app
    ExitApp,
    /// Offer it to the panel (when open); if the panel does not use it, hide the panel and go on with `route_tail`
    Panel,
}

pub fn route_head(key: Key, ctx: &RouteCtx) -> Head {
    let used = |close_help| Head { close_help, step: HeadStep::Used };
    // Colour keys off in Indstillinger: they do nothing
    if key.is_colour() && !ctx.colour_keys {
        return used(false);
    }
    // GUIDE's panel takes the keys first while it is open
    let mut close_help = false;
    if ctx.help_open {
        let HelpKey { close, used: taken } = help_key(key);
        if taken {
            return used(close);
        }
        close_help = close;
    }
    let step = if key == Key::Guide {
        HeadStep::OpenHelp
    } else if key == Key::Red {
        HeadStep::FreshStart
    } else if !ctx.online && !ctx.playing && !ctx.vod_playing {
        // The offline screen: Back leaves the app, other keys wait (the players are above it)
        if key == Key::Back { HeadStep::ExitApp } else { HeadStep::Used }
    } else {
        HeadStep::Panel
    };
    Head { close_help, step }
}

/// Second half of `route`, after the panel
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tail {
    /// Green/Yellow/Voice: leave the menu and the players, then
    OpenSearch,
    /// Voice: open Søg and listen at once (where the device can; else the toast "Tale virker ikke på denne enhed.")
    OpenSearchVoice,
    /// Green logged in: open "Mit indhold" (`/mit-indhold`)
    OpenMitIndhold,
    /// Green logged out: the account screen, then on to "Mit indhold" once logged in
    LoginThenMitIndhold,
    /// A player has the key: a number key first (`number_key`), else the player's own `on_key`
    Player { vod: bool },
    /// The menu has the key; if it does not use it: Back leaves the menu, else `number_key`
    Menu,
    /// The top view has the key. `retry_first`: OK on a screen whose content failed tries again before anything else.
    /// If the view does not use the key: `view_fallback`
    View { retry_first: bool },
}

pub fn route_tail(key: Key, ctx: &RouteCtx) -> Tail {
    if matches!(key, Key::Green | Key::Yellow | Key::Voice) {
        return match key {
            Key::Voice => Tail::OpenSearchVoice,
            Key::Yellow => Tail::OpenSearch,
            _ if ctx.logged_in => Tail::OpenMitIndhold,
            _ => Tail::LoginThenMitIndhold,
        };
    }
    if ctx.playing || ctx.vod_playing {
        return Tail::Player { vod: !ctx.playing };
    }
    if ctx.menu_focused {
        return Tail::Menu;
    }
    Tail::View { retry_first: key == Key::Ok }
}

/// What is left after the top view did not use a key
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// Up from the top of a section's first screen: focus the menu
    FocusMenu,
    /// One step back
    Back,
    Number(NumberAction),
    Unused,
}

/// `route`'s end: `stack_empty`: on a section itself (nothing pushed); `at_top`: the view says Up leaves it
pub fn view_fallback(key: Key, stack_empty: bool, at_top: bool, channels: usize) -> Fallback {
    if key == Key::Up && stack_empty && at_top {
        return Fallback::FocusMenu;
    }
    if key == Key::Back {
        return Fallback::Back;
    }
    number_key(key, channels).map_or(Fallback::Unused, Fallback::Number)
}

/// After the menu did not use a key (`menuFocused` branch)
pub fn menu_fallback(key: Key, channels: usize) -> Fallback {
    if key == Key::Back {
        // Leaves the menu (the view has focus again)
        return Fallback::Back;
    }
    number_key(key, channels).map_or(Fallback::Unused, Fallback::Number)
}

/// The screen the user is on, for the help (`helpPlace`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Detail,
    Search,
    Settings,
    Guide,
    Live,
    /// Page or grid
    Tiles,
    Other,
}

pub fn help_place(playing: bool, vod_playing: bool, online: bool, menu_focused: bool, view: ViewKind, stack_empty: bool) -> HelpPlace {
    if playing {
        return HelpPlace::LivePlayer;
    }
    if vod_playing {
        return HelpPlace::VodPlayer;
    }
    if !online {
        return HelpPlace::Offline;
    }
    if menu_focused {
        return HelpPlace::Menu;
    }
    match view {
        ViewKind::Detail => HelpPlace::Detail,
        ViewKind::Search => HelpPlace::Search,
        ViewKind::Settings => HelpPlace::Settings,
        ViewKind::Guide => HelpPlace::Guide,
        ViewKind::Live => HelpPlace::Live,
        // Up from the top row reaches the menu only on the sections themselves
        ViewKind::Tiles => {
            if stack_empty { HelpPlace::Section } else { HelpPlace::Tiles }
        }
        ViewKind::Other => HelpPlace::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> RouteCtx {
        RouteCtx {
            colour_keys: true,
            help_open: false,
            online: true,
            playing: false,
            vod_playing: false,
            panel_open: false,
            menu_focused: false,
            logged_in: false,
            channels: 4,
        }
    }

    #[test]
    fn web_codes() {
        assert_eq!(Key::from_web_code(37), Some(Key::Left));
        assert_eq!(Key::from_web_code(13), Some(Key::Ok));
        assert_eq!(Key::from_web_code(461), Some(Key::Back));
        assert_eq!(Key::from_web_code(48), Some(Key::Digit(0)));
        assert_eq!(Key::from_web_code(57), Some(Key::Digit(9)));
        assert_eq!(Key::from_web_code(1056), Some(Key::List));
        assert_eq!(Key::from_web_code(458), Some(Key::Guide));
        assert_eq!(Key::from_web_code(406), Some(Key::Blue));
        assert_eq!(Key::from_web_code(10013), Some(Key::Hold));
        assert_eq!(Key::from_web_code(10084), Some(Key::Voice));
        assert_eq!(Key::from_web_code(1), None);
    }

    #[test]
    fn remote_kind_settings() {
        assert_eq!(RemoteKind::resolve(Some("gtv"), false), RemoteKind::Gtv);
        assert_eq!(RemoteKind::resolve(Some("lg"), true), RemoteKind::Lg);
        assert_eq!(RemoteKind::resolve(Some("x"), true), RemoteKind::Gtv);
        assert_eq!(RemoteKind::resolve(None, false), RemoteKind::Lg);
        assert!(RemoteKind::Gtv.hold_ok() && !RemoteKind::Lg.hold_ok());
        assert!(colour_keys_enabled(None));
        assert!(colour_keys_enabled(Some(true)));
        assert!(!colour_keys_enabled(Some(false)));
    }

    #[test]
    fn repeats_are_dropped() {
        let mut k = KeyInput::new();
        assert_eq!(k.down(Key::Right, 1000), Some(Key::Right));
        assert_eq!(k.down(Key::Right, 1050), None);
        assert_eq!(k.down(Key::Left, 1060), Some(Key::Left), "another key passes");
        assert_eq!(k.down(Key::Left, 1139), None);
        assert_eq!(k.down(Key::Left, 1140), Some(Key::Left), "80 ms after the last delivered");
    }

    #[test]
    fn ok_without_hold_acts_on_press() {
        let mut k = KeyInput::new();
        assert_eq!(k.down(Key::Ok, 0), Some(Key::Ok));
        assert_eq!(k.up(Key::Ok, 50), None);
        assert_eq!(k.tick(10_000), None);
    }

    #[test]
    fn ok_with_hold_acts_on_release_or_sends_hold() {
        let mut k = KeyInput::new();
        k.set_hold_ok(true);
        assert_eq!(k.down(Key::Ok, 0), None);
        assert_eq!(k.down(Key::Ok, 100), None, "auto-repeat while held");
        assert_eq!(k.next_tick(), Some(500));
        assert_eq!(k.tick(499), None);
        assert_eq!(k.up(Key::Ok, 300), Some(Key::Ok));
        assert_eq!(k.next_tick(), None);
        // Held
        assert_eq!(k.down(Key::Ok, 1000), None);
        assert_eq!(k.tick(1500), Some(Key::Hold));
        assert_eq!(k.tick(1600), None, "once");
        assert_eq!(k.up(Key::Ok, 1700), None, "no OK after a hold");
        // An up without a down is nothing; other keys unaffected
        assert_eq!(k.up(Key::Ok, 2000), None);
        assert_eq!(k.down(Key::Up, 2100), Some(Key::Up));
        // Switching the setting cancels a pending hold
        assert_eq!(k.down(Key::Ok, 3000), None);
        k.set_hold_ok(false);
        assert_eq!(k.tick(4000), None);
    }

    #[test]
    fn repeats_flagged_by_sdl_keep_the_press_going_and_a_fresh_down_restarts_it() {
        let mut k = KeyInput::new();
        k.set_hold_ok(true);
        assert_eq!(k.down_raw(Key::Ok, false, 0), None);
        // Typematic repeats every 100 ms (flagged, or not flagged but too soon to be a new press)
        assert_eq!(k.down_raw(Key::Ok, true, 100), None);
        assert_eq!(k.down_raw(Key::Ok, false, 200), None);
        assert_eq!(k.down_raw(Key::Ok, true, 300), None);
        assert_eq!(k.tick(499), None, "the repeats did not restart the clock");
        assert_eq!(k.tick(500), Some(Key::Hold));
        assert_eq!(k.down_raw(Key::Ok, true, 600), None);
        assert_eq!(k.up(Key::Ok, 700), None, "no OK after a hold");
        // The up of a press was lost: a fresh down much later is a new press
        assert_eq!(k.down_raw(Key::Ok, false, 5000), None);
        assert_eq!(k.down_raw(Key::Ok, false, 6000), None, "not a repeat: starts over");
        assert_eq!(k.tick(6200), None);
        assert_eq!(k.up(Key::Ok, 6300), Some(Key::Ok));
    }

    #[test]
    fn a_hold_whose_up_never_came_is_let_go() {
        let mut k = KeyInput::new();
        k.set_hold_ok(true);
        k.down_raw(Key::Ok, false, 0);
        assert_eq!(k.next_tick(), Some(HOLD_MS));
        assert_eq!(k.tick(HOLD_MS), Some(Key::Hold));
        k.down_raw(Key::Ok, true, 800);
        assert_eq!(k.next_tick(), Some(800 + OK_STALE_MS));
        assert_eq!(k.tick(800 + OK_STALE_MS - 1), None);
        assert_eq!(k.tick(800 + OK_STALE_MS), None);
        assert_eq!(k.next_tick(), None, "released");
        // The next press works again
        assert_eq!(k.down_raw(Key::Ok, false, 5000), None);
        assert_eq!(k.up(Key::Ok, 5100), Some(Key::Ok));
    }

    #[test]
    fn number_keys() {
        assert_eq!(number_key(Key::Digit(1), 4), Some(NumberAction::Channel(0)));
        assert_eq!(number_key(Key::Digit(4), 4), Some(NumberAction::Channel(3)));
        assert_eq!(number_key(Key::Digit(4), 3), None, "that channel is not loaded");
        assert_eq!(number_key(Key::Digit(5), 0), Some(NumberAction::Live));
        assert_eq!(number_key(Key::Digit(6), 4), None);
        assert_eq!(number_key(Key::Digit(0), 4), None, "0 is left to the screens");
        assert_eq!(
            number_key(Key::Digit(8), 4),
            Some(NumberAction::Category { path: "/kategorier/dokumentar", title: "Dokumentar" })
        );
        assert_eq!(
            number_key(Key::Digit(9), 4),
            Some(NumberAction::Category { path: "/kategorier/nyhederogdebat", title: "Nyheder" })
        );
        assert_eq!(number_key(Key::Ok, 4), None);
    }

    #[test]
    fn colour_keys_map_per_place() {
        assert_eq!(colour_action(Key::Red, HelpPlace::Detail), Some(ColourAction::FreshStart));
        assert_eq!(colour_action(Key::Green, HelpPlace::Detail), Some(ColourAction::MitIndhold));
        assert_eq!(colour_action(Key::Yellow, HelpPlace::Live), Some(ColourAction::Search));
        assert_eq!(colour_action(Key::Blue, HelpPlace::LivePlayer), Some(ColourAction::Blue(BlueAction::InfoBar)));
        assert_eq!(colour_action(Key::Blue, HelpPlace::VodPlayer), Some(ColourAction::Blue(BlueAction::InfoBar)));
        assert_eq!(colour_action(Key::Blue, HelpPlace::Guide), Some(ColourAction::Blue(BlueAction::More)));
        assert_eq!(colour_action(Key::Blue, HelpPlace::Live), Some(ColourAction::Blue(BlueAction::More)));
        assert_eq!(colour_action(Key::Blue, HelpPlace::Search), Some(ColourAction::Blue(BlueAction::Nothing)));
        assert_eq!(colour_action(Key::Ok, HelpPlace::Search), None);
    }

    #[test]
    fn head_colour_keys_off_swallows_colours_only() {
        let mut c = ctx();
        c.colour_keys = false;
        for k in [Key::Red, Key::Green, Key::Yellow, Key::Blue] {
            assert_eq!(route_head(k, &c), Head { close_help: false, step: HeadStep::Used }, "{k:?}");
        }
        assert_eq!(route_head(Key::Guide, &c).step, HeadStep::OpenHelp);
        assert_eq!(route_head(Key::Ok, &c).step, HeadStep::Panel);
    }

    #[test]
    fn head_guide_red_offline() {
        let c = ctx();
        assert_eq!(route_head(Key::Guide, &c).step, HeadStep::OpenHelp);
        assert_eq!(route_head(Key::Red, &c).step, HeadStep::FreshStart);
        let mut off = ctx();
        off.online = false;
        assert_eq!(route_head(Key::Back, &off).step, HeadStep::ExitApp);
        assert_eq!(route_head(Key::Ok, &off).step, HeadStep::Used);
        assert_eq!(route_head(Key::Digit(1), &off).step, HeadStep::Used);
        // Red works offline too (it comes before), and players keep their keys
        assert_eq!(route_head(Key::Red, &off).step, HeadStep::FreshStart);
        off.playing = true;
        assert_eq!(route_head(Key::Back, &off).step, HeadStep::Panel);
    }

    #[test]
    fn head_while_help_is_open() {
        let mut c = ctx();
        c.help_open = true;
        assert_eq!(route_head(Key::Up, &c), Head { close_help: false, step: HeadStep::Used });
        assert_eq!(route_head(Key::Hold, &c), Head { close_help: false, step: HeadStep::Used });
        assert_eq!(route_head(Key::Guide, &c), Head { close_help: true, step: HeadStep::Used });
        assert_eq!(route_head(Key::Back, &c), Head { close_help: true, step: HeadStep::Used });
        assert_eq!(route_head(Key::Ok, &c), Head { close_help: true, step: HeadStep::Used });
        // Another key closes it and goes on
        assert_eq!(route_head(Key::Digit(5), &c), Head { close_help: true, step: HeadStep::Panel });
        assert_eq!(route_head(Key::Red, &c), Head { close_help: true, step: HeadStep::FreshStart });
    }

    #[test]
    fn tail_routes() {
        let mut c = ctx();
        assert_eq!(route_tail(Key::Yellow, &c), Tail::OpenSearch);
        assert_eq!(route_tail(Key::Voice, &c), Tail::OpenSearchVoice);
        assert_eq!(route_tail(Key::Green, &c), Tail::LoginThenMitIndhold);
        c.logged_in = true;
        assert_eq!(route_tail(Key::Green, &c), Tail::OpenMitIndhold);
        assert_eq!(route_tail(Key::Ok, &c), Tail::View { retry_first: true });
        assert_eq!(route_tail(Key::Left, &c), Tail::View { retry_first: false });
        c.menu_focused = true;
        assert_eq!(route_tail(Key::Left, &c), Tail::Menu);
        c.playing = true;
        assert_eq!(route_tail(Key::Left, &c), Tail::Player { vod: false });
        c.playing = false;
        c.vod_playing = true;
        assert_eq!(route_tail(Key::Left, &c), Tail::Player { vod: true });
        // Search keys win over the players
        assert_eq!(route_tail(Key::Yellow, &c), Tail::OpenSearch);
    }

    #[test]
    fn fallbacks() {
        assert_eq!(view_fallback(Key::Up, true, true, 4), Fallback::FocusMenu);
        assert_eq!(view_fallback(Key::Up, false, true, 4), Fallback::Unused);
        assert_eq!(view_fallback(Key::Up, true, false, 4), Fallback::Unused);
        assert_eq!(view_fallback(Key::Back, false, false, 4), Fallback::Back);
        assert_eq!(view_fallback(Key::Digit(2), false, false, 4), Fallback::Number(NumberAction::Channel(1)));
        assert_eq!(menu_fallback(Key::Back, 4), Fallback::Back);
        assert_eq!(menu_fallback(Key::Digit(5), 4), Fallback::Number(NumberAction::Live));
        assert_eq!(menu_fallback(Key::Left, 4), Fallback::Unused);
    }

    #[test]
    fn help_places() {
        use ViewKind::*;
        assert_eq!(help_place(true, false, true, false, Tiles, true), HelpPlace::LivePlayer);
        assert_eq!(help_place(false, true, true, false, Tiles, true), HelpPlace::VodPlayer);
        assert_eq!(help_place(false, false, false, false, Tiles, true), HelpPlace::Offline);
        assert_eq!(help_place(false, false, true, true, Tiles, true), HelpPlace::Menu);
        assert_eq!(help_place(false, false, true, false, Detail, false), HelpPlace::Detail);
        assert_eq!(help_place(false, false, true, false, Search, true), HelpPlace::Search);
        assert_eq!(help_place(false, false, true, false, Tiles, true), HelpPlace::Section);
        assert_eq!(help_place(false, false, true, false, Tiles, false), HelpPlace::Tiles);
        assert_eq!(help_place(false, false, true, false, Other, false), HelpPlace::Other);
    }
}
