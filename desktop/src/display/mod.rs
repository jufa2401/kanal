//! The display's refresh rate matched to the video in full screen (Indstillinger › Tilpas skærmens Hz): DR's 25 and
//! 50 fps on a 60 Hz display judder (5:6 cadence), on 50 or 100 Hz every frame shows equally long. macOS has no
//! `AVDisplayCriteria` (tvOS/visionOS only), so the app picks a CoreGraphics display mode itself (`mac.rs`).
//! Linux has no switching yet: the matching rules below are macOS's only user there (kept and tested on both).
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
mod mac;

use kanal_core::session;

/// The store key of the setting (on unless switched off)
const KEY: &str = "desktop.matchRefreshRate";
/// No mode under this: a 25 Hz desktop flickers and makes the pointer and the bar jerky
const MIN_HZ: f64 = 48.0;

/// A display mode as far as matching cares
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub width: usize,
    pub height: usize,
    pub pixel_width: usize,
    pub pixel_height: usize,
    /// 0 when the display does not say
    pub hz: f64,
}

impl Mode {
    fn same_size(&self, o: &Mode) -> bool {
        (self.width, self.height, self.pixel_width, self.pixel_height) == (o.width, o.height, o.pixel_width, o.pixel_height)
    }
}

/// Whether a display at `hz` shows `fps` video without judder: each frame stays the same whole number of refreshes
pub fn fits(hz: f64, fps: f64) -> bool {
    if hz <= 0.0 || fps <= 0.0 {
        return false;
    }
    let k = (hz / fps).round();
    k >= 1.0 && (hz - k * fps).abs() < 0.5
}

/// The mode to switch to for `fps`: the lowest rate of at least 48 Hz at the current size that fits (50 Hz before
/// 100 Hz). None when the current mode fits already or no mode does.
pub fn pick(current: &Mode, modes: &[Mode], fps: f64) -> Option<usize> {
    if fits(current.hz, fps) {
        return None;
    }
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.same_size(current) && m.hz >= MIN_HZ && fits(m.hz, fps))
        .min_by(|a, b| a.1.hz.total_cmp(&b.1.hz))
        .map(|(i, _)| i)
}

/// The video's nominal frame rate from the measured ones: the median of the last samples, snapped to a standard
/// rate, once it has stayed the same for a while. AVPlayer's `currentVideoFrameRate` wanders (23 to 28 for DR's
/// 25 fps, lower while playback starts), the display must not follow it.
#[derive(Default)]
pub struct FrameRate {
    samples: std::collections::VecDeque<f32>,
    /// The snapped median after the last sample, and for how many samples it has not changed
    last: Option<f64>,
    same: usize,
}

/// Samples kept (one a tick: 100 ms in the on-demand player, 500 ms on live)
const RATE_SAMPLES: usize = 20;
/// Samples the snapped median must stay the same before it counts
const RATE_STABLE: usize = 10;
const STANDARD_RATES: [f64; 7] = [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94];

impl FrameRate {
    pub fn push(&mut self, fps: f32) {
        if fps <= 1.0 {
            return;
        }
        if self.samples.len() == RATE_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(fps);
        let now = self.snapped();
        if now.is_some() && now == self.last {
            self.same += 1;
        } else {
            self.last = now;
            self.same = 0;
        }
    }

    pub fn clear(&mut self) {
        *self = FrameRate::default();
    }

    /// The median of a full window, snapped to the nearest standard rate within 8 %
    fn snapped(&self) -> Option<f64> {
        if self.samples.len() < RATE_SAMPLES {
            return None;
        }
        let mut v: Vec<f32> = self.samples.iter().copied().collect();
        v.sort_by(f32::total_cmp);
        let median = f64::from(v[v.len() / 2]);
        let near = STANDARD_RATES.iter().copied().min_by(|a, b| (a - median).abs().total_cmp(&(b - median).abs()))?;
        ((near - median).abs() <= near * 0.08).then_some(near)
    }

    /// None until a full window's snapped median has held for `RATE_STABLE` samples
    pub fn nominal(&self) -> Option<f64> {
        if self.same >= RATE_STABLE { self.last } else { None }
    }
}

/// Tilpas skærmens Hz (on by default)
pub fn enabled() -> bool {
    session::store().load::<bool>(KEY) != Some(false)
}

pub fn set_enabled(on: bool) {
    session::store().save(KEY, &on);
}

