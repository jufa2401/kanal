//! From SDL's key events to the keys the app routes (src/core/keys.ts `initKeys`): the scancode table
//! (`misc/sdlkeys.rs`), the 80 ms repeat filter and OK held on Google TV's remote (`misc::keymap::KeyInput`, fed with
//! key-down incl. its auto-repeat flag and key-up). Pure: the clock is passed in, the SDL event is decoded by the caller.

use crate::misc::keymap::{Key as MKey, KeyInput};
use crate::misc::sdlkeys::UnknownKeys;
use crate::ui::view::Key;

/// One keyboard event as SDL gave it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawKey {
    pub down: bool,
    /// SDL's auto-repeat flag of a key-down
    pub repeat: bool,
    pub scancode: i32,
    pub keycode: i32,
}

#[derive(Debug, Default)]
pub struct KeyPump {
    input: KeyInput,
    unknown: UnknownKeys,
}

/// What a key event came to
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Pumped {
    /// The key to route now (a dropped repeat, OK waiting for its release, an up: none)
    pub key: Option<Key>,
    /// For the log: a key the table does not know, the first time
    pub note: Option<String>,
}

impl KeyPump {
    pub fn new() -> KeyPump {
        KeyPump::default()
    }

    /// Indstillinger › Fjernbetjening: Google TV's remote has OK held as a key of its own
    pub fn set_hold_ok(&mut self, on: bool) {
        self.input.set_hold_ok(on);
    }

    /// OK released without an event (the app was hidden)
    pub fn release(&mut self) {
        self.input.release_ok();
    }

    pub fn event(&mut self, raw: RawKey, now_ms: u64) -> Pumped {
        let key = Key::from_sdl(raw.scancode, raw.keycode);
        let Some(m) = key.misc() else {
            // A key the table does not know goes on as it is (the screens ignore it); a key-up carries nothing
            let note = if raw.down { self.unknown.note(raw.scancode, raw.keycode) } else { None };
            return Pumped { key: raw.down.then_some(key), note };
        };
        let out: Option<MKey> = if raw.down { self.input.down_raw(m, raw.repeat, now_ms) } else { self.input.up(m, now_ms) };
        Pumped { key: out.map(Key::from_misc), note: None }
    }

    /// Every loop turn: OK held long enough
    pub fn tick(&mut self, now_ms: u64) -> Option<Key> {
        self.input.tick(now_ms).map(Key::from_misc)
    }

    /// When `tick` next has something to do (ms on the caller's clock)
    pub fn next_tick(&self) -> Option<u64> {
        self.input.next_tick()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(scan: i32, repeat: bool) -> RawKey {
        RawKey { down: true, repeat, scancode: scan, keycode: 0 }
    }

    fn up(scan: i32) -> RawKey {
        RawKey { down: false, repeat: false, scancode: scan, keycode: 0 }
    }

    #[test]
    fn keys_pass_and_repeats_are_filtered() {
        let mut p = KeyPump::new();
        assert_eq!(p.event(down(79, false), 0).key, Some(Key::Right));
        assert_eq!(p.event(down(79, true), 40).key, None, "an auto-repeat sooner than 80 ms");
        assert_eq!(p.event(down(79, true), 90).key, Some(Key::Right));
        assert_eq!(p.event(up(79), 100).key, None, "an up is no key");
    }

    #[test]
    fn unknown_keys_go_on_and_are_noted_once() {
        let mut p = KeyPump::new();
        let first = p.event(down(777, false), 0);
        assert_eq!(first.key, Some(Key::Other(777)));
        assert!(first.note.is_some_and(|n| n.contains("777")));
        let again = p.event(down(777, true), 10);
        assert_eq!(again, Pumped { key: Some(Key::Other(777)), note: None });
        assert_eq!(p.event(up(777), 20), Pumped::default());
    }

    #[test]
    fn ok_acts_on_press_on_the_lg_remote_and_on_release_with_hold_on_google_tv() {
        let mut lg = KeyPump::new();
        assert_eq!(lg.event(down(40, false), 0).key, Some(Key::Ok));
        assert_eq!(lg.event(up(40), 100).key, None);
        assert_eq!(lg.tick(10_000), None);

        let mut g = KeyPump::new();
        g.set_hold_ok(true);
        assert_eq!(g.event(down(40, false), 0).key, None);
        assert_eq!(g.event(up(40), 200).key, Some(Key::Ok), "a short press acts on release");
        // Held: repeats, then the hold at 500 ms, no OK on release
        assert_eq!(g.event(down(40, false), 1000).key, None);
        assert_eq!(g.event(down(40, true), 1100).key, None);
        assert_eq!(g.next_tick(), Some(1500));
        assert_eq!(g.tick(1500), Some(Key::Hold));
        assert_eq!(g.event(up(40), 1800).key, None);
        assert_eq!(g.next_tick(), None);
    }

    #[test]
    fn other_keys_do_not_wait_for_ok() {
        let mut g = KeyPump::new();
        g.set_hold_ok(true);
        assert_eq!(g.event(down(82, false), 0).key, Some(Key::Up));
        assert_eq!(g.event(down(1056, false), 10).key, Some(Key::List));
        assert_eq!(g.event(down(458, false), 20).key, Some(Key::Guide));
    }

    #[test]
    fn release_forgets_a_pending_hold() {
        let mut g = KeyPump::new();
        g.set_hold_ok(true);
        g.event(down(40, false), 0);
        g.release();
        assert_eq!(g.tick(900), None);
        assert_eq!(g.next_tick(), None);
    }
}
