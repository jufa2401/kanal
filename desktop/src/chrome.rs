//! The window's own title bar controls and resize edges, where the desktop leaves decorations to the app.
//!
//! GPUI asks the compositor for server-side decorations (xdg-decoration). KDE and sway grant them and draw the title
//! bar themselves: nothing here is drawn then. GNOME has no xdg-decoration, so the window has no title bar, cannot
//! be moved and has no resize border unless the app draws them (`Decorations::Client`). The app's own top bar
//! (the section menu, the back bar) is then the title bar: a press on its empty space moves the window, a double
//! click maximizes, a right click opens the window menu, and the minimize/maximize/close buttons sit at its end, in
//! the order the desktop's button layout says. macOS keeps its own title bar (traffic lights): `client_decorated`
//! is None there.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;

/// How far into the window a press resizes it (the window has no invisible border outside its picture)
pub const EDGE: f32 = 6.0;
/// The corners' squares (both edges at once)
pub const CORNER: f32 = 12.0;
/// The window buttons' size
const BUTTON: f32 = 28.0;

/// The window draws its own decorations: Some(the edges tiled against the screen or other windows)
pub fn client_decorated(window: &Window) -> Option<Tiling> {
    #[cfg(target_os = "linux")]
    if let Decorations::Client { tiling } = window.window_decorations() {
        return Some(tiling);
    }
    let _ = window;
    None
}

/// A strip of the window where a press resizes it, in logical px from the window's top left
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub edge: ResizeEdge,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The resize strips of a `w`x`h` window: none along a tiled edge (a maximized window is tiled on all four), a
/// corner only where both its edges are free
pub fn resize_zones(w: f32, h: f32, tiling: Tiling) -> Vec<Zone> {
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    let c = CORNER.min(w / 2.0).min(h / 2.0);
    let mut z = Vec::new();
    let mut add = |on: bool, edge, x, y, zw: f32, zh: f32| {
        if on && zw > 0.0 && zh > 0.0 {
            z.push(Zone { edge, x, y, w: zw, h: zh });
        }
    };
    add(top, ResizeEdge::Top, c, 0.0, w - 2.0 * c, EDGE);
    add(bottom, ResizeEdge::Bottom, c, h - EDGE, w - 2.0 * c, EDGE);
    add(left, ResizeEdge::Left, 0.0, c, EDGE, h - 2.0 * c);
    add(right, ResizeEdge::Right, w - EDGE, c, EDGE, h - 2.0 * c);
    add(top && left, ResizeEdge::TopLeft, 0.0, 0.0, c, c);
    add(top && right, ResizeEdge::TopRight, w - c, 0.0, c, c);
    add(bottom && left, ResizeEdge::BottomLeft, 0.0, h - c, c, c);
    add(bottom && right, ResizeEdge::BottomRight, w - c, h - c, c, c);
    z
}

/// The edge a point is on, if any (the zones' hit test: GPUI's hitboxes do it in the app)
#[cfg(test)]
pub fn edge_at(zones: &[Zone], x: f32, y: f32) -> Option<ResizeEdge> {
    // Corners last in the list but first to win: they overlap nothing, so any order gives the same answer
    zones.iter().find(|z| x >= z.x && x < z.x + z.w && y >= z.y && y < z.y + z.h).map(|z| z.edge)
}

fn cursor_for(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// The resize strips as invisible elements over the window's edges (drawn last, on top of everything)
pub fn resize_handles(window: &Window, tiling: Tiling) -> Vec<AnyElement> {
    if window.is_fullscreen() || window.is_maximized() {
        return Vec::new();
    }
    let vs = window.viewport_size();
    resize_zones(f32::from(vs.width), f32::from(vs.height), tiling)
        .into_iter()
        .enumerate()
        .map(|(i, z)| {
            let edge = z.edge;
            div()
                .id(SharedString::from(format!("resize-{i}")))
                .absolute()
                .left(px(z.x))
                .top(px(z.y))
                .w(px(z.w))
                .h(px(z.h))
                .occlude()
                .cursor(cursor_for(edge))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    window.start_window_resize(edge);
                })
                .into_any_element()
        })
        .collect()
}

/// The desktop's window buttons for one end of the title bar (GNOME's button-layout; `start`: the left end)
fn buttons(window: &Window, cx: &App, start: bool) -> Vec<WindowButton> {
    #[cfg(target_os = "linux")]
    let layout = cx.button_layout().unwrap_or_else(WindowButtonLayout::linux_default);
    #[cfg(not(target_os = "linux"))]
    let layout = {
        let _ = cx;
        WindowButtonLayout { left: [None; MAX_BUTTONS_PER_SIDE], right: [Some(WindowButton::Minimize), Some(WindowButton::Maximize), Some(WindowButton::Close)] }
    };
    let can = window.window_controls();
    let side = if start { layout.left } else { layout.right };
    side.into_iter()
        .flatten()
        .filter(|b| match b {
            WindowButton::Minimize => can.minimize,
            WindowButton::Maximize => can.maximize,
            WindowButton::Close => true,
        })
        .collect()
}