/// Switches a display's mode while the app wants it (full screen, a video with a known frame rate) and back when it
/// no longer does, or when dropped. macOS puts the mode back by itself if the app quits or crashes: the switch is
/// made with `kCGConfigureForAppOnly`.
#[derive(Default)]
pub struct RefreshMatch {
    #[cfg(target_os = "macos")]
    switched: Option<mac::Switched>,
    /// The display and rounded rate last looked at (a display without a fitting mode is not asked again and again)
    looked: Option<(u32, i32)>,
}

impl RefreshMatch {
    /// `want`: the display (CGDirectDisplayID) and the video's frames per second, or None (not full screen, nothing
    /// playing, the setting off)
    pub fn update(&mut self, want: Option<(u32, f64)>) {
        let key = want.map(|(d, fps)| (d, fps.round() as i32));
        #[cfg(target_os = "macos")]
        {
            if let Some(s) = &self.switched
                && want.is_none_or(|(d, _)| d != s.display)
            {
                if let Some(s) = self.switched.take() {
                    s.restore();
                }
            }
            if let Some((display, fps)) = want
                && self.switched.is_none()
                && self.looked != key
            {
                self.switched = mac::switch_for(display, fps);
            }
        }
        self.looked = key;
    }
}

impl Drop for RefreshMatch {
    fn drop(&mut self) {
        self.update(None);
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameRate, Mode, fits, pick};

    #[test]
    fn the_nominal_rate_is_the_snapped_median_once_it_holds() {
        let wobble = [23.0, 27.0, 25.0, 24.0, 28.0, 26.0, 25.0, 23.0, 25.0, 27.0];
        let mut r = FrameRate::default();
        // Playback starting: slow frames first
        for f in [12.0, 18.0, 20.0, 22.0, 23.0, 23.0, 24.0, 24.0, 23.0, 24.0] {
            r.push(f);
        }
        for f in wobble {
            r.push(f);
        }
        assert_eq!(r.nominal(), None, "the first full window has not held yet");
        for _ in 0..3 {
            for f in wobble {
                r.push(f);
            }
        }
        assert_eq!(r.nominal(), Some(25.0));
        for _ in 0..(20 + 10) {
            r.push(49.4);
        }
        assert_eq!(r.nominal(), Some(50.0), "only the last samples count");
        r.clear();
        for _ in 0..40 {
            r.push(40.0);
        }
        assert_eq!(r.nominal(), None, "not near a standard rate");
    }

    fn m(w: usize, h: usize, hz: f64) -> Mode {
        Mode { width: w, height: h, pixel_width: w, pixel_height: h, hz }
    }

    #[test]
    fn which_rates_fit_which_video() {
        assert!(fits(50.0, 25.0) && fits(50.0, 50.0) && fits(100.0, 50.0) && fits(100.0, 25.0));
        assert!(!fits(60.0, 50.0) && !fits(60.0, 25.0) && !fits(30.0, 50.0));
        assert!(fits(60.0, 59.94) && fits(59.94, 29.97) && fits(120.0, 24.0));
        assert!(!fits(0.0, 50.0) && !fits(50.0, 0.0));
    }

    #[test]
    fn picks_the_lowest_fitting_rate_at_the_same_size() {
        let cur = m(1920, 1080, 60.0);
        let modes = [m(1920, 1080, 60.0), m(1920, 1080, 100.0), m(1920, 1080, 50.0), m(1920, 1080, 25.0), m(3840, 2160, 50.0)];
        assert_eq!(pick(&cur, &modes, 50.0), Some(2), "50 Hz before 100 Hz");
        assert_eq!(pick(&cur, &modes, 25.0), Some(2), "not the 25 Hz mode");
        assert_eq!(pick(&cur, &modes[..2], 50.0), Some(1), "100 Hz when there is no 50");
        assert_eq!(pick(&cur, &[m(1920, 1080, 60.0), m(3840, 2160, 50.0)], 50.0), None, "another size is not used");
        assert_eq!(pick(&m(1920, 1080, 50.0), &modes, 25.0), None, "50 Hz fits 25 fps already");
        assert_eq!(pick(&cur, &modes, 59.94), None, "60 Hz fits 59.94 already");
        let hidpi = Mode { width: 1920, height: 1080, pixel_width: 3840, pixel_height: 2160, hz: 60.0 };
        assert_eq!(pick(&hidpi, &modes, 50.0), None, "a HiDPI mode only switches to a HiDPI mode");
    }
}
