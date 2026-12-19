//! The app's volume and the user's mute, kept in the store. The level (0.0-1.0) moves in even steps; the player gets
//! level³ as its linear gain, so each step sounds about as loud a change as the last (as the TV's and the OS's sliders
//! do). The user's mute is apart from a preview clip's (`Video::play_clip` mutes those whatever this says).
//!
//! Keys in a player: + and − (or the wheel over the picture or the speaker button) change it, M mutes; the speaker
//! button mutes too. Linux: GStreamer's `volume` is the PipeWire/PulseAudio stream's, so GNOME's per-app volume shows
//! and moves the same level.

use kanal_core::api::store::{Store, keys};

/// One press of + or −, one notch of the wheel
pub const STEP: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Audio {
    /// 0.0-1.0, on the steps of `STEP`
    pub level: f64,
    pub muted: bool,
}

impl Default for Audio {
    fn default() -> Self {
        Audio { level: 1.0, muted: false }
    }
}

impl Audio {
    pub fn load(store: &Store) -> Audio {
        let level = store.load::<f64>(keys::VOLUME).filter(|v| v.is_finite()).map_or(1.0, |v| v.clamp(0.0, 1.0));
        Audio { level, muted: store.load::<bool>(keys::MUTED).unwrap_or(false) }
    }

    pub fn save(self, store: &Store) {
        store.save(keys::VOLUME, &self.level);
        store.save(keys::MUTED, &self.muted);
    }

    /// The player's linear gain for the level
    pub fn gain(self) -> f64 {
        self.level.clamp(0.0, 1.0).powi(3)
    }

    /// Sound off: muted, or the level at nothing
    pub fn silent(self) -> bool {
        self.muted || self.level <= 0.0
    }

    /// `steps` up (+) or down (−); turning it up unmutes
    pub fn nudge(&mut self, steps: i32) {
        let n = (self.level / STEP).round() as i32 + steps;
        self.level = (f64::from(n.clamp(0, (1.0 / STEP).round() as i32)) * STEP).clamp(0.0, 1.0);
        if steps > 0 {
            self.muted = false;
        }
    }

    pub fn toggle_mute(&mut self) {
        if self.muted {
            self.muted = false;
            // Unmuting at nothing gives a level you can hear
            if self.level <= 0.0 {
                self.level = 2.0 * STEP;
            }
        } else {
            self.muted = true;
        }
    }

    /// What the volume indicator says beside its icon
    pub fn label(self) -> String {
        if self.silent() { "Lyd fra".to_string() } else { format!("{} %", (self.level * 100.0).round()) }
    }

    /// The slider's level (0.0-1.0, not on the steps): a level unmutes, nothing mutes
    pub fn set(&mut self, level: f64) {
        self.level = if level.is_finite() { level.clamp(0.0, 1.0) } else { self.level };
        self.muted = self.level <= 0.0;
    }

    /// The speaker button's icon
    pub fn icon(self) -> &'static str {
        if self.silent() {
            "icons/volume-x.svg"
        } else if self.level < 0.5 {
            "icons/volume-1.svg"
        } else {
            "icons/volume-2.svg"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stay_on_the_grid_and_in_range() {
        let mut a = Audio::default();
        a.nudge(1);
        assert_eq!(a.level, 1.0);
        a.nudge(-3);
        assert!((a.level - 0.85).abs() < 1e-9);
        a.nudge(-100);
        assert_eq!(a.level, 0.0);
        assert!(a.silent());
        assert_eq!(a.label(), "Lyd fra");
        a.nudge(2);
        assert!((a.level - 0.1).abs() < 1e-9);
        assert_eq!(a.label(), "10 %");
    }

    #[test]
    fn the_gain_is_the_cube_so_steps_sound_even() {
        let a = Audio { level: 0.5, muted: false };
        assert!((a.gain() - 0.125).abs() < 1e-9);
        assert_eq!(Audio::default().gain(), 1.0);
    }

    #[test]
    fn turning_it_up_unmutes_and_unmuting_at_nothing_is_audible() {
        let mut a = Audio { level: 0.6, muted: true };
        a.nudge(-1);
        assert!(a.muted, "down keeps the mute");
        a.nudge(1);
        assert!(!a.muted);
        let mut z = Audio { level: 0.0, muted: true };
        z.toggle_mute();
        assert!(!z.silent());
        assert_eq!(z.icon(), "icons/volume-1.svg");
        z.toggle_mute();
        assert_eq!(z.icon(), "icons/volume-x.svg");
    }

    #[test]
    fn it_is_kept_and_a_bad_value_is_not() {
        let dir = std::env::temp_dir().join(format!("kanal-audio-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let store = Store::open(dir.join("store.json"));
        assert_eq!(Audio::load(&store), Audio::default());
        Audio { level: 0.35, muted: true }.save(&store);
        assert_eq!(Audio::load(&Store::open(dir.join("store.json"))), Audio { level: 0.35, muted: true });
        store.save(keys::VOLUME, &7.0);
        assert_eq!(Audio::load(&store).level, 1.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_slider_sets_any_level_and_mutes_at_nothing() {
        let mut a = Audio { level: 0.5, muted: true };
        a.set(0.37);
        assert!((a.level - 0.37).abs() < 1e-9 && !a.muted);
        a.set(-1.0);
        assert!(a.level == 0.0 && a.muted && a.silent());
        a.set(f64::NAN);
        assert_eq!(a.level, 0.0);
    }
}
