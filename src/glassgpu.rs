//! "Glass" material: a live, GPU-blurred picture of what's behind the notch (like RustyFiles' HyperGlass).
//!
//! The screen is read with DXGI Desktop Duplication on the graphics card that drives the notch's monitor
//! (hybrid laptops have two). While Frosted / Glass is on, the notch is left out of screen captures
//! (WDA_EXCLUDEFROMCAPTURE), so the picture is what's really behind it, never the notch itself. Each new
//! frame that changed the area behind the notch is blurred (Gaussian, on the GPU), given a little more
//! colour, shrunk and read back as a small picture that the notch lays under its tint, exactly where
//! Frosted's CPU picture goes. Nothing is read when the screen behind didn't change.
//!
//! Anything missing (remote desktop, a driver without duplication, a rotated screen…) reports why and the
//! notch falls back to Frosted. Access lost (resolution change, UAC prompt, full-screen game) is retried.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// The picture read back is this many times smaller than the window (it's a blur: no detail is lost).
const DOWN: u32 = 4;
/// Blur radius in screen pixels (macOS' sidebar glass is about this soft).
const BLUR: f32 = 22.0;
/// Colour boost and a touch of light, as Frosted does on the CPU.
const SATURATION: f32 = 1.4;

struct Engine {
    out_rect: RECT,
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    dup: IDXGIOutputDuplication,
    dc: ID2D1DeviceContext,
    /// Our copy of the screen area behind the window (+ its D2D view), the effect chain, the target, the readback.
    area: Option<Area>,
}

struct Area {
    rect: RECT,
    tex: ID3D11Texture2D,
    out: ID2D1Image,
    _src: ID2D1Bitmap1,
    _fx: Vec<ID2D1Effect>,
    target: ID2D1Bitmap1,
    cpu: ID2D1Bitmap1,
    size: (u32, u32),
}

#[derive(Default)]
struct State {
    engine: Option<Engine>,
    /// Why it isn't running (shown in Settings); empty when it is.
    error: String,
    /// When to try starting again after a failure.
    retry_at: Option<Instant>,
    /// The next frame must be read even if nothing changed (new window position, fresh start).
    force: bool,
}

/// Releasing the duplication and the D3D device while the thread exits (under the loader lock) can hang
/// the process for good, so anything still running then is left for Windows to reclaim. `stop()` is
/// the normal way to release it, on the live thread.
impl Drop for State {
    fn drop(&mut self) {
        if let Some(e) = self.engine.take() {
            std::mem::forget(e);
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State { engine: None, error: String::new(), retry_at: None, force: true });
}

static STATUS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Empty while Glass works; otherwise why it fell back to Frosted.
pub fn status() -> String {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

fn set_status(s: &str) {
    if let Ok(mut st) = STATUS.lock() {
        if *st != s {
            *st = s.to_string();
        }
    }
}

/// True while the GPU path is usable (otherwise the caller uses Frosted's CPU picture).
pub fn ok() -> bool {
    STATE.with(|s| {
        let s = s.borrow();
        s.engine.is_some() || s.retry_at.map_or(true, |t| Instant::now() >= t)
    })
}

/// Next poll reads the picture even if the screen didn't change (the window moved or resized).
pub fn invalidate() {
    STATE.with(|s| s.borrow_mut().force = true);
}

/// Stops duplicating the screen (Glass switched off).
pub fn stop() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.engine = None;
        s.retry_at = None;
        s.force = true;
    });
}

/// Reads the screen behind the window at `x, y` (`w × h` physical pixels) if it changed. Returns the
/// blurred picture (BGRA, `w / DOWN × h / DOWN`) when there's a new one, `Ok(None)` when nothing changed,
/// and `Err` when Glass can't run here (the caller falls back to Frosted).
pub fn poll(x: i32, y: i32, w: i32, h: i32) -> std::result::Result<Option<(Vec<u8>, u32, u32)>, ()> {
    STATE.with(|cell| {
        let mut s = cell.borrow_mut();
        // The notch moved to another monitor: start over on that one's graphics card.
        if let Some(e) = &s.engine {
            let r = e.out_rect;
            if !(x >= r.left && x < r.right && y >= r.top && y < r.bottom) {
                s.engine = None;
            }
        }
        if s.engine.is_none() {
            if s.retry_at.is_some_and(|t| Instant::now() < t) {
                return Err(());
            }
            match Engine::new(x, y) {
                Ok(e) => {
                    s.engine = Some(e);
                    s.error.clear();
                    s.retry_at = None;
                    s.force = true;
                    set_status("");
                }
                Err(msg) => {
                    crate::log(&format!("glass: {msg}"));
                    s.retry_at = Some(Instant::now() + Duration::from_secs(5));
                    set_status(&msg);
                    s.error = msg;
                    return Err(());
                }
            }
        }
        let force = std::mem::take(&mut s.force);
        let e = s.engine.as_mut().unwrap();
        match unsafe { e.frame(x, y, w, h, force) } {
            Ok(r) => Ok(r),
            Err(err) => {
                // Access lost (mode change, secure desktop, full-screen exclusive): start again shortly.
                let lost = err.code() == DXGI_ERROR_ACCESS_LOST || err.code() == DXGI_ERROR_DEVICE_REMOVED;
                s.engine = None;
                s.force = true;
                s.retry_at = Some(Instant::now() + Duration::from_millis(if lost { 400 } else { 3000 }));
                if !lost {
                    let msg = format!("Glass paused: {}", err.message());
                    crate::log(&format!("glass: {msg}"));
                    set_status(&msg);
                }
                Err(())
            }
        }
    })
}

