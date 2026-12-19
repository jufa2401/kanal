//! Windows: where GStreamer's picture goes. A DirectComposition visual *between* GPUI's two surfaces, fed by
//! `d3d11videosink` through a texture of ours, while the app's UI is painted on GPUI's overlay surface above it.
//!
//! On Linux the picture is a Wayland subsurface below GPUI's surface, on macOS a layer below GPUI's view: GPUI's
//! window is transparent and the app leaves a hole where the video shows. Windows has no "below the window's own
//! content" for a second producer: GPUI (D3D11) presents into a DirectComposition swap chain set on the window's
//! one non-topmost DirectComposition target, a second target of that kind on the same window is refused, and a
//! child window would sit *above* that target. So the video goes into GPUI's own composition tree, which
//! gpui-fast opens for exactly this (`Window::enable_window_composition`, ported from zed#62379):
//!
//! ```text
//! front  GPUI overlay surface   the app's UI (this module's `OnUiSurface`), then menus and popovers
//!        native surface         this visual: our swap chain, the video letterboxed in black
//! back   GPUI base surface      a black quad over the whole window (as Linux's holder and macOS's view)
//! ```
//!
//! Official GPUI 0.3.0 (gpui-kit's `gpui-pre`) has no such tree on Windows (its D3D11 renderer draws no native
//! views), so the Windows build uses gpui-kit's `gpui-fast` backend (Cargo.toml).
//!
//! Frames: `d3d11videosink` with `draw-on-shared-texture` converts and scales each frame on its own D3D11 device
//! into a texture we created as a legacy shared resource, the size of the video box in device pixels (it keeps the
//! aspect ratio and clears the rest black: the letterbox). In its `begin-draw` signal, on the streaming thread, we
//! ask it to `draw` into that texture, copy the texture into the back buffer of our own composition swap chain
//! (`CreateSwapChainForComposition`, the same size) and `Present`. The swap chain is the content of the native
//! surface's `IDCompositionVisual`; GPUI's portal positions and clips that visual where `set_rect` says. No frame
//! passes through the CPU.
//!
//! Why this and not `appsink`: GStreamer marks the shared-texture mode deprecated in favour of an `appsink` taking
//! `D3D11Memory`, but that needs the GstD3D11 library through FFI (no gstreamer-rs binding), sharing one device
//! with the pipeline through a `GstContext`, and a converter of our own for NV12/P010 to RGB and the letterbox.
//! The shared-texture mode is still in 1.28, does the conversion, scaling and letterbox in the sink, and costs one
//! GPU copy per frame. If a GStreamer release drops it, `make_sink` fails ("draw-on-shared-texture" missing) and
//! the appsink route is the way on.
//!
//! Threads: the texture, swap chain and our device are touched from the streaming thread (each frame) and from the
//! UI thread (a new size, a cleared picture, a rebuilt device): everything sits behind one `Mutex`, and the device
//! is created multithread-protected besides. `d3d11videosink` holds its own lock while it emits `begin-draw` and its
//! `draw` action takes the same (recursive) lock on the same thread; the UI thread never calls into the sink while it
//! holds our lock, so the two locks are always taken sink first.
//!
//! Unverified: this compiles for x86_64-pc-windows-msvc (CI), but nobody has run it on Windows. The assumptions
//! are listed in docs/video.md "Windows".

use std::cell::Cell;
use std::panic::Location;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use gpui_kit::{
    App, Bounds, CompositionSurfaceId, DevicePixels, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Point, Window, WindowCompositionSurface, black, fill, point, px, size,
};
use gstreamer as gst;
use gstreamer::glib;
use gstreamer::prelude::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{E_FAIL, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_RESOURCE_MISC_SHARED,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_MATRIX_3X2_F, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIDevice, IDXGIFactory2, IDXGIResource, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::core::{IUnknown, Interface};

use super::{VideoOut, VideoRect};

thread_local! {
    /// The GPUI surface the app's UI is painted on while a `WinVideo` composes the window (`OnUiSurface`); None
    /// before the first `WinVideo` or when composition could not be enabled. Kanal has one window, so one value.
    static UI_SURFACE: Cell<Option<CompositionSurfaceId>> = const { Cell::new(None) };
}

/// The swap chain's buffers: what d3d11videosink can draw on (`draw-on-shared-texture`'s list) and what a
/// composition swap chain takes; the shared texture has the same format, so a plain `CopyResource` moves a frame
const FORMAT: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

/// What the streaming thread and the UI thread share: our D3D11 device, the swap chain shown in the visual and the
/// texture d3d11videosink draws on. Behind `WinVideo::gpu`'s mutex.
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    /// The swap chain's buffer size, device px
    size: (u32, u32),
    /// The size the video box has now (`set_rect`), device px: the next frame resizes the buffers and the texture
    /// to it, so a frame is never scaled twice
    wanted: (u32, u32),
    /// The texture the sink draws on and its legacy shared handle (`IDXGIResource::GetSharedHandle`: not an NT
    /// handle, so never closed; it lives as long as the texture). Made at `wanted`'s size on the next frame.
    shared: Option<(ID3D11Texture2D, HANDLE)>,
    /// The device was removed or reset (a driver update or crash, TDR): frames stop until `tick` builds a new one
    lost: bool,
}

