//! macOS: the display's modes from CoreGraphics, switched for the app only (`kCGConfigureForAppOnly`: macOS restores
//! the mode when the app quits, also after a crash).

use objc2_core_foundation::{CFArray, CFRetained};
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode,
    CGConfigureOption, CGDisplayConfigRef, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayMode, CGError,
};

use super::{Mode, fits, pick};

/// A display switched to another mode, with the mode to go back to
pub struct Switched {
    pub display: u32,
    original: CFRetained<CGDisplayMode>,
}

fn mode_of(m: &CGDisplayMode) -> Mode {
    Mode {
        width: CGDisplayMode::width(Some(m)),
        height: CGDisplayMode::height(Some(m)),
        pixel_width: CGDisplayMode::pixel_width(Some(m)),
        pixel_height: CGDisplayMode::pixel_height(Some(m)),
        hz: CGDisplayMode::refresh_rate(Some(m)),
    }
}

fn set_mode(display: u32, mode: &CGDisplayMode) -> Result<(), CGError> {
    let mut config: CGDisplayConfigRef = std::ptr::null_mut();
    // SAFETY: `config` is a valid out pointer; it is completed or cancelled on every path
    unsafe {
        let e = CGBeginDisplayConfiguration(&mut config);
        if e != CGError::Success {
            return Err(e);
        }
        let e = CGConfigureDisplayWithDisplayMode(config, display, Some(mode), None);
        if e != CGError::Success {
            CGCancelDisplayConfiguration(config);
            return Err(e);
        }
        let e = CGCompleteDisplayConfiguration(config, CGConfigureOption::ForAppOnly);
        if e != CGError::Success {
            return Err(e);
        }
    }
    Ok(())
}

/// Switches `display` to the mode `pick` chooses for `fps`; None when it fits already, no mode fits, or it failed
pub fn switch_for(display: u32, fps: f64) -> Option<Switched> {
    let current = CGDisplayCopyDisplayMode(display)?;
    let cur = mode_of(&current);
    // SAFETY: no options dictionary
    let all = unsafe { CGDisplayCopyAllDisplayModes(display, None) }?;
    // SAFETY: CGDisplayCopyAllDisplayModes returns an array of CGDisplayModeRef
    let all: &CFArray<CGDisplayMode> = unsafe { all.cast_unchecked() };
    let modes: Vec<CFRetained<CGDisplayMode>> = (0..all.len()).filter_map(|i| all.get(i)).collect();
    let described: Vec<Mode> = modes.iter().map(|m| mode_of(m)).collect();
    let rates: Vec<String> = {
        let mut r: Vec<i64> = described.iter().filter(|m| m.same_size(&cur)).map(|m| (m.hz * 100.0).round() as i64).collect();
        r.sort_unstable();
        r.dedup();
        r.into_iter().map(|x| format!("{}", x as f64 / 100.0)).collect()
    };
    let Some(i) = pick(&cur, &described, fps) else {
        let why = if fits(cur.hz, fps) { "fits already" } else { "no mode at this size fits" };
        eprintln!("kanal: display {display}: {fps:.2} fps video at {} Hz: {why} (rates at {}x{}: {})", cur.hz, cur.width, cur.height, rates.join(", "));
        return None;
    };
    let to = described[i];
    match set_mode(display, &modes[i]) {
        Ok(()) => {
            eprintln!("kanal: display {display}: {} Hz -> {} Hz for {fps:.2} fps video", cur.hz, to.hz);
            Some(Switched { display, original: current })
        }
        Err(e) => {
            eprintln!("kanal: display {display}: switching to {} Hz failed (CGError {})", to.hz, e.0);
            None
        }
    }
}

impl Switched {
    /// Back to the mode the display had
    pub fn restore(self) {
        let hz = CGDisplayMode::refresh_rate(Some(&self.original));
        match set_mode(self.display, &self.original) {
            Ok(()) => eprintln!("kanal: display {}: back to {hz} Hz", self.display),
            Err(e) => eprintln!("kanal: display {}: restoring {hz} Hz failed (CGError {})", self.display, e.0),
        }
    }
}