impl Engine {
    /// Finds the monitor (and its graphics card) showing the point, and starts duplicating it.
    fn new(x: i32, y: i32) -> std::result::Result<Engine, String> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("No DXGI ({})", e.message()))?;
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let mut j = 0;
                while let Ok(output) = adapter.EnumOutputs(j) {
                    j += 1;
                    let Ok(desc) = output.GetDesc() else { continue };
                    let r = desc.DesktopCoordinates;
                    if !desc.AttachedToDesktop.as_bool() || !(x >= r.left && x < r.right && y >= r.top && y < r.bottom) {
                        continue;
                    }
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                        return Err("Glass needs a monitor in landscape (not rotated).".into());
                    }
                    return Self::on(&adapter, &output, r).map_err(|e| {
                        if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                            "Windows isn't letting apps read the screen right now (sign-in, UAC or lock screen); retrying.".to_string()
                        } else if e.code() == DXGI_ERROR_UNSUPPORTED {
                            "This graphics driver can't share the screen with apps.".to_string()
                        } else if e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE {
                            "Too many apps are recording the screen right now.".to_string()
                        } else {
                            format!("Graphics card unavailable ({})", e.message())
                        }
                    });
                }
            }
            Err("No graphics card shows this monitor (remote desktop?).".into())
        }
    }

    unsafe fn on(adapter: &IDXGIAdapter1, output: &IDXGIOutput, out_rect: RECT) -> Result<Engine> {
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let device: ID3D11Device = device.unwrap();
        let ctx = ctx.unwrap();
        let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d = factory.CreateDevice(&device.cast::<IDXGIDevice>()?)?;
        let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        dc.SetDpi(96.0, 96.0);
        Ok(Engine { out_rect, ctx, device, dup, dc, area: None })
    }

    /// The copy of the screen area, effects and readback bitmaps for a window rectangle (made once per size).
    unsafe fn area(&mut self, rect: RECT) -> Result<&Area> {
        let same = self.area.as_ref().is_some_and(|a| a.rect == rect);
        if !same {
            self.area = None;
            let (w, h) = ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex: ID3D11Texture2D = tex.unwrap();
            let fmt = |alpha| D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha };
            let props = |alpha, options| D2D1_BITMAP_PROPERTIES1 { pixelFormat: fmt(alpha), dpiX: 96.0, dpiY: 96.0, bitmapOptions: options, colorContext: std::mem::ManuallyDrop::new(None) };
            let src = self.dc.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&props(D2D1_ALPHA_MODE_IGNORE, D2D1_BITMAP_OPTIONS_NONE)))?;

            // Edges repeat outward (so the blur doesn't darken them), blur, colour, shrink.
            let border = self.dc.CreateEffect(&CLSID_D2D1Border)?;
            border.SetInput(0, &src.cast::<ID2D1Image>()?, true);
            border.SetValue(D2D1_BORDER_PROP_EDGE_MODE_X.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_BORDER_EDGE_MODE_CLAMP.0 as u32).to_le_bytes())?;
            border.SetValue(D2D1_BORDER_PROP_EDGE_MODE_Y.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_BORDER_EDGE_MODE_CLAMP.0 as u32).to_le_bytes())?;
            let blur = self.dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
            blur.SetInput(0, &border.GetOutput()?, true);
            blur.SetValue(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &BLUR.to_le_bytes())?;
            blur.SetValue(D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32, D2D1_PROPERTY_TYPE_ENUM, &(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32).to_le_bytes())?;
            let color = self.dc.CreateEffect(&CLSID_D2D1ColorMatrix)?;
            color.SetInput(0, &blur.GetOutput()?, true);
            let m = vibrancy();
            let bytes: Vec<u8> = m.iter().flat_map(|v| v.to_le_bytes()).collect();
            color.SetValue(D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32, D2D1_PROPERTY_TYPE_MATRIX_5X4, &bytes)?;
            let scale = self.dc.CreateEffect(&CLSID_D2D1Scale)?;
            scale.SetInput(0, &color.GetOutput()?, true);
            let k = 1.0 / DOWN as f32;
            let kb: Vec<u8> = [k, k].iter().flat_map(|v| v.to_le_bytes()).collect();
            scale.SetValue(D2D1_SCALE_PROP_SCALE.0 as u32, D2D1_PROPERTY_TYPE_VECTOR2, &kb)?;
            let out = scale.GetOutput()?;

            let size = ((w / DOWN).max(2), (h / DOWN).max(2));
            let su = D2D_SIZE_U { width: size.0, height: size.1 };
            let target = self.dc.CreateBitmap(su, None, 0, &props(D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BITMAP_OPTIONS_TARGET))?;
            let cpu = self.dc.CreateBitmap(su, None, 0, &props(D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW))?;
            self.area = Some(Area { rect, tex, out, _src: src, _fx: vec![border, blur, color, scale], target, cpu, size });
        }
        Ok(self.area.as_ref().unwrap())
    }

    unsafe fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, force: bool) -> Result<Option<(Vec<u8>, u32, u32)>> {
        // The window's rectangle on this monitor's picture (cut to the monitor).
        let o = self.out_rect;
        let rect = RECT {
            left: (x - o.left).clamp(0, o.right - o.left - 2),
            top: (y - o.top).clamp(0, o.bottom - o.top - 2),
            right: (x + w - o.left).clamp(2, o.right - o.left),
            bottom: (y + h - o.top).clamp(2, o.bottom - o.top),
        };
        if rect.right - rect.left < 2 || rect.bottom - rect.top < 2 {
            return Ok(None);
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        match self.dup.AcquireNextFrame(0, &mut info, &mut res) {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) => return Err(e),
        }
        let result = (|| -> Result<Option<(Vec<u8>, u32, u32)>> {
            // Only the mouse moved, or the change was somewhere else on the screen: keep the last picture.
            let force = force || self.area.as_ref().map_or(true, |a| a.rect != rect);
            if info.LastPresentTime == 0 || (!force && !self.touches(&rect, info.TotalMetadataBufferSize)) {
                return Ok(None);
            }
            let Some(res) = res.as_ref() else { return Ok(None) };
            let desktop: ID3D11Texture2D = res.cast()?;
            let area = self.area(rect)?;
            let (tex, out, target, cpu, size) = (area.tex.clone(), area.out.clone(), area.target.clone(), area.cpu.clone(), area.size);
            let bx = D3D11_BOX { left: rect.left as u32, top: rect.top as u32, front: 0, right: rect.right as u32, bottom: rect.bottom as u32, back: 1 };
            self.ctx.CopySubresourceRegion(&tex, 0, 0, 0, 0, &desktop, 0, Some(&bx));
            self.dc.SetTarget(&target);
            self.dc.BeginDraw();
            self.dc.Clear(None);
            self.dc.DrawImage(&out, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_COPY);
            self.dc.EndDraw(None, None)?;
            cpu.CopyFromBitmap(None, &target, None)?;
            let map = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
            let (w, h) = size;
            let mut px = vec![0u8; (w * h * 4) as usize];
            for row in 0..h as usize {
                let src = std::slice::from_raw_parts(map.bits.add(row * map.pitch as usize), w as usize * 4);
                px[row * w as usize * 4..(row + 1) * w as usize * 4].copy_from_slice(src);
            }
            let _ = cpu.Unmap();
            for p in px.chunks_exact_mut(4) {
                p[3] = 255;
            }
            Ok(Some((px, w, h)))
        })();
        let _ = self.dup.ReleaseFrame();
        result
    }

    /// Whether this frame's changed areas (dirty or moved) touch `rect`.
    unsafe fn touches(&self, rect: &RECT, meta: u32) -> bool {
        if meta == 0 {
            return false;
        }
        let hit = |r: &RECT| r.left < rect.right && r.right > rect.left && r.top < rect.bottom && r.bottom > rect.top;
        let mut dirty = vec![RECT::default(); (meta as usize / std::mem::size_of::<RECT>()).max(1)];
        let mut need = 0u32;
        if self.dup.GetFrameDirtyRects((dirty.len() * std::mem::size_of::<RECT>()) as u32, dirty.as_mut_ptr(), &mut need).is_err() {
            return true;
        }
        if dirty[..need as usize / std::mem::size_of::<RECT>()].iter().any(hit) {
            return true;
        }
        let n = (meta as usize / std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>()).max(1);
        let mut moves = vec![DXGI_OUTDUPL_MOVE_RECT::default(); n];
        if self.dup.GetFrameMoveRects((n * std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32, moves.as_mut_ptr(), &mut need).is_err() {
            return true;
        }
        moves[..need as usize / std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>()].iter().any(|m| hit(&m.DestinationRect))
    }
}

/// Saturation `SATURATION` (Rec. 601 weights), ×1.06 and a little light: rows are r, g, b, a, offset.
fn vibrancy() -> [f32; 20] {
    let (s, k, o) = (SATURATION, 1.06, 6.0 / 255.0);
    let wgt = [0.299, 0.587, 0.114];
    let mut m = [0f32; 20];
    for i in 0..3 {
        for j in 0..3 {
            m[i * 4 + j] = ((1.0 - s) * wgt[i] + if i == j { s } else { 0.0 }) * k;
        }
    }
    m[3 * 4 + 3] = 1.0;
    for j in 0..3 {
        m[16 + j] = o;
    }
    m
}
