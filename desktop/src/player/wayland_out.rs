//! Linux (Wayland): the [`VideoOut`] of GStreamer's player (`gst.rs`): waylandsink drawing into a subsurface tree
//! that sits *below* GPUI's window surface, on GPUI's own wl_display.
//!
//! waylandsink embeds by creating a subsurface of the surface it is given, and Wayland stacks a new subsurface
//! above its parent, which would cover GPUI's OSD. So the app makes its own "holder" subsurface (a black buffer
//! the size of the window, as macOS's black view) placed below GPUI's surface and gives *that* to waylandsink,
//! with the video area as the sink's render rectangle: the whole video subtree then composites under the UI,
//! GPUI's transparent pixels show it, and what GPUI leaves unpainted elsewhere is black, not the desktop. Frames go decoder -> compositor
//! (dmabuf or shm) with no copy through the app.

use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

use gstreamer as gst;
use gstreamer::glib;
use gstreamer::prelude::*;
use gstreamer_video::prelude::*;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry, wl_shm,
    wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

use super::{VideoOut, VideoRect};

#[link(name = "gstwayland-1.0")]
unsafe extern "C" {
    fn gst_wl_display_handle_context_new(display: *mut c_void) -> *mut gst::ffi::GstContext;
}

struct WlState;

impl Dispatch<WlRegistry, GlobalListContents> for WlState {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(WlState: ignore WlCompositor);
delegate_noop!(WlState: ignore WlSubcompositor);
delegate_noop!(WlState: ignore WlSurface);
delegate_noop!(WlState: ignore WlSubsurface);
delegate_noop!(WlState: ignore WlRegion);
delegate_noop!(WlState: ignore WlShm);
delegate_noop!(WlState: ignore WlShmPool);
delegate_noop!(WlState: ignore WlBuffer);

/// The holder subsurface under GPUI's surface
struct Holder {
    conn: Connection,
    queue: EventQueue<WlState>,
    compositor: WlCompositor,
    shm: WlShm,
    surface: WlSurface,
    sub: WlSubsurface,
    buffer: Option<WlBuffer>,
    size: (i32, i32),
}

impl Holder {
    fn new(display: *mut c_void, parent: *mut c_void) -> Result<Self, String> {
        // SAFETY: GPUI's wl_display lives as long as the app; the backend only borrows it
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<WlState>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).map_err(|e| format!("wl_compositor: {e}"))?;
        let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("wl_subcompositor: {e}"))?;
        let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("wl_shm: {e}"))?;
        // SAFETY: GPUI's window handle is its live wl_surface proxy
        let parent_id = unsafe { ObjectId::from_ptr(WlSurface::interface(), parent.cast()) }.map_err(|e| format!("GPUI surface: {e:?}"))?;
        let parent = WlSurface::from_id(&conn, parent_id).map_err(|e| format!("GPUI surface: {e:?}"))?;

        let surface = compositor.create_surface(&qh, ());
        let sub = subcompositor.get_subsurface(&surface, &parent, &qh, ());
        sub.place_below(&parent);
        sub.set_desync();
        // Clicks and keys go to GPUI, never to the video
        let region = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let mut h = Holder { conn, queue, compositor, shm, surface, sub, buffer: None, size: (0, 0) };
        h.flush();
        Ok(h)
    }

    /// A black buffer the size of the window (the letterbox colour, and it maps the tree), at the window's top left
    fn resize(&mut self, win: VideoRect) -> Result<(), String> {
        let (w, h) = (win.w.round().max(1.0) as i32, win.h.round().max(1.0) as i32);
        self.sub.set_position(0, 0);
        if (w, h) != self.size {
            let bytes = w * h * 4;
            // A fresh memfd reads as zeros: XRGB 0 is black, so no mapping is needed
            // SAFETY: the name is a NUL-terminated literal; memfd_create only reads it
            let fd = unsafe { libc::memfd_create(c"kanal-video-holder".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return Err("memfd_create failed".into());
            }
            // SAFETY: memfd_create just returned this descriptor (checked above) and nothing else owns it
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // SAFETY: `fd` is open and owned here; ftruncate touches no memory of ours
            if unsafe { libc::ftruncate(fd.as_raw_fd(), bytes as libc::off_t) } != 0 {
                return Err("ftruncate failed".into());
            }
            let qh = self.queue.handle();
            let pool = self.shm.create_pool(fd.as_fd(), bytes, &qh, ());
            let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ());
            pool.destroy();
            self.surface.attach(Some(&buffer), 0, 0);
            self.surface.damage_buffer(0, 0, w, h);
            if let Some(old) = self.buffer.replace(buffer) {
                old.destroy();
            }
            self.size = (w, h);
        }
        self.surface.commit();
        self.flush();
        Ok(())
    }

    /// Applies what waylandsink queued on the holder: `set_render_rectangle` moves the sink's area subsurface with
    /// `wl_subsurface.set_position`, which is the *parent's* (the holder's) state and takes effect only when the
    /// holder commits. Without this the video stayed at the holder's top left (the Live box drawn over the channel
    /// list) until the window was next resized.
    fn commit(&mut self) {
        self.surface.commit();
        self.flush();
    }

    fn flush(&mut self) {
        let _ = self.queue.dispatch_pending(&mut WlState);
        let _ = self.conn.flush();
    }

    fn ptr(&self) -> usize {
        self.surface.id().as_ptr() as usize
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
        if let Some(b) = self.buffer.take() {
            b.destroy();
        }
        let _ = &self.compositor;
        let _ = self.conn.flush();
    }
}