// SAFETY: windows-rs leaves D3D11/DXGI interfaces !Send because COM cannot promise it in general. These are
// free-threaded (D3D11 devices and DXGI swap chains are; the immediate context is used only under `Gpu`'s mutex, and
// the device is multithread-protected besides). The raw shared HANDLE is a plain value.
unsafe impl Send for Gpu {}

impl Gpu {
    fn new(size: (u32, u32)) -> windows::core::Result<Self> {
        let mut device = None;
        let mut context = None;
        // SAFETY: plain out-parameters; the default adapter, as d3d11videosink's own device (adapter -1 takes the
        // first), so the legacy shared handle opens on its device (a shared texture does not cross adapters)
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?
        };
        let device: ID3D11Device = device.ok_or_else(missing)?;
        let context: ID3D11DeviceContext = context.ok_or_else(missing)?;
        // Belt and braces next to the mutex: the context is never entered from two threads at once
        if let Ok(mt) = context.cast::<ID3D11Multithread>() {
            // SAFETY: a valid interface of the context
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        // SAFETY: COM calls on valid interfaces
        let swap_chain = unsafe {
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0.max(1),
                Height: size.1.max(1),
                Format: FORMAT,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                // A composition swap chain must stretch (it only matters for `SetMatrixTransform`, see `want`)
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                // The video is opaque; the letterbox is drawn black by the sink
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            factory.CreateSwapChainForComposition(&device, &desc, None)?
        };
        let size = (size.0.max(1), size.1.max(1));
        let mut gpu = Gpu { device, context, swap_chain, size, wanted: size, shared: None, lost: false };
        // A new swap chain's buffers are undefined until the first Present
        gpu.clear();
        Ok(gpu)
    }

    /// The video box has a new size: the next frame takes it. Until then (a paused video does not draw) the
    /// compositor stretches the last frame to the box (`SetMatrixTransform`, Windows 8.1+), so the picture fills
    /// the box instead of being cut or leaving a gap; it is briefly the wrong aspect while a window resizes paused.
    fn want(&mut self, wanted: (u32, u32)) {
        self.wanted = wanted;
        self.set_stretch();
    }

    fn set_stretch(&self) {
        let (sx, sy) = (self.wanted.0 as f32 / self.size.0 as f32, self.wanted.1 as f32 / self.size.1 as f32);
        let m = DXGI_MATRIX_3X2_F { _11: sx, _12: 0.0, _21: 0.0, _22: sy, _31: 0.0, _32: 0.0 };
        if let Ok(sc2) = self.swap_chain.cast::<IDXGISwapChain2>() {
            // SAFETY: a valid matrix; composition swap chains accept scale-only transforms
            let _ = unsafe { sc2.SetMatrixTransform(&m) };
        }
    }

