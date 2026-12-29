//! What every screen draws with: the artwork cache, the render context with its mouse wiring, tiles, rows of
//! tiles, buttons and bars.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::io::Read;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kanal_core::api::catalog::{self, Item, RowKind};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::KanalApp;
use crate::player::{PlayState, VideoRect};
use crate::screens::Live;
use crate::screens::clip::Spot;
use crate::theme;

/// What a downloaded image is, from its first bytes
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"\x89PNG") {
        Some(ImageFormat::Png)
    } else {
        None
    }
}

/// Pictures kept; past this the ones drawn longest ago go
const IMAGES_MAX: usize = 500;
const IMAGES_KEEP: usize = 380;
/// A picture whose download failed is asked for again after 2, 4, 8, 16 s (a laptop waking or changing network)
const IMAGE_TRIES: u32 = 5;

/// The pictures to drop before the next frame: the least recently drawn, down to `IMAGES_KEEP`, never one the
/// last frame (`last`) drew
fn evictable<T>(map: &HashMap<String, (T, u64)>, last: u64) -> Vec<String> {
    if map.len() <= IMAGES_MAX {
        return Vec::new();
    }
    let mut stale: Vec<(u64, &String)> = map.iter().filter(|(_, (_, used))| *used < last).map(|(k, (_, used))| (*used, k)).collect();
    stale.sort();
    stale.into_iter().take(map.len() - IMAGES_KEEP).map(|(_, k)| k.clone()).collect()
}