/// waylandsink on the holder under GPUI's surface
pub struct WaylandOut {
    display: *mut c_void,
    holder: Holder,
    /// The current pipeline's waylandsink (its render rectangle follows the video area)
    sink: Option<gst::Element>,
    rect: Option<VideoRect>,
    /// The whole window (the holder's size): also the sink's render rectangle until the screen gives one
    /// (waylandsink fails its first frame with "Window has no size set" without a rectangle, and a title can load
    /// before the next render passes its video rect)
    window_rect: VideoRect,
}

impl WaylandOut {
    pub fn new(window: &gpui_kit::Window) -> Result<Self, String> {
        let wh = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::Wayland(w) = wh.as_raw() else { return Err("not a Wayland window".into()) };
        let dh = HasDisplayHandle::display_handle(window).map_err(|e| e.to_string())?;
        let RawDisplayHandle::Wayland(d) = dh.as_raw() else { return Err("not a Wayland display".into()) };
        let display = d.display.as_ptr();
        let mut holder = Holder::new(display, w.surface.as_ptr())?;
        let vs = window.viewport_size();
        let window_rect = VideoRect { x: 0.0, y: 0.0, w: f32::from(vs.width).max(1.0), h: f32::from(vs.height).max(1.0) };
        holder.resize(window_rect)?;
        Ok(WaylandOut { display, holder, sink: None, rect: None, window_rect })
    }
}

impl VideoOut for WaylandOut {
    fn make_sink(&mut self) -> Result<gst::Element, String> {
        let sink = gst::ElementFactory::make("waylandsink").build().map_err(|e| format!("waylandsink: {e}"))?;
        tight_buffers_only(&sink);
        // Share GPUI's wl_display, so the holder surface is valid for the sink
        // SAFETY: GPUI's wl_display lives as long as the app; the function returns a new context whose only reference is ours
        let ctx: gst::Context = unsafe { glib::translate::from_glib_full(gst_wl_display_handle_context_new(self.display)) };
        sink.set_context(&ctx);
        let overlay = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>().ok_or("waylandsink is not a VideoOverlay")?;
        // SAFETY: the holder outlives the pipeline (the player stops it before this output drops)
        unsafe { overlay.set_window_handle(self.holder.ptr()) };
        let (x, y, w, h) = surface_rect(self.rect.unwrap_or(self.window_rect));
        let _ = overlay.set_render_rectangle(x, y, w, h);
        // The render rectangle's position (see `Holder::commit`)
        self.holder.commit();
        self.sink = Some(sink.clone());
        Ok(sink)
    }

    /// None is not passed on Linux (the app gives an area only while a video shows): the last area stays
    fn set_rect(&mut self, rect: Option<VideoRect>) {
        let Some(r) = rect else { return };
        if self.rect == Some(r) {
            return;
        }
        self.rect = Some(r);
        if let Some(sink) = &self.sink
            && let Some(overlay) = sink.dynamic_cast_ref::<gstreamer_video::VideoOverlay>()
        {
            // In the holder's (= the window's) surface coordinates, which are GPUI's logical pixels at any scale
            let (x, y, w, h) = surface_rect(r);
            if std::env::var_os("KANAL_DEBUG_VIDEO_RECT").is_some() {
                eprintln!("kanal: video rect {r:?} -> render rectangle {x},{y} {w}x{h}");
            }
            let _ = overlay.set_render_rectangle(x, y, w, h);
            overlay.expose();
            self.holder.commit();
        }
    }

