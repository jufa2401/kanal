//! SDL3's events as the SDL2 events the app was written against (`app.rs` reads `kind`, `scancode`, `keycode`,
//! `repeat`, `window_event`), so the event loop, `lifecycle.rs` and `misc/sdlkeys.rs` stay as they are.
//!
//! - Keys: SDL3's `SDL_KeyboardEvent` is stock (no LG shift): scancode at +24, key at +28, the raw platform keycode at
//!   +34, `down`/`repeat` at +36/+37. webosbrew's SDL3 gives the remote's own keys scancodes of their own
//!   (`SDL_SCANCODE_WEBOS_*` 352-375, from LG's xkb keycodes: `src/events/SDL_scancode_webos.c`) and play/stop/FF/RW
//!   SDL's media scancodes. `to_lg` turns them into the numbers LG's SDL2 sent (measured on the CX: Back 482, colours
//!   486-489, Play 450, Pause 72, the Magic Remote's CH rocker 480/481), so `sdlkeys.rs`' table and `keys.conf` work
//!   unchanged. Ordinary keyboard scancodes (below 257: arrows, OK = Return 40, digits 30-39, Page up/down 75/78,
//!   Escape 41, Pause 72) are the same number in both. Anything else keeps a number of its own so it can be logged
//!   and bound in `keys.conf`: an SDL3 scancode without a mapping as `SDL3_BASE + scancode`, a key SDL3 has no
//!   scancode for (`SDL_SCANCODE_UNKNOWN`) as `RAW_BASE + raw keycode` (LIST, unmeasured, may well be one of these).
//! - Window events: SDL3 has one event type per window event (0x202 shown ... ); they come out as SDL2's
//!   `SDL_WINDOWEVENT` (0x200) with SDL2's sub-event number, which is what `lifecycle::edge_of` reads.
//! - App events (`SDL_EVENT_WILL_ENTER_BACKGROUND` 0x103 .. `DID_ENTER_FOREGROUND` 0x106), quit and key events have
//!   the same numbers in both.

/// An SDL3 scancode no remote key of the CX maps to (logged as `unknown key: scancode SDL3_BASE + n`)
pub const SDL3_BASE: i32 = 20_000;
/// A key SDL3 knows no scancode for: its raw (evdev) keycode
pub const RAW_BASE: i32 = 10_000;

/// SDL3 scancode -> the number LG's SDL2 sent for the same remote key
pub const REMOTE: &[(u32, i32)] = &[
    (367, 482), // SDL_SCANCODE_WEBOS_BACK -> Back
    (370, 486), // WEBOS_RED
    (371, 487), // WEBOS_GREEN
    (372, 488), // WEBOS_YELLOW
    (373, 489), // WEBOS_BLUE
    (365, 480), // WEBOS_CH_UP -> the CH rocker's up (ChUp)
    (366, 481), // WEBOS_CH_DOWN
    (374, 458), // WEBOS_GUIDE -> the Guide code `sdlkeys` binds
    (375, 505), // WEBOS_EXIT (only sent with SDL_WEBOS_ACCESS_POLICY_KEYS_EXIT, which this app leaves off)
    (262, 450), // SDL_SCANCODE_MEDIA_PLAY -> Play
    (263, 72),  // MEDIA_PAUSE -> Pause (on SDL2 the CX's ⏸ came as SDL_SCANCODE_PAUSE 72)
    (265, 451), // MEDIA_FAST_FORWARD -> LG's FF
    (266, 452), // MEDIA_REWIND -> LG's RW
];

/// The first SDL3 scancode that is not the same number in SDL2 (SDL3 renumbered the media keys from 257 on)
const SHARED_BELOW: u32 = 257;

/// The SDL2/LG scancode for an SDL3 key event's scancode and raw keycode
pub fn to_lg(scancode: u32, raw: u16) -> i32 {
    if scancode == 0 {
        return if raw == 0 { 0 } else { RAW_BASE + raw as i32 };
    }
    if let Some(&(_, lg)) = REMOTE.iter().find(|(s, _)| *s == scancode) {
        return lg;
    }
    if scancode < SHARED_BELOW { scancode as i32 } else { SDL3_BASE + scancode as i32 }
}