/// The window buttons for one end of the title bar, styled as the app's round buttons; None when there are none
pub fn controls(window: &Window, cx: &App, start: bool) -> Option<AnyElement> {
    let list = buttons(window, cx, start);
    if list.is_empty() {
        return None;
    }
    let maximized = window.is_maximized();
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .children(list.into_iter().map(|b| {
                let (id, icon) = match b {
                    WindowButton::Minimize => ("window-minimize", "icons/window-minimize.svg"),
                    WindowButton::Maximize if maximized => ("window-restore", "icons/window-restore.svg"),
                    WindowButton::Maximize => ("window-maximize", "icons/window-maximize.svg"),
                    WindowButton::Close => ("window-close", "icons/window-close.svg"),
                };
                let close = matches!(b, WindowButton::Close);
                div()
                    .id(id)
                    .w(px(BUTTON))
                    .h(px(BUTTON))
                    .rounded(px(BUTTON / 2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::white(0.1))
                    .hover(move |d| d.bg(if close { theme::live_red() } else { theme::white(0.25) }))
                    .cursor_pointer()
                    .child(svg().path(icon).size(px(14.0)).text_color(theme::white(0.9)))
                    // Not a title bar press (no move, no double-click maximize)
                    .on_any_mouse_down(|_, window, _| window.prevent_default())
                    .on_click(move |_, window, _| match b {
                        WindowButton::Minimize => window.minimize_window(),
                        WindowButton::Maximize => window.zoom_window(),
                        WindowButton::Close => window.remove_window(),
                    })
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{CORNER, EDGE, Zone, edge_at, resize_zones};
    use gpui_kit::{ResizeEdge, Tiling};

    #[test]
    fn a_free_window_resizes_on_all_edges_and_corners() {
        let z = resize_zones(1280.0, 720.0, Tiling::default());
        assert_eq!(z.len(), 8);
        assert_eq!(edge_at(&z, 640.0, 0.0), Some(ResizeEdge::Top));
        assert_eq!(edge_at(&z, 640.0, 719.0), Some(ResizeEdge::Bottom));
        assert_eq!(edge_at(&z, 0.0, 360.0), Some(ResizeEdge::Left));
        assert_eq!(edge_at(&z, 1279.5, 360.0), Some(ResizeEdge::Right));
        assert_eq!(edge_at(&z, 1.0, 1.0), Some(ResizeEdge::TopLeft));
        assert_eq!(edge_at(&z, 1279.0, 0.0), Some(ResizeEdge::TopRight));
        assert_eq!(edge_at(&z, 2.0, 719.0), Some(ResizeEdge::BottomLeft));
        assert_eq!(edge_at(&z, 1275.0, 715.0), Some(ResizeEdge::BottomRight));
        // Inside: the app's
        assert_eq!(edge_at(&z, EDGE, 360.0), None);
        assert_eq!(edge_at(&z, 640.0, EDGE), None);
        assert_eq!(edge_at(&z, 640.0, 360.0), None);
        // The window buttons (right end of the 64 px bar, vertically centred) are clear of the top-right corner
        assert_eq!(edge_at(&z, 1280.0 - 16.0 - 14.0, 32.0), None);
    }

    #[test]
    fn strips_do_not_overlap() {
        let z = resize_zones(800.0, 450.0, Tiling::default());
        for (i, a) in z.iter().enumerate() {
            for b in &z[i + 1..] {
                let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn tiled_edges_do_not_resize() {
        assert!(resize_zones(2560.0, 1440.0, Tiling::tiled()).is_empty(), "maximized");
        // Snapped to the left half: only the right edge is free
        let z = resize_zones(1280.0, 1440.0, Tiling { top: true, left: true, bottom: true, right: false });
        assert_eq!(z.iter().map(|z| z.edge).collect::<Vec<_>>(), vec![ResizeEdge::Right]);
        assert_eq!(z[0], Zone { edge: ResizeEdge::Right, x: 1280.0 - EDGE, y: CORNER, w: EDGE, h: 1440.0 - 2.0 * CORNER });
    }

    #[test]
    fn a_tiny_window_keeps_its_corners_inside() {
        let z = resize_zones(16.0, 10.0, Tiling::default());
        assert!(z.iter().all(|z| z.x >= 0.0 && z.y >= 0.0 && z.x + z.w <= 16.0 && z.y + z.h <= 10.0));
    }
}