    /// Buffers and texture at the wanted size, before a frame is drawn
    fn fit(&mut self) -> windows::core::Result<()> {
        if self.wanted != self.size {
            self.shared = None;
            // SAFETY: no reference to a back buffer is held between frames (`draw` and `clear` drop theirs)
            unsafe {
                self.swap_chain.ResizeBuffers(0, self.wanted.0, self.wanted.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?
            };
            self.size = self.wanted;
            self.set_stretch();
        }
        if self.shared.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.size.0,
                Height: self.size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                // The sink makes a render target view on it; shader resource as its own example does
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                // A legacy shared handle without a keyed mutex: since 1.24 the sink takes only key 0 and syncs
                // itself (it waits on a fence before `draw` returns)
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut texture = None;
            // SAFETY: a valid description and out-parameter
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture))? };
            let texture: ID3D11Texture2D = texture.ok_or_else(missing)?;
            // SAFETY: the texture was created shareable
            let handle = unsafe { texture.cast::<IDXGIResource>()?.GetSharedHandle()? };
            self.shared = Some((texture, handle));
        }
        Ok(())
    }

    /// One frame, on the streaming thread inside `begin-draw`: the sink draws on our texture, the texture goes to
    /// the back buffer, the swap chain presents
    fn draw(&mut self, sink: &gst::Element) {
        if self.lost {
            return;
        }
        if let Err(e) = self.fit() {
            self.failed("sizing the video buffers", e.code());
            return;
        }
        let Some((texture, handle)) = self.shared.clone() else { return };
        let ptr: glib::Pointer = handle.0;
        let drawn = sink.emit_by_name::<bool>("draw", &[&ptr, &(D3D11_RESOURCE_MISC_SHARED.0 as u32), &0u64, &0u64]);
        if !drawn {
            // The sink logs why ("Nothing to draw", a texture it cannot open); the last frame stays
            return;
        }
        // SAFETY: COM calls on valid interfaces under `Gpu`'s mutex; the sink has finished drawing (fence)
        let presented = unsafe {
            match self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                Ok(back) => {
                    self.context.CopyResource(&back, &texture);
                    drop(back);
                    self.swap_chain.Present(0, DXGI_PRESENT(0))
                }
                Err(e) => e.code(),
            }
        };
        if presented.is_err() {
            self.failed("presenting a video frame", presented);
        }
    }

    /// A black picture (a new swap chain, a stopped pipeline: the next video must not open on the last one's frame)
    fn clear(&mut self) {
        if self.lost {
            return;
        }
        // SAFETY: COM calls on valid interfaces under `Gpu`'s mutex
        let presented = unsafe {
            let back = match self.swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                Ok(b) => b,
                Err(e) => return self.failed("clearing the video", e.code()),
            };
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if let Err(e) = self.device.CreateRenderTargetView(&back, None, Some(&mut rtv)) {
                return self.failed("clearing the video", e.code());
            }
            if let Some(rtv) = rtv {
                self.context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
            }
            drop(back);
            self.swap_chain.Present(0, DXGI_PRESENT(0))
        };
        if presented.is_err() {
            self.failed("clearing the video", presented);
        }
    }

    fn failed(&mut self, what: &str, hr: windows::core::HRESULT) {
        if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
            eprintln!("kanal: video: {what}: the D3D11 device was lost ({hr:?}); rebuilding it");
            self.lost = true;
        } else {
            eprintln!("kanal: video: {what}: {hr:?}");
        }
    }
}

/// The Windows video output (see the module doc): a native surface in GPUI's window composition and the
/// `d3d11videosink`s that draw on it
pub struct WinVideo {
    /// GPUI's window, for its DPI (`set_rect`'s logical px to the surface's device px)
    hwnd: HWND,
    /// The native surface (GPUI's portal: an `IDCompositionVisual`, positioned and clipped by GPUI)
    surface: WindowCompositionSurface,
    gpu: Arc<Mutex<Gpu>>,
    /// The visual's bounds now (device px), None while hidden
    bounds: Option<Bounds<DevicePixels>>,
}

impl WinVideo {
    pub fn new(window: &Window) -> Result<Self, String> {
        let wh = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::Win32(w) = wh.as_raw() else { return Err("not a Win32 window".into()) };
        let hwnd = HWND(w.hwnd.get() as *mut _);
        // Fails when GPUI draws without DirectComposition (it has a switch for remote sessions and old drivers):
        // then there is nowhere to put the picture under the UI
        let composition = window.enable_window_composition().map_err(|e| format!("window composition: {e:#}"))?;
        let surface = composition.create_native_surface().map_err(|e| format!("video surface: {e:#}"))?;
        let ui = composition.overlay_surface();
        let gpu = Gpu::new((16, 16)).map_err(|e| format!("D3D11: {e}"))?;
        let gpu = Arc::new(Mutex::new(gpu));
        let platform = surface.platform_surface().map_err(|e| format!("video surface: {e:#}"))?;
        attach(&visual_of(platform.platform_handle().map_err(|e| e.to_string())?)?, &lock(&gpu).swap_chain)?;
        // GPUI rebuilds its composition after *its* device is lost and gives the surface a new visual: put the
        // swap chain on that one (GPUI commits the rebuilt tree after this callback)
        let g = Arc::clone(&gpu);
        platform
            .set_compositor_recreated_callback(Rc::new(move |handle: Box<dyn std::any::Any>| -> anyhow::Result<()> {
                attach(&visual_of(handle).map_err(anyhow::Error::msg)?, &lock(&g).swap_chain).map_err(anyhow::Error::msg)
            }))
            .map_err(|e| format!("video surface: {e:#}"))?;
        commit(&surface)?;
        platform.set_visible(false).map_err(|e| format!("video surface: {e:#}"))?;
        UI_SURFACE.set(Some(ui));
        Ok(WinVideo { hwnd, surface, gpu, bounds: None })
    }

