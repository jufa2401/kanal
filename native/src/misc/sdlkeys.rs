//! The remote's keys as LG's SDL delivers them, as one table (`ui::view::Key::from_sdl` reads it).
//!
//! What a key event carries on LG's SDL 2.0.x (the fork shifts `SDL_KeyboardEvent` by four bytes, see `sdl.rs`): the
//! keysym's first word is the SDL **scancode** (an ordinary one up to 286, LG's own above 300) and the second the SDL
//! keycode. Sources for the table:
//!
//! - MEASURED on the CX with `tv keys` (this app, 0.3-0.5): arrows 79-82, OK 40, digits 30-39, CH+/CH- as page up/down
//!   75/78, Back 482, colours 486-489.
//! - LG_PRIVATE: the other LG-private scancodes plx-native measured / read out of the TV's own evdev table
//!   (github.com/plxnative/plx-native, `docs/remote-keys.md`, §2): the Magic Remote's CH rocker is 480/481 (device-measured
//!   there 2026-11-30), `KEY_CHANNELUP/DOWN` 300/301, Escape 41 acts as Back on a keyboard.
//! - CANDIDATES: LIST and GUIDE. No SDL scancode of the remote's LIST / GUIDE has been measured by anyone we found
//!   (plx-native binds neither). The web app's codes (`KEY.LIST` 1056 and `KEY.GUIDE` 458 in `src/core/keys.ts`, webOS
//!   DOM key codes) are entered as candidates: LG's private scancodes (450 play, 451/452 FF/RW, 482 Back, 505 Exit)
//!   share their numbers with the DOM codes of the same keys only by chance, so these two are guesses until a TV says
//!   otherwise. Any key not in the table is logged once per code at info level (`unknown key`), and
//!   `<data dir>/keys.conf` can bind it without a rebuild (`list=<scancode>[,..]` / `guide=<scancode>[,..]`, one line
//!   each, `#` comments), so the next TV test settles it from the log.
//!
//! Scancodes below ~290 are keyboard keys; binding one to a remote button is how a USB keyboard would start doing remote
//! things, so the candidates stay out of that range.

use kanal_core::misc::keymap::Key;
use std::collections::HashSet;
use std::sync::OnceLock;

/// Measured on the CX (`Key::Digit` is done by range in `lookup`)
pub const MEASURED: &[(i32, Key)] = &[
    (40, Key::Ok),
    (79, Key::Right),
    (80, Key::Left),
    (81, Key::Down),
    (82, Key::Up),
    (75, Key::ChUp),
    (78, Key::ChDown),
    (482, Key::Back),
    (486, Key::Red),
    (487, Key::Green),
    (488, Key::Yellow),
    (489, Key::Blue),
];

/// LG-private codes from plx-native's measurements and Escape for a keyboard
pub const LG_PRIVATE: &[(i32, Key)] = &[(41, Key::Back), (300, Key::ChUp), (301, Key::ChDown), (480, Key::ChUp), (481, Key::ChDown)];

/// Unmeasured: the web app's webOS key codes for LIST and GUIDE
pub const CANDIDATES: &[(i32, Key)] = &[(1056, Key::List), (458, Key::Guide)];

/// The number keys: scancodes 30-38 are 1-9, 39 is 0
const NUM_1: i32 = 30;
const NUM_0: i32 = 39;

/// The remote's ▶ (LG-private 450) and ⏸ (SDL_SCANCODE_PAUSE 72), measured on the CX 2026-12-04
pub const SCAN_PLAY: i32 = 450;
pub const SCAN_PAUSE: i32 = 72;

/// Back is keycode 0x4000010E (AC_BACK) as well as scancode 482
pub const KEYCODE_BACK: i32 = 0x4000_010E;

/// Binds from `keys.conf`, read once at start (empty when there is none)
static OVERRIDES: OnceLock<Vec<(i32, Key)>> = OnceLock::new();

/// Parses `keys.conf`: `list=1056,458` / `guide=458`, `#` starts a comment, anything else is ignored. A scancode
/// measured or LG-private is not overridden (a typo cannot break OK); a candidate can be (the guess may be wrong)
pub fn parse_overrides(text: &str) -> Vec<(i32, Key)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((name, codes)) = line.split_once('=') else { continue };
        let key = match name.trim().to_ascii_lowercase().as_str() {
            "list" => Key::List,
            "guide" => Key::Guide,
            _ => continue,
        };
        for code in codes.split(',').filter_map(|c| c.trim().parse::<i32>().ok()) {
            if fixed_lookup(code).is_none() {
                out.push((code, key));
            }
        }
    }
    out
}

/// Reads the overrides from the data directory (once; call at start)
pub fn load_overrides(dir: &std::path::Path) {
    let text = std::fs::read_to_string(dir.join("keys.conf")).unwrap_or_default();
    let binds = parse_overrides(&text);
    if !binds.is_empty() {
        crate::log(&format!("keys.conf: {binds:?}"));
    }
    let _ = OVERRIDES.set(binds);
}

/// Digits and the keys somebody measured
fn fixed_lookup(scancode: i32) -> Option<Key> {
    if (NUM_1..NUM_0).contains(&scancode) {
        return Some(Key::Digit((scancode - NUM_1 + 1) as u8));
    }
    if scancode == NUM_0 {
        return Some(Key::Digit(0));
    }
    MEASURED.iter().chain(LG_PRIVATE).find(|(c, _)| *c == scancode).map(|&(_, k)| k)
}