    fn set_window_size(&mut self, w: f32, h: f32) {
        let win = VideoRect { x: 0.0, y: 0.0, w: w.max(1.0), h: h.max(1.0) };
        if win == self.window_rect {
            return;
        }
        self.window_rect = win;
        if let Err(e) = self.holder.resize(win) {
            eprintln!("kanal: video holder: {e}");
        }
    }

    fn tick(&mut self) {
        self.holder.flush();
    }

    fn stopped(&mut self) {
        self.sink = None;
    }
}

/// Makes the decoder hand waylandsink tightly packed frames (the caps' default strides and plane offsets).
///
/// waylandsink 1.28 offers `GstVideoMeta`, but when it wraps a frame as `wl_shm` (GNOME on NVIDIA refuses its
/// linux-dmabuf) it describes the buffer with the *caps'* layout and ignores the frame's meta. avdec_h264 takes the
/// offer and decodes with its own alignment (640x360 I420: Y stride 1024, U at 368640 instead of 640 and 230400),
/// so the compositor read the chroma out of the luma's padding: green horizontal stripes. NVDEC's frames happen to be
/// tight. Removing the meta from the sink's answer to the allocation query makes every decoder produce the default
/// layout (avdec copies its frame out; one memcpy per frame). `KANAL_DEBUG_VIDEO_LAYOUT=1` logs each layout.
fn tight_buffers_only(sink: &gst::Element) {
    let Some(pad) = sink.static_pad("sink") else { return };
    // PULL: after the sink has answered the query, before the decoder reads the answer
    pad.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM | gst::PadProbeType::PULL, |_, info| {
        if let Some(gst::PadProbeData::Query(q)) = info.data.as_mut()
            && let gst::QueryViewMut::Allocation(a) = q.view_mut()
            && let Some(i) = a.find_allocation_meta::<gstreamer_video::VideoMeta>()
        {
            a.remove_nth_allocation_meta(i);
        }
        gst::PadProbeReturn::Ok
    });
    if std::env::var_os("KANAL_DEBUG_VIDEO_LAYOUT").is_some() {
        let last = std::sync::Mutex::new(None);
        pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            if let Some(buf) = info.buffer()
                && let Some(info) = pad.current_caps().and_then(|c| gstreamer_video::VideoInfo::from_caps(&c).ok())
            {
                let layout = buf.meta::<gstreamer_video::VideoMeta>().map(|m| (m.stride().to_vec(), m.offset().to_vec()));
                let key = (info.width(), info.height(), layout.clone());
                let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                if last.as_ref() != Some(&key) {
                    let tight = (info.stride().to_vec(), info.offset().to_vec());
                    let ok = layout.as_ref().is_none_or(|l| *l == tight);
                    eprintln!("kanal: video buffers {}x{} {:?} size {} meta {layout:?} caps layout {tight:?} -> {}", info.width(), info.height(), info.format(), buf.size(), if ok { "tight" } else { "PADDED (wl_shm misreads it)" });
                    *last = Some(key);
                }
            }
            gst::PadProbeReturn::Ok
        });
    }
}

/// A video rect (GPUI logical px) as waylandsink's render rectangle (x, y, w, h). Wayland surface coordinates are
/// logical at any output scale (GPUI scales its own buffer with the buffer scale or a viewport), so there is no
/// scale factor here. Edges are rounded, not the size, so the picture ends where GPUI's box ends.
fn surface_rect(r: VideoRect) -> (i32, i32, i32, i32) {
    let (x0, y0) = (r.x.round() as i32, r.y.round() as i32);
    let (x1, y1) = ((r.x + r.w).round() as i32, (r.y + r.h).round() as i32);
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

#[cfg(test)]
mod tests {
    use super::{VideoRect, surface_rect};

    #[test]
    fn render_rectangle_follows_the_box_edges() {
        // The Live box in a 2560-wide window: preview_box(2560) = (1824, 80, 680, 382.5)
        assert_eq!(surface_rect(VideoRect { x: 1824.0, y: 80.0, w: 680.0, h: 382.5 }), (1824, 80, 680, 383));
        // Fractional positions: the right edge stays where the box's right edge rounds to
        assert_eq!(surface_rect(VideoRect { x: 712.4, y: 80.0, w: 512.4, h: 288.2 }), (712, 80, 513, 288));
        assert_eq!(surface_rect(VideoRect { x: 0.0, y: 0.0, w: 0.2, h: 0.0 }), (0, 0, 1, 1));
    }
}