    /// The window's scale factor as GPUI computes it on Windows (the window's DPI over 96): asked each time, so a
    /// move to a screen of another scale is followed
    fn scale(&self) -> f32 {
        // SAFETY: GPUI's live window handle
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    fn show(&self, on: bool) {
        if let Ok(p) = self.surface.platform_surface()
            && let Err(e) = p.set_visible(on)
        {
            eprintln!("kanal: video surface: {e:#}");
        }
    }
}

impl VideoOut for WinVideo {
    fn make_sink(&mut self) -> Result<gst::Element, String> {
        let sink = gst::ElementFactory::make("d3d11videosink").build().map_err(|e| format!("d3d11videosink: {e}"))?;
        // Checked, not assumed: a missing property would panic in set_property (deprecated since 1.24, see the
        // module doc)
        if sink.find_property("draw-on-shared-texture").is_none() {
            return Err("d3d11videosink has no draw-on-shared-texture any more".into());
        }
        sink.set_property("draw-on-shared-texture", true);
        let gpu = Arc::clone(&self.gpu);
        // On the streaming thread, once per frame; the sink expects `draw` to be called before this returns
        sink.connect("begin-draw", false, move |args| {
            if let Ok(sink) = args[0].get::<gst::Element>() {
                lock(&gpu).draw(&sink);
            }
            None
        });
        Ok(sink)
    }

    fn set_rect(&mut self, rect: Option<VideoRect>) {
        let Some(r) = rect else {
            if self.bounds.take().is_some() {
                self.show(false);
            }
            return;
        };
        let (x, y, w, h) = device_rect(r, self.scale());
        let bounds = Bounds { origin: point(DevicePixels(x), DevicePixels(y)), size: size(DevicePixels(w), DevicePixels(h)) };
        if self.bounds == Some(bounds) {
            return;
        }
        let was_shown = self.bounds.is_some();
        self.bounds = Some(bounds);
        // Outside prepaint, so GPUI keeps the surface under its overlay surface (where a surface is stacked
        // follows the element that places it while prepainting; none does here)
        if let Ok(p) = self.surface.platform_surface()
            && let Err(e) = p.set_bounds(bounds)
        {
            eprintln!("kanal: video surface: {e:#}");
        }
        lock(&self.gpu).want((w as u32, h as u32));
        if !was_shown {
            self.show(true);
        }
    }

    /// Nothing to do: the black under the window is the base surface's (`OnUiSurface`), sized by GPUI
    fn set_window_size(&mut self, _w: f32, _h: f32) {}

    fn tick(&mut self) {
        let lost = lock(&self.gpu).lost;
        if !lost {
            return;
        }
        // A new device and swap chain at the box's size, on the visual. The sink keeps its own device; its next
        // `draw` opens the new texture's handle.
        let wanted = lock(&self.gpu).wanted;
        match Gpu::new(wanted) {
            Ok(fresh) => {
                let swap_chain = fresh.swap_chain.clone();
                *lock(&self.gpu) = fresh;
                let attached = self
                    .surface
                    .platform_surface()
                    .map_err(|e| e.to_string())
                    .and_then(|p| p.platform_handle().map_err(|e| e.to_string()))
                    .and_then(visual_of)
                    .and_then(|v| attach(&v, &swap_chain))
                    .and_then(|()| commit(&self.surface));
                if let Err(e) = attached {
                    eprintln!("kanal: video: after a lost device: {e}");
                }
            }
            // Tried again on the next poll
            Err(e) => eprintln!("kanal: video: a new D3D11 device: {e}"),
        }
    }