pub const WINDOWEVENT: u32 = 0x200;
const SDL3_WINDOW_FIRST: u32 = 0x202;
const SDL3_WINDOW_LAST: u32 = 0x2FF;

/// SDL3 window event type -> SDL2's `SDL_WindowEventID` (0 = none of SDL2's)
pub fn window_sub_event(kind: u32) -> u8 {
    match kind {
        0x202 => 1,  // SHOWN
        0x203 => 2,  // HIDDEN
        0x204 => 3,  // EXPOSED
        0x205 => 4,  // MOVED
        0x206 => 5,  // RESIZED
        0x207 => 6,  // PIXEL_SIZE_CHANGED -> SIZE_CHANGED
        0x209 => 7,  // MINIMIZED
        0x20A => 8,  // MAXIMIZED
        0x20B => 9,  // RESTORED
        0x20C => 10, // MOUSE_ENTER
        0x20D => 11, // MOUSE_LEAVE
        0x20E => 12, // FOCUS_GAINED
        0x20F => 13, // FOCUS_LOST
        0x210 => 14, // CLOSE_REQUESTED -> CLOSE
        _ => 0,
    }
}

// An SDL3 event (128 bytes) read through SDL2's accessors (`sdl::Event` calls these when SDL3 is the backend)

fn u32_at(e: &[u8; 128], at: usize) -> u32 {
    u32::from_ne_bytes(e[at..at + 4].try_into().unwrap())
}

/// The type as SDL2 numbers it (window events folded into SDL_WINDOWEVENT)
pub fn kind(e: &[u8; 128]) -> u32 {
    let k = u32_at(e, 0);
    if (SDL3_WINDOW_FIRST..=SDL3_WINDOW_LAST).contains(&k) { WINDOWEVENT } else { k }
}

/// The key as LG's SDL2 numbered it (`to_lg`)
pub fn scancode(e: &[u8; 128]) -> i32 {
    to_lg(u32_at(e, 24), raw(e))
}

/// SDL3's virtual key code
pub fn keycode(e: &[u8; 128]) -> i32 {
    u32_at(e, 28) as i32
}

/// The platform's keycode (evdev) of a key event
pub fn raw(e: &[u8; 128]) -> u16 {
    u16::from_ne_bytes([e[34], e[35]])
}

pub fn repeat(e: &[u8; 128]) -> bool {
    e[37] != 0
}