fn table_lookup(scancode: i32) -> Option<Key> {
    fixed_lookup(scancode).or_else(|| CANDIDATES.iter().find(|(c, _)| *c == scancode).map(|&(_, k)| k))
}

/// The key a scancode is: the table, after `keys.conf`'s binds
pub fn lookup(scancode: i32) -> Option<Key> {
    OVERRIDES.get().and_then(|o| o.iter().find(|(c, _)| *c == scancode).map(|&(_, k)| k)).or_else(|| table_lookup(scancode))
}

/// Whether a scancode is one of the unmeasured candidates (for the log: "LIST/GUIDE candidate seen")
#[cfg(test)]
pub fn is_candidate(scancode: i32) -> bool {
    CANDIDATES.iter().any(|(c, _)| *c == scancode)
}

/// Each unknown (scancode, keycode) is reported once, so a TV test's log shows every key the remote sends that the
/// table does not know (and a held key does not fill it)
#[derive(Debug, Default)]
pub struct UnknownKeys {
    seen: HashSet<(i32, i32)>,
}

impl UnknownKeys {
    /// The log line for a key not in the table, the first time it comes
    pub fn note(&mut self, scancode: i32, keycode: i32) -> Option<String> {
        self.seen.insert((scancode, keycode)).then(|| format!("unknown key: scancode {scancode} keycode {keycode:#x} (bind it in keys.conf: list={scancode} / guide={scancode})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdl_codes() {
        assert_eq!(lookup(40), Some(Key::Ok));
        assert_eq!(lookup(30), Some(Key::Digit(1)));
        assert_eq!(lookup(38), Some(Key::Digit(9)));
        assert_eq!(lookup(39), Some(Key::Digit(0)));
        assert_eq!(lookup(482), Some(Key::Back));
        assert_eq!(lookup(41), Some(Key::Back));
        assert_eq!(lookup(75), Some(Key::ChUp));
        assert_eq!(lookup(489), Some(Key::Blue));
        assert_eq!(lookup(0), None);
    }

    #[test]
    fn measured_keys_resolve() {
        assert_eq!(table_lookup(40), Some(Key::Ok));
        assert_eq!(table_lookup(82), Some(Key::Up));
        assert_eq!(table_lookup(30), Some(Key::Digit(1)));
        assert_eq!(table_lookup(38), Some(Key::Digit(9)));
        assert_eq!(table_lookup(39), Some(Key::Digit(0)));
        assert_eq!(table_lookup(482), Some(Key::Back));
        assert_eq!(table_lookup(41), Some(Key::Back));
        assert_eq!(table_lookup(486), Some(Key::Red));
        assert_eq!(table_lookup(489), Some(Key::Blue));
        assert_eq!(table_lookup(75), Some(Key::ChUp));
        assert_eq!(table_lookup(78), Some(Key::ChDown));
    }

    #[test]
    fn the_magic_remote_rocker_and_channel_keys_zap() {
        assert_eq!(table_lookup(480), Some(Key::ChUp));
        assert_eq!(table_lookup(481), Some(Key::ChDown));
        assert_eq!(table_lookup(300), Some(Key::ChUp));
        assert_eq!(table_lookup(301), Some(Key::ChDown));
    }

    #[test]
    fn list_and_guide_are_the_web_apps_codes_until_measured() {
        assert_eq!(table_lookup(1056), Some(Key::List));
        assert_eq!(table_lookup(458), Some(Key::Guide));
        assert!(is_candidate(458) && is_candidate(1056) && !is_candidate(40));
    }

    #[test]
    fn unknown_codes_are_none_and_no_two_entries_share_a_code() {
        assert_eq!(table_lookup(0), None);
        assert_eq!(table_lookup(269), None, "AC_HOME is not bound");
        let all: Vec<i32> = MEASURED.iter().chain(LG_PRIVATE).chain(CANDIDATES).map(|e| e.0).collect();
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "a scancode listed twice");
        assert!(CANDIDATES.iter().all(|(c, _)| *c > 290), "candidates stay out of the keyboard range");
    }

    #[test]
    fn keys_conf_binds_list_and_guide() {
        let binds = parse_overrides("# comment\nlist = 500, 501\nGUIDE=502 # the guide key\nred=1\nnonsense\nlist=x\n");
        assert_eq!(binds, vec![(500, Key::List), (501, Key::List), (502, Key::Guide)]);
    }

    #[test]
    fn keys_conf_cannot_rebind_a_known_key_but_can_move_a_candidate() {
        assert_eq!(parse_overrides("list=40,500\nguide=482"), vec![(500, Key::List)]);
        assert_eq!(parse_overrides("guide=1056"), vec![(1056, Key::Guide)]);
    }

    #[test]
    fn an_unknown_key_is_logged_once() {
        let mut u = UnknownKeys::default();
        let first = u.note(512, 0).unwrap();
        assert!(first.contains("scancode 512") && first.contains("keys.conf"), "{first}");
        assert_eq!(u.note(512, 0), None);
        assert!(u.note(512, 7).is_some(), "another keycode is another key");
        assert!(u.note(513, 0).is_some());
    }
}