    fn stopped(&mut self) {
        lock(&self.gpu).clear();
    }
}

impl Drop for WinVideo {
    fn drop(&mut self) {
        self.show(false);
        UI_SURFACE.set(None);
    }
}

/// A COM call that succeeded without handing back its object
fn missing() -> windows::core::Error {
    windows::core::Error::from(E_FAIL)
}

fn lock(gpu: &Mutex<Gpu>) -> MutexGuard<'_, Gpu> {
    gpu.lock().unwrap_or_else(|e| e.into_inner())
}

/// GPUI's portal hands its visual over as `windows::core::IUnknown` (`PlatformSurfaceAttachment::platform_handle`);
/// this crate's `windows` is the same version as gpui-fast-d3d11's, so the `Any` downcast finds the same type
fn visual_of(handle: Box<dyn std::any::Any>) -> Result<IDCompositionVisual, String> {
    let unknown = handle.downcast::<IUnknown>().map_err(|_| "the video surface is not a DirectComposition visual".to_string())?;
    unknown.cast::<IDCompositionVisual>().map_err(|e| format!("IDCompositionVisual: {e}"))
}

fn attach(visual: &IDCompositionVisual, swap_chain: &IDXGISwapChain1) -> Result<(), String> {
    // SAFETY: a visual on GPUI's device and a composition swap chain of ours
    unsafe { visual.SetContent(swap_chain) }.map_err(|e| format!("the video visual's content: {e}"))
}

/// Commits GPUI's DirectComposition device after `attach`. The portal owns the device and `IDCompositionVisual` has
/// no getter for it; the portal commits whenever it places its visual, and `set_parent_origin` places it again
/// unconditionally (unlike `set_bounds`, which skips an unchanged rectangle). A root surface's parent origin is the
/// window's top left, (0, 0), so nothing moves.
fn commit(surface: &WindowCompositionSurface) -> Result<(), String> {
    surface
        .platform_surface()
        .and_then(|p| p.set_parent_origin(Point::default()))
        .map_err(|e| format!("committing the video visual: {e:#}"))
}

/// A video rect (GPUI logical px) in the window's device px at `scale`. Edges are rounded, not the size, so the
/// picture ends where GPUI's box ends (as the Linux player's render rectangle)
fn device_rect(r: VideoRect, scale: f32) -> (i32, i32, i32, i32) {
    let (x0, y0) = ((r.x * scale).round() as i32, (r.y * scale).round() as i32);
    let (x1, y1) = (((r.x + r.w) * scale).round() as i32, ((r.y + r.h) * scale).round() as i32);
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

/// The app's root element, painted on GPUI's overlay surface (above the video) once a `WinVideo` composes the
/// window, with a black quad over the whole window on the base surface (below the video): what the UI leaves
/// unpainted is black, as on Linux and macOS, and the video's box shows through the hole the UI leaves.
///
/// Both phases are wrapped: prepaint so the UI's hitboxes belong to the overlay surface (gpui-fast's input
/// regions follow the painted surface), paint for the pixels. Before a `WinVideo` exists the root paints as usual.
pub struct OnUiSurface {
    child: gpui_kit::AnyElement,
}

/// `root` on the overlay surface (see `OnUiSurface`)
pub fn on_ui_surface(root: impl IntoElement) -> OnUiSurface {
    OnUiSurface { child: root.into_any_element() }
}

impl Element for OnUiSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        let child = &mut self.child;
        let done = UI_SURFACE.get().is_some_and(|ui| window.with_composition_surface(ui, |w| child.prepaint(w, cx)).is_ok());
        if !done {
            self.child.prepaint(window, cx);
        }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        let whole = Bounds { origin: point(px(0.0), px(0.0)), size: window.viewport_size() };
        window.paint_quad(fill(whole, black()));
        let child = &mut self.child;
        let done = UI_SURFACE.get().is_some_and(|ui| window.with_composition_surface(ui, |w| child.paint(w, cx)).is_ok());
        if !done {
            self.child.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{VideoRect, device_rect};

    #[test]
    fn device_rect_scales_and_rounds_the_edges() {
        // The Live box in a 1280-wide window at 150 %: the edges land on the device pixels GPUI rounds to
        assert_eq!(device_rect(VideoRect { x: 912.0, y: 40.0, w: 340.0, h: 191.25 }, 1.5), (1368, 60, 510, 287));
        assert_eq!(device_rect(VideoRect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 }, 1.0), (0, 0, 1920, 1080));
        assert_eq!(device_rect(VideoRect { x: 0.0, y: 0.0, w: 0.2, h: 0.0 }, 2.0), (0, 0, 1, 1));
    }
}