/// SDL2's window sub-event for a window event, else 0
pub fn window_event(e: &[u8; 128]) -> u8 {
    if kind(e) == WINDOWEVENT { window_sub_event(u32_at(e, 0)) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{self, Edge};
    use crate::ui::view::Key;

    fn key_event(kind: u32, scancode: u32, key: u32, raw: u16, down: bool, repeat: bool) -> [u8; 128] {
        let mut e = [0u8; 128];
        e[0..4].copy_from_slice(&kind.to_ne_bytes());
        e[24..28].copy_from_slice(&scancode.to_ne_bytes());
        e[28..32].copy_from_slice(&key.to_ne_bytes());
        e[34..36].copy_from_slice(&raw.to_ne_bytes());
        e[36] = down as u8;
        e[37] = repeat as u8;
        e
    }

    fn key_of(sc: u32, r: u16) -> Key {
        let e = key_event(0x300, sc, 0, r, true, false);
        Key::from_sdl(scancode(&e), keycode(&e))
    }

    #[test]
    fn the_remote_keys_arrive_as_on_sdl2() {
        assert_eq!(key_of(82, 0), Key::Up);
        assert_eq!(key_of(81, 0), Key::Down);
        assert_eq!(key_of(80, 0), Key::Left);
        assert_eq!(key_of(79, 0), Key::Right);
        assert_eq!(key_of(40, 0), Key::Ok);
        assert_eq!(key_of(30, 0), Key::Digit(1));
        assert_eq!(key_of(39, 0), Key::Digit(0));
        assert_eq!(key_of(367, 0), Key::Back);
        assert_eq!(key_of(41, 0), Key::Back, "Escape on a keyboard");
        assert_eq!(key_of(370, 0), Key::Red);
        assert_eq!(key_of(373, 0), Key::Blue);
        assert_eq!(key_of(365, 0), Key::ChUp);
        assert_eq!(key_of(366, 0), Key::ChDown);
        assert_eq!(key_of(75, 0), Key::ChUp, "PAGE_UP, as CH+ came on SDL2");
        assert_eq!(key_of(374, 0), Key::Guide);
        assert_eq!(key_of(262, 0), Key::Play);
        assert_eq!(key_of(263, 0), Key::Pause);
        assert_eq!(key_of(72, 0), Key::Pause);
    }

    #[test]
    fn unmapped_keys_keep_a_number_of_their_own_outside_the_keyboard_range() {
        // SDL_SCANCODE_WEBOS_1, MEDIA_STOP: an SDL3 scancode without a mapping
        assert_eq!(to_lg(352, 0), SDL3_BASE + 352);
        assert_eq!(key_of(269, 0), Key::Other(SDL3_BASE + 269));
        // No scancode, only the raw keycode (an LG key SDL3's tables don't know)
        assert_eq!(to_lg(0, 412), RAW_BASE + 412);
        assert_eq!(to_lg(0, 0), 0);
        // keys.conf can bind them (they are beyond the measured codes it protects)
        let binds = crate::misc::sdlkeys::parse_overrides(&format!("list={}", RAW_BASE + 412));
        assert_eq!(binds.len(), 1);
    }

    #[test]
    fn no_sdl3_key_lands_on_a_different_sdl2_key_by_accident() {
        // SDL3 renumbered media keys from 257: none of those may pass through as an SDL2 number
        for s in 257..400u32 {
            let lg = to_lg(s, 0);
            assert!(REMOTE.iter().any(|(k, _)| *k == s) || lg >= SDL3_BASE, "{s} -> {lg}");
        }
    }

    #[test]
    fn key_fields_are_read_at_sdl3s_offsets() {
        let e = key_event(0x301, 40, 0x0d, 28, false, false);
        assert_eq!((kind(&e), scancode(&e), keycode(&e), raw(&e), repeat(&e)), (0x301, 40, 0x0d, 28, false));
        let r = key_event(0x300, 79, 0x4000_004f, 106, true, true);
        assert!(repeat(&r));
        assert_eq!(window_event(&r), 0);
    }

    #[test]
    fn window_events_are_sdl2_window_events_for_the_lifecycle() {
        let at = |k: u32| {
            let mut e = [0u8; 128];
            e[0..4].copy_from_slice(&k.to_ne_bytes());
            (kind(&e), window_event(&e))
        };
        assert_eq!(at(0x203), (lifecycle::WINDOWEVENT, 2));
        assert_eq!(lifecycle::edge_of(at(0x203).0, at(0x203).1), Some(Edge::Background));
        assert_eq!(lifecycle::edge_of(at(0x202).0, at(0x202).1), Some(Edge::Foreground));
        assert_eq!(lifecycle::edge_of(at(0x209).0, at(0x209).1), Some(Edge::Background), "minimized");
        assert_eq!(lifecycle::edge_of(at(0x20B).0, at(0x20B).1), Some(Edge::Foreground), "restored");
        // App events keep their numbers
        assert_eq!(at(0x103), (0x103, 0));
        assert_eq!(lifecycle::edge_of(0x104, 0), Some(Edge::Background));
        assert_eq!(at(0x20F), (lifecycle::WINDOWEVENT, 13));
        assert_eq!(lifecycle::edge_of(lifecycle::WINDOWEVENT, 13), None, "focus lost is no edge");
    }
}
