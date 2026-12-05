//! A development preview of the TV UI on the Mac (SDL3 build, host only; never set on the TV):
//! `KANAL_PREVIEW=<out.png>[,<seconds>[,<keys>]]` presses the keys (`down,down,right,ok,...`) one every 0.7 s
//! after the first 4 s, keeps drawing, saves the screen to the PNG after `seconds` (default 8) and quits.
//! Fonts: `KANAL_FONT` / `KANAL_FONT_BOLD` (LG's are on the TV only); data: `KANAL_DATA_DIR`.

use crate::ui::view::Key;
use std::time::{Duration, Instant};

pub struct Preview {
    pub path: String,
    end: Instant,
    keys: Vec<(Instant, Key)>,
}

/// A key by the name the env var uses
pub fn key_named(name: &str) -> Option<Key> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "ok" => Key::Ok,
        "back" => Key::Back,
        _ => return None,
    })
}

impl Preview {
    pub fn from_env() -> Option<Preview> {
        Preview::parse(&std::env::var("KANAL_PREVIEW").ok()?, Instant::now())
    }

    fn parse(spec: &str, start: Instant) -> Option<Preview> {
        let mut parts = spec.splitn(3, ',');
        let path = parts.next()?.trim().to_string();
        if path.is_empty() {
            return None;
        }
        let secs: f32 = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(8.0);
        let keys = parts
            .next()
            .unwrap_or("")
            .split(['+', ' ', ';'])
            .filter_map(key_named)
            .enumerate()
            .map(|(i, k)| (start + Duration::from_millis(4000 + 700 * i as u64), k))
            .collect();
        Some(Preview { path, end: start + Duration::from_secs_f32(secs), keys })
    }

    /// The key due now, if any
    pub fn next_key(&mut self, now: Instant) -> Option<Key> {
        if self.keys.first().is_some_and(|(at, _)| *at <= now) { Some(self.keys.remove(0).1) } else { None }
    }

    pub fn done(&self, now: Instant) -> bool {
        now >= self.end && self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_gives_path_time_and_keys_in_order() {
        let t0 = Instant::now();
        let mut p = Preview::parse("/tmp/x.png,12,down+down+right+nonsense+ok", t0).unwrap();
        assert_eq!(p.path, "/tmp/x.png");
        assert_eq!(p.next_key(t0), None);
        assert_eq!(p.next_key(t0 + Duration::from_secs(4)), Some(Key::Down));
        assert_eq!(p.next_key(t0 + Duration::from_secs(4)), None);
        assert_eq!(p.next_key(t0 + Duration::from_secs(10)), Some(Key::Down));
        assert_eq!(p.next_key(t0 + Duration::from_secs(10)), Some(Key::Right));
        assert_eq!(p.next_key(t0 + Duration::from_secs(10)), Some(Key::Ok));
        assert!(!p.done(t0 + Duration::from_secs(11)) && p.done(t0 + Duration::from_secs(12)));
        assert!(Preview::parse("", t0).is_none());
        assert!(Preview::parse("a.png", t0).is_some_and(|p| p.keys.is_empty()));
    }
}
