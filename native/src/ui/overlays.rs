//! Shell-wide overlays: the toast (src/ui/toast.ts, `#toast` in bolli.css) and the screen shown while the TV has no
//! internet (src/ui/offline.ts, `.bd-offline`). Both are drawn by the app shell above the screens; the toast over the
//! players too.

use super::gfx::{Gfx, font, rect, rgba, white};
use super::theme::{F_TOAST, H, W};

/// `.bd-screen-title` 40 px and `.bd-screen-text` 21 px, x 1.5
const F_TITLE: super::gfx::Font = font(60, true);
const F_TEXT: super::gfx::Font = font(32, false);
const TITLE: &str = "Ingen internetforbindelse";
const TEXT: &str = "Tjek tv'ets netværk. Kanal fortsætter af sig selv, når forbindelsen er tilbage.";

/// The toast: frosted glass in the web app (a see-through dark tint with a light sheen, a bright top edge and a soft
/// edge); 720 wide (x 1.5), 48 from the bottom, the text centred and wrapped
pub fn draw_toast(gfx: &mut Gfx, text: &str) {
    let w = 1080;
    let lines = gfx.wrap(F_TOAST, text, w - 84, 3);
    let h = 48 + lines.len() as i32 * 40;
    let r = rect((W - w) / 2, H - 72 - h, w, h);
    gfx.round_fill(r, 24, rgba(40, 40, 46, 166));
    gfx.gradient_v(rect(r.x + 12, r.y, r.w - 24, r.h / 2), rgba(255, 255, 255, 255), 0.12, 0.02);
    gfx.round_ring(r, 24, 2, white(0.1));
    for (k, l) in lines.iter().enumerate() {
        let lw = gfx.measure(F_TOAST, l);
        gfx.text_in(F_TOAST, l, r.x + (w - lw) / 2, r.y + 24 + k as i32 * 40, 40, rgba(255, 255, 255, 255));
    }
}

/// "Ingen internetforbindelse": black over the whole app (the players lie above it and show their own message)
pub fn draw_offline(gfx: &mut Gfx) {
    gfx.fill(rect(0, 0, W, H), rgba(0, 0, 0, 255));
    // .bd-offline-box: left 290, top 270, 700 wide (x 1.5)
    let (x, w) = (435, 1050);
    let tw = gfx.measure(F_TITLE, TITLE);
    gfx.text_in(F_TITLE, TITLE, x + (w - tw) / 2, 405, 72, white(1.0));
    let mut y = 405 + 72 + 27;
    for line in gfx.wrap(F_TEXT, TEXT, w, 4) {
        let lw = gfx.measure(F_TEXT, &line);
        gfx.text_in(F_TEXT, &line, x + (w - lw) / 2, y, 45, white(0.8));
        y += 45;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offline_texts_are_the_web_apps() {
        assert_eq!(TITLE, "Ingen internetforbindelse");
        assert!(TEXT.starts_with("Tjek tv'ets netværk.") && TEXT.ends_with("tilbage."));
    }
}