/// When a failed picture may be asked for again (`tries` failures so far)
fn retry_after(tries: u32) -> Option<Duration> {
    (tries < IMAGE_TRIES).then(|| Duration::from_secs(1u64 << tries.min(4)))
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Pictures the app has let go of. GPUI keeps every `Arc<Image>` it has drawn (its decoded BGRA in the app's asset
/// cache and a sprite in the window's atlas) until told to forget it, so dropping our `Arc` frees nothing. Whoever
/// drops a picture hands it here; `free_released` tells GPUI at the start of the next render, which has the window.
static RELEASED: Mutex<Vec<Arc<Image>>> = Mutex::new(Vec::new());

/// Hands pictures that will not be drawn again to GPUI's release (see `RELEASED`)
pub fn release(images: impl IntoIterator<Item = Arc<Image>>) {
    RELEASED.lock().unwrap().extend(images);
}

/// Frees the released pictures in GPUI: the sprite in every window's atlas, then the decoded image. Call at the start
/// of a render, before anything is drawn (a released picture is never one the last frame drew, see `evictable`).
pub fn free_released(window: &mut Window, cx: &mut App) {
    let released = std::mem::take(&mut *RELEASED.lock().unwrap());
    for img in released {
        if let Some(render) = img.clone().get_render_image(window, cx) {
            cx.drop_image(render, Some(&mut *window));
        }
        img.remove_asset(cx);
    }
}

/// A finished download: the address and the bytes or the failure
type Download = (String, Result<Vec<u8>, String>);

/// Artwork, downloaded by a few worker threads (GPUI's own HTTP client is a no-op unless the app sets one)
pub struct Images {
    jobs: mpsc::Sender<String>,
    done: Arc<Mutex<Vec<Download>>>,
    map: HashMap<String, (Arc<Image>, u64)>,
    requested: HashSet<String>,
    /// Pictures whose download failed: how often, and when they may be asked for again (None: given up)
    failed: HashMap<String, (u32, Option<Instant>)>,
    /// When `retry_due` last looked
    retry_seen: Option<Instant>,
    frame: u64,
}

impl Images {
    pub fn start(workers: usize, wake: Wake) -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        let rx = Arc::new(Mutex::new(rx));
        let done = Arc::new(Mutex::new(Vec::new()));
        let net = kanal_core::net::Net::new();
        for i in 0..workers {
            let (rx, done, net, wake) = (rx.clone(), done.clone(), net.clone(), wake.clone());
            let _ = std::thread::Builder::new().name(format!("img{i}")).spawn(move || {
                loop {
                    let next = rx.lock().map(|r| r.recv());
                    let Ok(Ok(url)) = next else { break };
                    let res = net.reader(&url).and_then(|r| {
                        let mut buf = Vec::new();
                        r.take(16 * 1024 * 1024).read_to_end(&mut buf).map_err(|e| format!("{url}: {e}"))?;
                        Ok(buf)
                    });
                    done.lock().unwrap().push((url, res));
                    wake();
                }
            });
        }
        Images { jobs: tx, done, map: HashMap::new(), requested: HashSet::new(), failed: HashMap::new(), retry_seen: None, frame: 0 }
    }

    /// The picture if it is here; else it is asked for
    pub fn get(&mut self, url: &str) -> Option<Arc<Image>> {
        if url.is_empty() {
            return None;
        }
        if let Some((img, used)) = self.map.get_mut(url) {
            *used = self.frame;
            return Some(img.clone());
        }
        if self.requested.insert(url.to_string()) {
            let _ = self.jobs.send(url.to_string());
        } else if let Some((_, Some(at))) = self.failed.get(url)
            && Instant::now() >= *at
        {
            // Failed before and due again: one more try (the entry stays until it comes back)
            if let Some(f) = self.failed.get_mut(url) {
                f.1 = None;
            }
            let _ = self.jobs.send(url.to_string());
        }
        None
    }

    /// Downloads that finished; true when one arrived
    pub fn drain(&mut self) -> bool {
        let done: Vec<_> = std::mem::take(&mut *self.done.lock().unwrap());
        if done.is_empty() {
            return false;
        }
        for (url, res) in done {
            match res.and_then(|b| sniff(&b).map(|f| (f, b)).ok_or_else(|| "unknown image format".to_string())) {
                Ok((format, bytes)) => {
                    self.failed.remove(&url);
                    self.map.insert(url, (Arc::new(Image::from_bytes(format, bytes)), self.frame));
                }
                // Asked for again a little later (2, 4, 8, 16 s), then not again this run
                Err(e) => {
                    let tries = self.failed.get(&url).map_or(0, |f| f.0) + 1;
                    let again = retry_after(tries).map(|d| Instant::now() + d);
                    eprintln!("kanal: image {url}: {e} (try {tries}{})", if again.is_some() { ", again soon" } else { ", giving up" });
                    self.failed.insert(url, (tries, again));
                }
            }
        }
        true
    }

    /// A failed picture became due again since the last call: drawing asks for it. Once per picture and try: one that is
    /// not drawn any more (its page is gone) waits until it is, and does not have the app draw at every tick.
    pub fn retry_due(&mut self, now: Instant) -> bool {
        let before = self.retry_seen.replace(now);
        self.failed.values().filter_map(|(_, at)| *at).any(|at| at <= now && before.is_none_or(|b| at > b))
    }

    /// A frame is about to be drawn: when there are too many pictures, the ones not drawn for longest go. A picture
    /// the last frame drew never goes: dropping one that is on screen made it download again, which pushed another
    /// out, and rows of artwork blinked off and on (a page asks for more pictures than `IMAGES_MAX`)
    pub fn next_frame(&mut self) {
        let last = self.frame;
        self.frame += 1;
        let mut gone = Vec::new();
        for url in evictable(&self.map, last) {
            gone.extend(self.map.remove(&url).map(|(img, _)| img));
            self.requested.remove(&url);
        }
        // GPUI's decoded copies go too (they are most of the memory)
        release(gone);
    }
}

/// Everything a screen's `render` gets
pub struct Ui<'a, 'b> {
    pub cx: &'a mut Context<'b, KanalApp>,
    pub images: &'a mut Images,
    /// The window's size in logical pixels
    pub vw: f32,
    /// The screen has the focus (false while the section menu has it: nothing is marked)
    pub focused: bool,
    /// Epoch ms
    pub now_ms: i64,
    /// The live channels and schedules
    pub live: &'a Live,
    /// The video player's state (a live preview shows its picture until the video runs)
    pub video_state: PlayState,
    /// Tiles drawn now ask for their pictures (false for rows a screen knows are far from view: a page of 30+
    /// rows would otherwise ask for hundreds at once)
    pub art: bool,
    /// The tile a preview clip plays in (the page's hero row), set by the screen around the row it is in
    pub hole: Option<Hole>,
    /// The window is in the OS's full screen (the players' full-screen button shows the way out)
    pub fullscreen: bool,
    /// The user's volume and mute (the players' speaker button)
    pub audio: crate::audio::Audio,
    /// The volume slider is being dragged (it stays out while it is)
    pub volume_drag: bool,
}

/// A tile with a preview clip under it: its picture is drawn at `alpha` over the video, it paints no background of
/// its own, and where it lands on screen goes to `spot` (the video is put there)
pub struct Hole {
    pub row: usize,
    pub col: usize,
    pub alpha: f32,
    pub spot: Spot,
}

/// The slider's level at window x, for a track at (x, width)
fn level_at((x0, w): (f32, f32), x: Pixels) -> f64 {
    f64::from(((f32::from(x) - x0) / w.max(1.0)).clamp(0.0, 1.0))
}

/// An invisible layer over its parent that writes where the parent lands on screen (window logical px) to `spot`, for
/// the video under it. A move (the page scrolled) asks for one more frame, so the video follows.
pub fn clip_spot(spot: Spot) -> impl IntoElement {
    canvas(
        move |b, window, _| {
            let r = VideoRect { x: f32::from(b.origin.x), y: f32::from(b.origin.y), w: f32::from(b.size.width), h: f32::from(b.size.height) };
            if spot.get() != Some(r) {
                spot.set(Some(r));
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

impl Ui<'_, '_> {
    /// A clickable, hoverable thing at (row, col) of the screen's focus model: hover focuses it, a click opens it
    /// The players' full-screen button (beside "‹ Tilbage"): into the OS's full screen and out again. Its click is
    /// the screen's (row, col), which answers `Action::ToggleFullScreen`
    pub fn full_screen_button(&mut self, id: impl Into<SharedString>, row: usize, col: usize) -> Stateful<Div> {
        let icon = if self.fullscreen { "icons/minimize.svg" } else { "icons/maximize.svg" };
        self.hit(id, row, col)
            .occlude()
            .w(px(36.0))
            .h(px(36.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(18.0))
            .bg(crate::theme::black(0.5))
            .hover(|d| d.bg(crate::theme::white(0.25)))
            .child(svg().path(icon).size(px(18.0)).text_color(crate::theme::white(1.0)))
    }

    /// The players' sound control, as YouTube's: the speaker button (a click mutes or unmutes: the screen's
    /// (row, col) answers `Action::ToggleMute`) and a slider that slides out beside it while the pointer is over
    /// either, or a drag on it lasts. A press on the slider sets the level, a drag (anywhere in the window) follows
    /// the pointer; the wheel over the control turns it in steps.
    pub fn volume_control(&mut self, id: &str, row: usize, col: usize) -> Stateful<Div> {
        const TRACK: f32 = 64.0;
        let audio = self.audio;
        // A muted slider shows nothing, as YouTube's does
        let shown = if audio.muted { 0.0 } else { audio.level as f32 };
        let dragging = self.volume_drag;
        let speaker = self
            .hit(SharedString::from(format!("{id}-speaker")), row, col)
            .w(px(36.0))
            .h(px(36.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(18.0))
            .hover(|d| d.bg(crate::theme::white(0.25)))
            .child(svg().path(audio.icon()).size(px(18.0)).text_color(crate::theme::white(1.0)));
        // Where the track lands in the window (x, width), for the pointer's level
        let track = Rc::new(Cell::new((0.0f32, TRACK)));
        let entity = self.cx.entity().downgrade();
        let measure = {
            let track = track.clone();
            canvas(
                {
                    let track = track.clone();
                    move |b, _, _| track.set((f32::from(b.origin.x), f32::from(b.size.width)))
                },
                move |_, _, window, _| {
                    if !dragging {
                        return;
                    }
                    let (moved, ended) = (entity.clone(), entity);
                    let at = track;
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && ev.pressed_button == Some(MouseButton::Left) {
                            let level = level_at(at.get(), ev.position.x);
                            moved.update(cx, |app, cx| app.volume_drag_to(level, cx)).ok();
                        }
                    });
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            ended.update(cx, |app, cx| app.volume_drag_end(cx)).ok();
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
        };
        let slider = div()
            .id(SharedString::from(format!("{id}-slider")))
            .flex_none()
            .h(px(36.0))
            .w(px(0.0))
            .overflow_hidden()
            .group_hover("volume", |s| s.w(px(TRACK + 22.0)))
            .when(dragging, |d| d.w(px(TRACK + 22.0)))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                self.cx.listener(move |app, ev: &MouseDownEvent, _, cx| app.volume_drag_to(level_at(track.get(), ev.position.x), cx)),
            )
            .child(
                div()
                    .relative()
                    .ml(px(8.0))
                    .w(px(TRACK))
                    .h_full()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .w_full()
                            .h(px(3.0))
                            .rounded(px(2.0))
                            .bg(crate::theme::white(0.3))
                            .child(div().h_full().w(px(shown * TRACK)).rounded(px(2.0)).bg(crate::theme::white(1.0))),
                    )
                    .child(div().absolute().top(px(12.0)).left(px(shown * TRACK - 6.0)).size(px(12.0)).rounded(px(6.0)).bg(crate::theme::white(1.0)))
                    .child(measure),
            );
        let control = div()
            .id(SharedString::from(id.to_string()))
            .group("volume")
            .occlude()
            .flex()
            .items_center()
            .h(px(36.0))
            .rounded(px(18.0))
            .bg(crate::theme::black(0.5))
            .child(speaker)
            .child(slider);
        self.volume_wheel(control)
    }

    /// The wheel over `d` turns the volume (a player's picture and speaker button)
    pub fn volume_wheel(&mut self, d: Stateful<Div>) -> Stateful<Div> {
        d.on_scroll(self.cx.listener(|app, ev: &ScrollEvent, _, cx| app.volume_wheel(ev, cx)))
    }

    pub fn hit(&mut self, id: impl Into<SharedString>, row: usize, col: usize) -> Stateful<Div> {
        let id: SharedString = id.into();
        div()
            .id(id)
            .cursor_pointer()
            .on_click(self.cx.listener(move |app, ev: &ClickEvent, window, cx| {
                let double = matches!(ev, ClickEvent::Mouse(m) if m.down.click_count >= 2);
                app.click(row, col, double, window, cx);
            }))
            // The info panel: a right-click, or the left button held for half a second
            .on_mouse_down(MouseButton::Right, self.cx.listener(move |app, _: &MouseDownEvent, window, cx| app.info_at(row, col, window, cx)))
            .on_mouse_down(MouseButton::Left, self.cx.listener(move |app, _: &MouseDownEvent, _, _| app.press_start(row, col)))
            .on_mouse_up(MouseButton::Left, self.cx.listener(|app, _: &MouseUpEvent, _, _| app.press_end()))
            .on_mouse_up_out(MouseButton::Left, self.cx.listener(|app, _: &MouseUpEvent, _, _| app.press_end()))
            .on_hover(self.cx.listener(move |app, hovered: &bool, _, cx| {
                if *hovered {
                    app.hover(row, col, cx);
                }
            }))
    }

    pub fn image(&mut self, url: &str) -> Option<Arc<Image>> {
        self.images.get(url)
    }
}

/// A tile's size by its row's kind (logical px)
pub fn tile_size(kind: RowKind) -> (f32, f32) {
    match kind {
        RowKind::Poster => (theme::POSTER_W, theme::POSTER_H),
        RowKind::Hero => (theme::HERO_W, theme::HERO_H),
        _ => (theme::TILE_W, theme::TILE_H),
    }
}

/// The artwork for a tile of this shape (2x for a Retina screen)
pub fn art_url(item: &Item, kind: RowKind) -> String {
    let i = &item.images;
    let src = if kind == RowKind::Poster && !i.poster.is_empty() {
        &i.poster
    } else if !i.tile.is_empty() {
        &i.tile
    } else if !i.wallpaper.is_empty() {
        &i.wallpaper
    } else {
        &i.poster
    };
    if src.is_empty() {
        return String::new();
    }
    let (w, h) = tile_size(kind);
    catalog::image_url(src, (w * 2.0) as i32, (h * 2.0) as i32, None)
}

/// A thin progress bar
pub fn bar(share: f32, w: Pixels, h: Pixels) -> Div {
    div().w(w).h(h).rounded(h).bg(theme::white(0.25)).child(div().h_full().rounded(h).w(relative(share.clamp(0.0, 1.0))).bg(theme::accent()))
}

/// A pill button
pub fn button(ui: &mut Ui, id: impl Into<SharedString>, label: &str, focused: bool, row: usize, col: usize) -> AnyElement {
    let lit = focused && ui.focused;
    ui.hit(id, row, col)
        .px(px(26.0))
        .h(px(44.0))
        .flex()
        .items_center()
        .rounded(px(22.0))
        .text_size(px(18.0))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if lit { theme::white(1.0) } else { theme::white(0.14) })
        .text_color(if lit { theme::black(1.0) } else { theme::white(0.9) })
        .hover(|d| d.bg(theme::white(0.3)))
        .child(label.to_string())
        .into_any_element()
}

/// A button's icon, drawn as a shape (the plus) or the tiles' own check glyph ("✓", which the tiles show already), in
/// a 16 px box
fn icon_mark(icon: kanal_core::mylist::Icon, color: Hsla) -> AnyElement {
    use kanal_core::mylist::Icon;
    let frame = div().relative().flex_none().size(px(16.0)).flex().items_center().justify_center();
    match icon {
        Icon::Plus => frame
            .child(div().absolute().left(px(0.0)).top(px(7.0)).w(px(16.0)).h(px(2.5)).rounded(px(1.25)).bg(color))
            .child(div().absolute().left(px(6.75)).top(px(0.0)).w(px(2.5)).h(px(16.0)).rounded(px(1.25)).bg(color))
            .into_any_element(),
        Icon::Check => frame.text_size(px(18.0)).font_weight(FontWeight::BOLD).text_color(color).child("✓").into_any_element(),
    }
}

/// A pill button with an icon before its text. `widest`: the longest text the button will have; it is laid out
/// (unseen) under the real one, so the button keeps its width and the icon its place when the text changes.
#[allow(clippy::too_many_arguments)]
pub fn icon_button(ui: &mut Ui, id: impl Into<SharedString>, label: &str, icon: kanal_core::mylist::Icon, widest: &str, focused: bool, row: usize, col: usize) -> AnyElement {
    let lit = focused && ui.focused;
    let color = if lit { theme::black(1.0) } else { theme::white(0.9) };
    ui.hit(id, row, col)
        .px(px(26.0))
        .h(px(44.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .rounded(px(22.0))
        .text_size(px(18.0))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if lit { theme::white(1.0) } else { theme::white(0.14) })
        .text_color(color)
        .hover(|d| d.bg(theme::white(0.3)))
        .child(icon_mark(icon, color))
        .child(div().relative().child(div().opacity(0.0).child(widest.to_string())).child(div().absolute().top_0().left_0().child(label.to_string())))
        .into_any_element()
}

/// A tile: artwork with a focus ring outside it, a progress bar when part watched, the title under it (on it for
/// category cards); text rows are pills
pub fn tile(ui: &mut Ui, item: &Item, kind: RowKind, focused: bool, id: String, row: usize, col: usize) -> AnyElement {
    let lit = focused && ui.focused;
    if kind == RowKind::Text {
        return button(ui, id, &item.title, focused, row, col);
    }
    let (w, h) = tile_size(kind);
    let url = art_url(item, kind);
    let image = if ui.art { ui.image(&url) } else { None };
    // A preview clip plays under this tile: the picture fades out over it
    let hole = ui.hole.as_ref().filter(|h| (h.row, h.col) == (row, col)).map(|h| (h.alpha, h.spot.clone()));
    let alpha = hole.as_ref().map_or(1.0, |(a, _)| *a);
    // "Se alle" carries its text on the picture; category cards have their name in the artwork already
    let on_card = item.kind == "more";
    let no_title = on_card || kind == RowKind::Category;
    let mut frame = div()
        .relative()
        .w(px(w))
        .h(px(h))
        .rounded(theme::TILE_RADIUS)
        .overflow_hidden()
        .when(hole.is_none(), |d| d.bg(theme::tile_bg()))
        .when_some(image, |d, src| d.child(img(src).size_full().object_fit(ObjectFit::Cover).opacity(alpha)))
        .when_some(hole.as_ref().map(|(_, s)| s.clone()), |d, spot| d.child(clip_spot(spot)));
    if on_card {
        let text = format!("{}\n{}", item.title, item.subtitle);
        frame = frame.child(
            div()
                .absolute()
                .inset_0()
                .bg(theme::black(0.62))
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .px(px(12.0))
                .text_size(px(20.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme::white(1.0))
                .child(text),
        );
    }
    if item.progress > 0.0 {
        frame = frame.child(div().absolute().left(px(10.0)).right(px(10.0)).bottom(px(8.0)).child(bar(item.progress, px(w - 20.0), px(4.0))));
    }
    if item.seen {
        // Finished: a check on a dark disc, top right
        frame = frame.child(
            div()
                .absolute()
                .top(px(8.0))
                .right(px(8.0))
                .size(px(26.0))
                .rounded(px(13.0))
                .bg(theme::black(0.72))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(15.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme::white(1.0))
                .child("✓"),
        );
    }
    if !item.badge.is_empty() {
        // Where the user is in the season ("Fortsæt", "Næste", "Spiller nu"): a dark pill, top left
        frame = frame.child(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(8.0))
                .px(px(10.0))
                .h(px(24.0))
                .rounded(px(12.0))
                .bg(theme::black(0.78))
                .flex()
                .items_center()
                .text_size(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme::white(1.0))
                .child(item.badge.clone()),
        );
    }
    let ring = if lit { theme::white(0.9) } else { theme::black(0.0) };
    // Over a clip the ring is a border (the same 3 px): a filled ring would paint over the video under the picture
    let ringed = match hole {
        Some(_) => div().border_3().border_color(ring).rounded(theme::TILE_RADIUS + theme::RING).child(frame),
        None => div().p(theme::RING).rounded(theme::TILE_RADIUS + theme::RING).bg(ring).child(frame),
    };
    let mut out = ui.hit(id, row, col).flex_none().w(px(w) + theme::RING * 2.0).flex().flex_col().gap(px(6.0)).child(ringed);
    if !no_title {
        out = out.child(
            div()
                .px(theme::RING)
                .text_size(theme::TILE_TITLE)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::white(if lit { 1.0 } else { 0.7 }))
                .truncate()
                .child(item.title.clone()),
        );
        if !item.subtitle.is_empty() && matches!(item.kind.as_str(), "episode" | "program") {
            out = out.child(div().px(theme::RING).text_size(px(14.0)).text_color(theme::white(0.5)).truncate().child(item.subtitle.clone()));
        }
    }
    out.into_any_element()
}

/// A titled row of tiles that scrolls sideways
#[allow(clippy::too_many_arguments)]
pub fn strip(ui: &mut Ui, title: &str, items: &[Item], kind: RowKind, row: usize, focus_col: Option<usize>, scroll: &ScrollHandle, prefix: &str) -> AnyElement {
    let tiles: Vec<AnyElement> = items.iter().enumerate().map(|(c, it)| tile(ui, it, kind, focus_col == Some(c), format!("{prefix}-{row}-{c}"), row, c)).collect();
    let active = focus_col.is_some() && ui.focused;
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .when(!title.is_empty(), |d| {
            d.child(
                div()
                    .pl(theme::PAD)
                    .text_size(theme::ROW_TITLE)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::white(if active { 1.0 } else { 0.75 }))
                    .child(title.to_string()),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("{prefix}-strip-{row}")))
                .overflow_x_scroll().restrict_scroll_to_axis()
                .track_scroll(scroll)
                .flex()
                .gap(if kind == RowKind::Text { px(12.0) } else { theme::TILE_GAP })
                .px(theme::PAD)
                .py(px(4.0))
                .children(tiles),
        )
        .into_any_element()
}

/// A line of muted text (loading, empty, failed)
pub fn note(text: impl Into<SharedString>) -> Div {
    div().pl(theme::PAD).pt(px(24.0)).text_size(px(19.0)).text_color(theme::white(0.6)).child(text.into())
}

/// Scroll handles for a changing number of rows
#[derive(Default)]
pub struct Scrolls(Vec<ScrollHandle>);

impl Scrolls {
    pub fn get(&mut self, i: usize) -> ScrollHandle {
        while self.0.len() <= i {
            self.0.push(ScrollHandle::new());
        }
        self.0[i].clone()
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's glob export has its own `test` attribute
    use super::{art_url, sniff, tile_size};
    use kanal_core::api::catalog::{Images as Art, Item, RowKind};
    use gpui_kit::ImageFormat;

    #[test]
    fn sniffs_image_formats() {
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ImageFormat::Jpeg));
        assert_eq!(sniff(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(sniff(b"<html>"), None);
    }

    #[test]
    fn artwork_by_shape() {
        let item = Item {
            images: Art { tile: "https://x/ResizeImage/t?Width=1".into(), poster: "https://x/ResizeImage/p?Width=1".into(), wallpaper: String::new() },
            ..Default::default()
        };
        assert!(art_url(&item, RowKind::Poster).contains("/p?") && art_url(&item, RowKind::Poster).contains("Width=320"));
        assert!(art_url(&item, RowKind::Landscape).contains("/t?") && art_url(&item, RowKind::Landscape).contains("Height=288"));
        assert_eq!(art_url(&Item::default(), RowKind::Landscape), "");
        assert_eq!(tile_size(RowKind::Hero), (416.0, 234.0));
    }
}

#[cfg(test)]
mod image_retry_tests {
    use super::retry_after;
    use std::time::{Duration, Instant};

    #[test]
    fn a_picture_due_again_asks_for_one_frame() {
        let mut images = super::Images::start(0, std::sync::Arc::new(|| {}));
        let t = Instant::now();
        let after = |s| t + Duration::from_secs(s);
        assert!(!images.retry_due(t));
        images.failed.insert("u".into(), (1, Some(after(2))));
        assert!(!images.retry_due(after(1)));
        assert!(images.retry_due(after(2)));
        // Nobody draws it (its page is gone): no frame every tick from here on
        assert!(!images.retry_due(after(3)));
    }

    #[test]
    fn a_failed_picture_is_tried_again_four_times_then_left() {
        let waits: Vec<_> = (1..=5).map(retry_after).collect();
        assert_eq!(
            waits,
            [Some(Duration::from_secs(2)), Some(Duration::from_secs(4)), Some(Duration::from_secs(8)), Some(Duration::from_secs(16)), None]
        );
    }

    #[test]
    fn pictures_the_last_frame_drew_are_never_dropped() {
        use super::{evictable, IMAGES_KEEP, IMAGES_MAX};
        use std::collections::HashMap;
        // A page drew IMAGES_MAX + 100 pictures in the last frame (10): none may go, or they blink
        let mut map: HashMap<String, ((), u64)> = (0..IMAGES_MAX + 100).map(|i| (format!("u{i}"), ((), 10))).collect();
        assert!(evictable(&map, 10).is_empty());
        // 150 more drawn earlier (frames 0..149): those go first, oldest first, down to IMAGES_KEEP at most
        for i in 0..150u64 {
            map.insert(format!("old{i}"), ((), i % 5));
        }
        let gone = evictable(&map, 10);
        assert_eq!(gone.len(), 150, "only the old ones, though the map stays above IMAGES_KEEP ({IMAGES_KEEP})");
        assert!(gone.iter().all(|u| u.starts_with("old")));
    }

    #[test]
    fn evicted_pictures_are_handed_to_gpuis_release() {
        use super::{IMAGES_MAX, Images};
        use gpui_kit::{Image, ImageFormat};
        use std::sync::Arc;
        let mut images = Images::start(0, Arc::new(|| {}));
        let pic = |i: usize| Arc::new(Image::from_bytes(ImageFormat::Png, format!("evict-test-{i}").into_bytes()));
        // 100 old pictures (frame 0), then IMAGES_MAX drawn in the last frame
        let old: Vec<Arc<Image>> = (0..100).map(pic).collect();
        for (i, p) in old.iter().enumerate() {
            images.map.insert(format!("old{i}"), (p.clone(), 0));
        }
        images.next_frame();
        let drawn: Vec<Arc<Image>> = (100..100 + IMAGES_MAX).map(pic).collect();
        for (i, p) in drawn.iter().enumerate() {
            images.map.insert(format!("new{i}"), (p.clone(), 1));
        }
        images.next_frame();
        images.next_frame();
        // The old ones left the map and wait in the release (held there: this test's Arc + the release's)
        assert!(old.iter().all(|p| Arc::strong_count(p) == 2), "evicted pictures must reach GPUI's release");
        assert_eq!(images.map.len(), IMAGES_MAX);
        assert!(drawn.iter().all(|p| Arc::strong_count(p) == 2), "the drawn ones stay in the map");
    }
}
