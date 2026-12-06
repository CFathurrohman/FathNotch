//! "Glass" material: live liquid glass behind the notch, after RustyFiles' HyperGlass (whose optics follow
//! tomacco/amazing-glass, both MIT). Written here from the same model; the shader below is our own.
//!
//! What makes it glass rather than Mica:
//!  - a light blur (σ ≈ 10 px), so shapes and colours behind stay readable through it;
//!  - a refracting rim: within ~44 px of the edge the glass is a thick lens (squircle profile, index 1.5),
//!    so the backdrop bends inward and shows almost sharp at the edge;
//!  - vivid colour (saturation ×2.25), only a little dimming and a 10 % tint;
//!  - light on the rim: a bright hairline and glow facing the top-left light, a faint dark line inside.
//!
//! The screen is read with DXGI Desktop Duplication on the graphics card that drives the notch's monitor
//! (while Glass is on, the notch is left out of captures, so the picture is what's really behind it). The
//! area behind the notch gets a mip pyramid (13-tap downsample per level) and one pixel shader renders the
//! glass for the notch's current outline, read back as a picture the notch lays under its text. The
//! shader runs only when the screen behind changed or the outline moved.
//!
//! Anything missing (remote desktop, a driver without duplication, a rotated screen…) reports why and the
//! notch falls back to Frosted. Access lost (resolution change, UAC prompt, full-screen game) is retried.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::{s, Interface, Result, PCSTR};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// The notch's outline and colours for one glass picture, in device pixels of the window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    /// Box left, top, right, bottom (the outline without its ears).
    pub rect: [f32; 4],
    /// Corner radius (bottom corners; also top when not attached).
    pub radius: f32,
    /// Device pixels per DIP.
    pub scale: f32,
    /// Hangs from the top of the screen (no rim along the top).
    pub attached: bool,
    /// Light glass for dark text (1) or dark glass for light text (0), eased in between.
    pub light: f32,
    /// Tint slider, 0..1.
    pub tint: f32,
}

const HLSL: &str = r#"
cbuffer CB : register(b0)
{
    float4 uSize;   // xy: region (mip 0) size px
    float4 uBox;    // xy: box centre px, zw: half size px (top pushed far up when attached)
    float4 uShape;  // x: radius px, y: device px per DIP, z: rim width px, w: frost level (mip)
    float4 uLook;   // x: thickness (share of the rim), y: saturation, z: lum, w: contrast
    float4 uTint;   // rgb, a
    float4 uRim;    // x: rim light gain, y: hairline width px, z: inner dark line, w: light angle deg
    float4 uMisc;   // x: frost kept at the very edge (share), y: tone (1 = dark text), z: light-text ceiling, w: dark-text floor
    float4 uPass;   // xy: source texel size, zw: target size (downsample pass)
};
Texture2D<float4> tA : register(t0);
SamplerState sLin : register(s0);

float4 VSMain(uint id : SV_VertexID) : SV_Position
{
    float2 p = float2((id << 1) & 2, id & 2);
    return float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
}

// One level of the blur pyramid: the 13-tap downsample (Jimenez, Call of Duty: Advanced Warfare).
float4 PSDown(float4 pos : SV_Position) : SV_Target
{
    float2 uv = pos.xy / uPass.zw;
    float2 t = uPass.xy;
    float4 c = tA.SampleLevel(sLin, uv, 0) * 0.125;
    c += (tA.SampleLevel(sLin, uv + t * float2(-1, -1), 0) + tA.SampleLevel(sLin, uv + t * float2(1, -1), 0)
        + tA.SampleLevel(sLin, uv + t * float2(-1, 1), 0) + tA.SampleLevel(sLin, uv + t * float2(1, 1), 0)) * 0.125;
    c += (tA.SampleLevel(sLin, uv + t * float2(0, -2), 0) + tA.SampleLevel(sLin, uv + t * float2(-2, 0), 0)
        + tA.SampleLevel(sLin, uv + t * float2(2, 0), 0) + tA.SampleLevel(sLin, uv + t * float2(0, 2), 0)) * 0.0625;
    c += (tA.SampleLevel(sLin, uv + t * float2(-2, -2), 0) + tA.SampleLevel(sLin, uv + t * float2(2, -2), 0)
        + tA.SampleLevel(sLin, uv + t * float2(-2, 2), 0) + tA.SampleLevel(sLin, uv + t * float2(2, 2), 0)) * 0.03125;
    return c;
}

// Signed distance to a rounded box (negative inside) and the outward normal.
float BoxSdf(float2 p, float2 h, float r, out float2 n)
{
    float2 q = abs(p) - (h - r);
    float2 sg = float2(p.x >= 0.0 ? 1.0 : -1.0, p.y >= 0.0 ? 1.0 : -1.0);
    if (q.x > 0.0 && q.y > 0.0) { float l = length(q); n = q / l * sg; return l - r; }
    n = (q.x > q.y) ? float2(sg.x, 0.0) : float2(0.0, sg.y);
    return max(q.x, q.y) - r;
}

// The rim's height across its width (0 at the edge, 1 where the flat top starts): a squircle, 1 - (1 - t)^4, to the 1/4.
float Height(float t)
{
    float u = 1.0 - t;
    return pow(max(1.0 - u * u * u * u, 0.0), 0.25);
}

// How far a ray is pushed sideways through glass of thickness T at depth t of a rim B wide (Snell, index 1.5).
float Bend(float t, float B, float T)
{
    if (t >= 1.0) return 0.0;
    float a = max(t, 0.001), b = min(a + 0.001, 1.0);
    float slope = (Height(b) - Height(a)) / (b - a) * T / B;
    float inc = atan(slope);
    float refr = asin(sin(inc) / 1.5);
    return T * tan(inc - refr);
}

// Colour: saturation, then lum x contrast, then the tint.
float3 Grade(float3 x)
{
    float l = dot(x, float3(0.2126, 0.7152, 0.0722));
    x = saturate(l + (x - l) * uLook.y);
    x = saturate(x * (uLook.z * uLook.w) + 0.5 * (1.0 - uLook.w));
    return lerp(x, uTint.rgb, uTint.a);
}

float4 PSGlass(float4 pos : SV_Position) : SV_Target
{
    float2 p = pos.xy - uBox.xy;
    float2 h = uBox.zw;
    float hm = min(h.x, h.y);
    float r = min(uShape.x, hm);
    float B = uShape.z;
    // Depth from the true outline; the bend's direction from a rounder box so it turns smoothly round the corners.
    float2 n, nT;
    BoxSdf(p, h, min(max(r, B), hm), n);
    float D = -BoxSdf(p, h, r, nT);
    float t = saturate(D / B);
    float bend = D > 0.0 ? Bend(t, B, B * uLook.x) : 0.0;
    float2 q = pos.xy - n * bend;
    // Frost: the pyramid level for the blur, less of it at the very edge so the bending shows.
    float lod = uShape.w * lerp(uMisc.x, 1.0, smoothstep(0.0, 1.0, t));
    float3 c = Grade(tA.SampleLevel(sLin, q / uSize.xy, lod).rgb);

    // Readability, locally: a wallpaper with bright streaks next to dark areas averages "fine" while text
    // over the streaks washes out. So the light of the neighbourhood (two pyramid levels coarser than the
    // frost, graded the same way) is held under a ceiling for light text, or over a floor for dark text,
    // blended by the tone. Dim / dark areas are left as they are; only what's too bright (too dark) changes.
    float L = dot(Grade(tA.SampleLevel(sLin, q / uSize.xy, uShape.w + 2.0).rgb), float3(0.2126, 0.7152, 0.0722));
    float3 forLight = c * min(1.0, uMisc.z / max(L, 0.001));
    float3 forDark = 1.0 - (1.0 - c) * min(1.0, (1.0 - uMisc.w) / max(1.0 - L, 0.001));
    c = lerp(forLight, forDark, uMisc.y);

    // Light on the rim: a hairline and soft glow, strongest facing the light; a faint dark line inside on the far side.
    float ang = radians(uRim.w);
    float facing = dot(n, float2(cos(ang), sin(ang)));
    float lit = pow(max(0.0, facing), 1.6);
    float back = pow(max(0.0, -facing), 2.2) * 0.55;
    float rw = max(uRim.y, 1.0);
    float aa = saturate(D + 1.0);
    float ln = exp(-(D / rw) * (D / rw)) * (0.22 + 0.78 * (lit + back));
    float soft = exp(-max(D, 0.0) / (0.55 * B)) * 0.22 * (lit + 0.6 * back);
    float glow = min(1.0, (ln + soft) * aa * uRim.x);
    float dz = (D - 1.6 * rw) / (0.9 * rw);
    float shade = exp(-dz * dz) * uRim.z * aa * (1.0 - lit);
    c = lerp(c, float3(1, 1, 1), glow);
    c = lerp(c, float3(0, 0, 0), shade);
    return float4(c, 1.0);
}
"#;

struct Engine {
    out_rect: RECT,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    vs: ID3D11VertexShader,
    ps_down: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cb: ID3D11Buffer,
    /// The whole monitor as last seen (so a new area can be built without waiting for the screen to change).
    desk: Option<ID3D11Texture2D>,
    area: Option<Area>,
    /// The area's pyramid is out of date (the screen behind changed, or the area moved).
    stale: bool,
    last_look: Option<(Look, RECT)>,
    /// Mean brightness (0..1) of the backdrop under the outline, for the text tone.
    luma: Option<f32>,
}

struct Area {
    rect: RECT,
    size: (u32, u32),
    levels: u32,
    pyr: ID3D11Texture2D,
    srv_all: ID3D11ShaderResourceView,
    srv_level: Vec<ID3D11ShaderResourceView>,
    rtv_level: Vec<Option<ID3D11RenderTargetView>>,
    out_rtv: ID3D11RenderTargetView,
    out: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    /// The most blurred level, read back to measure how bright the backdrop is (RustyFiles: backdrop_luma).
    luma_stage: ID3D11Texture2D,
}

struct State {
    engine: Option<Engine>,
    retry_at: Option<Instant>,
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
    static STATE: RefCell<State> = RefCell::new(State { engine: None, retry_at: None, force: true });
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

/// Mean brightness (0..1) of what's behind the notch while Glass runs; `None` before it has measured.
pub fn backdrop_luma() -> Option<f32> {
    STATE.with(|s| s.borrow().engine.as_ref().and_then(|e| e.luma))
}

/// Next poll renders a picture even if nothing changed.
pub fn invalidate() {
    STATE.with(|s| s.borrow_mut().force = true);
}

/// Stops duplicating the screen (Glass switched off, or the app is closing).
pub fn stop() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.engine = None;
        s.retry_at = None;
        s.force = true;
    });
}

/// The glass for the window at `x, y` (`w × h` device px) with this outline: a new picture (BGRA, `w × h`)
/// when the screen behind or the outline changed, `Ok(None)` when not, `Err` when Glass can't run here.
pub fn poll(x: i32, y: i32, w: i32, h: i32, look: &Look) -> std::result::Result<Option<(Vec<u8>, u32, u32)>, ()> {
    STATE.with(|cell| {
        let mut s = cell.borrow_mut();
        if let Some(e) = &s.engine {
            let r = e.out_rect;
            if !(x >= r.left && x < r.right && y >= r.top && y < r.bottom) {
                s.engine = None; // moved to another monitor
            }
        }
        if s.engine.is_none() {
            if s.retry_at.is_some_and(|t| Instant::now() < t) {
                return Err(());
            }
            match Engine::new(x, y) {
                Ok(e) => {
                    s.engine = Some(e);
                    s.retry_at = None;
                    s.force = true;
                    set_status("");
                }
                Err(msg) => {
                    crate::log(&format!("glass: {msg}"));
                    s.retry_at = Some(Instant::now() + Duration::from_secs(5));
                    set_status(&msg);
                    return Err(());
                }
            }
        }
        let force = std::mem::take(&mut s.force);
        let e = s.engine.as_mut().unwrap();
        match unsafe { e.frame(x, y, w, h, look, force) } {
            Ok(r) => Ok(r),
            Err(err) => {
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

unsafe fn compile(entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    let mut code = None;
    let mut errs = None;
    let r = D3DCompile(HLSL.as_ptr() as *const _, HLSL.len(), s!("glass.hlsl"), None, None, entry, target, 1 << 15, 0, &mut code, Some(&mut errs));
    if r.is_err() {
        let msg = errs
            .map(|b: ID3DBlob| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned())
            .unwrap_or_default();
        return Err(format!("Glass shader didn't compile: {msg}"));
    }
    let b: ID3DBlob = code.ok_or("Glass shader didn't compile.")?;
    Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
}

fn tex_desc(w: u32, h: u32, levels: u32, usage: D3D11_USAGE, bind: u32, cpu: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: levels,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    }
}

impl Engine {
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
                    return Self::on(&adapter, &output, r);
                }
            }
            Err("No graphics card shows this monitor (remote desktop?).".into())
        }
    }

    unsafe fn on(adapter: &IDXGIAdapter1, output: &IDXGIOutput, out_rect: RECT) -> std::result::Result<Engine, String> {
        let hw = |e: windows::core::Error| {
            if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                "Windows isn't letting apps read the screen right now (sign-in, UAC or lock screen); retrying.".to_string()
            } else if e.code() == DXGI_ERROR_UNSUPPORTED {
                "This graphics driver can't share the screen with apps.".to_string()
            } else if e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE {
                "Too many apps are recording the screen right now.".to_string()
            } else {
                format!("Graphics card unavailable ({})", e.message())
            }
        };
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx)).map_err(hw)?;
        let device: ID3D11Device = device.unwrap();
        let ctx = ctx.unwrap();
        let dup = output.cast::<IDXGIOutput1>().map_err(hw)?.DuplicateOutput(&device).map_err(hw)?;

        let vs_code = compile(s!("VSMain"), s!("vs_5_0"))?;
        let down_code = compile(s!("PSDown"), s!("ps_5_0"))?;
        let glass_code = compile(s!("PSGlass"), s!("ps_5_0"))?;
        let (mut vs, mut ps_down, mut ps_glass, mut sampler, mut cb) = (None, None, None, None, None);
        device.CreateVertexShader(&vs_code, None, Some(&mut vs)).map_err(hw)?;
        device.CreatePixelShader(&down_code, None, Some(&mut ps_down)).map_err(hw)?;
        device.CreatePixelShader(&glass_code, None, Some(&mut ps_glass)).map_err(hw)?;
        let sd = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        device.CreateSamplerState(&sd, Some(&mut sampler)).map_err(hw)?;
        let bd = D3D11_BUFFER_DESC { ByteWidth: 128, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
        device.CreateBuffer(&bd, None, Some(&mut cb)).map_err(hw)?;
        Ok(Engine {
            out_rect,
            device,
            ctx,
            dup,
            vs: vs.unwrap(),
            ps_down: ps_down.unwrap(),
            ps_glass: ps_glass.unwrap(),
            sampler: sampler.unwrap(),
            cb: cb.unwrap(),
            desk: None,
            area: None,
            stale: true,
            last_look: None,
            luma: None,
        })
    }

    unsafe fn ensure_area(&mut self, rect: RECT) -> Result<()> {
        if self.area.as_ref().is_some_and(|a| a.rect == rect) {
            return Ok(());
        }
        self.area = None;
        self.stale = true;
        let (w, h) = ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32);
        let levels = (32 - w.min(h).leading_zeros()).clamp(1, 7);
        let rt_srv = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
        let mut pyr = None;
        self.device.CreateTexture2D(&tex_desc(w, h, levels, D3D11_USAGE_DEFAULT, rt_srv, 0), None, Some(&mut pyr))?;
        let pyr: ID3D11Texture2D = pyr.unwrap();
        let srv = |most: u32, n: u32| -> Result<ID3D11ShaderResourceView> {
            let d = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: most, MipLevels: n } },
            };
            let mut v = None;
            self.device.CreateShaderResourceView(&pyr, Some(&d), Some(&mut v))?;
            Ok(v.unwrap())
        };
        let srv_all = srv(0, levels)?;
        let mut srv_level = Vec::new();
        let mut rtv_level = vec![None];
        for l in 0..levels {
            srv_level.push(srv(l, 1)?);
            if l > 0 {
                let d = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_RTV { MipSlice: l } },
                };
                let mut v = None;
                self.device.CreateRenderTargetView(&pyr, Some(&d), Some(&mut v))?;
                rtv_level.push(v);
            }
        }
        let (mut out, mut staging, mut out_rtv) = (None, None, None);
        self.device.CreateTexture2D(&tex_desc(w, h, 1, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0), None, Some(&mut out))?;
        self.device.CreateTexture2D(&tex_desc(w, h, 1, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32), None, Some(&mut staging))?;
        let out: ID3D11Texture2D = out.unwrap();
        self.device.CreateRenderTargetView(&out, None, Some(&mut out_rtv))?;
        let top = levels - 1;
        let mut luma_stage = None;
        self.device.CreateTexture2D(&tex_desc((w >> top).max(1), (h >> top).max(1), 1, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32), None, Some(&mut luma_stage))?;
        self.area = Some(Area {
            rect,
            size: (w, h),
            levels,
            pyr,
            srv_all,
            srv_level,
            rtv_level,
            out_rtv: out_rtv.unwrap(),
            out,
            staging: staging.unwrap(),
            luma_stage: luma_stage.unwrap(),
        });
        Ok(())
    }

    unsafe fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, look: &Look, force: bool) -> Result<Option<(Vec<u8>, u32, u32)>> {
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
        // 1. A new screen picture, if any: keep a copy of the whole monitor; note whether our area changed.
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        match self.dup.AcquireNextFrame(0, &mut info, &mut res) {
            Ok(()) => {
                let r = (|| -> Result<()> {
                    if info.LastPresentTime == 0 {
                        return Ok(());
                    }
                    let Some(res) = res.as_ref() else { return Ok(()) };
                    let tex: ID3D11Texture2D = res.cast()?;
                    if self.desk.is_none() {
                        let mut d = D3D11_TEXTURE2D_DESC::default();
                        tex.GetDesc(&mut d);
                        d.Usage = D3D11_USAGE_DEFAULT;
                        d.BindFlags = 0;
                        d.CPUAccessFlags = 0;
                        d.MiscFlags = 0;
                        d.MipLevels = 1;
                        let mut t = None;
                        self.device.CreateTexture2D(&d, None, Some(&mut t))?;
                        self.desk = t;
                        self.stale = true;
                    } else if self.touches(&rect, info.TotalMetadataBufferSize) {
                        self.stale = true;
                    }
                    if let Some(desk) = &self.desk {
                        self.ctx.CopyResource(desk, &tex);
                    }
                    Ok(())
                })();
                let _ = self.dup.ReleaseFrame();
                r?;
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(e) => return Err(e),
        }
        let Some(desk) = self.desk.clone() else { return Ok(None) };
        self.ensure_area(rect)?;
        let look_changed = self.last_look != Some((*look, rect));
        if !(self.stale || look_changed || force) {
            return Ok(None);
        }
        let area = self.area.as_ref().unwrap();
        let (aw, ah) = area.size;
        let ctx = &self.ctx;
        ctx.VSSetShader(&self.vs, None);
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        let mut cbv = [0f32; 32];

        // 2. The area's blur pyramid.
        if self.stale {
            self.stale = false;
            let bx = D3D11_BOX { left: rect.left as u32, top: rect.top as u32, front: 0, right: rect.right as u32, bottom: rect.bottom as u32, back: 1 };
            ctx.CopySubresourceRegion(&area.pyr, 0, 0, 0, 0, &desk, 0, Some(&bx));
            ctx.PSSetShader(&self.ps_down, None);
            for l in 1..area.levels {
                let (sw, sh) = ((aw >> (l - 1)).max(1), (ah >> (l - 1)).max(1));
                let (tw, th) = ((aw >> l).max(1), (ah >> l).max(1));
                cbv[28] = 1.0 / sw as f32;
                cbv[29] = 1.0 / sh as f32;
                cbv[30] = tw as f32;
                cbv[31] = th as f32;
                ctx.UpdateSubresource(&self.cb, 0, None, cbv.as_ptr() as *const _, 0, 0);
                ctx.PSSetShaderResources(0, Some(&[None]));
                ctx.OMSetRenderTargets(Some(&[area.rtv_level[l as usize].clone()]), None);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: tw as f32, Height: th as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
                ctx.PSSetShaderResources(0, Some(&[Some(area.srv_level[l as usize - 1].clone())]));
                ctx.Draw(3, 0);
            }
        }

        // 3. The glass for this outline.
        let s = look.scale.max(0.5);
        // The window may stick out of the monitor: shift the outline by what was cut on the left/top.
        let (dx, dy) = ((rect.left - (x - o.left)) as f32, (rect.top - (y - o.top)) as f32);
        let [l, t, r, b] = look.rect;
        let (l, r, b) = (l - dx, r - dx, b - dy);
        let t = if look.attached { t - dy - 4000.0 } else { t - dy };
        let (vis_w, vis_h) = (look.rect[2] - look.rect[0], look.rect[3] - look.rect[1]);
        let short = vis_w.min(vis_h) / s; // DIP
        let bezel = if short < 160.0 { 1.0 / 3.0 } else { 0.421 };
        let rim_dip = (short * bezel).clamp(4.0, 44.0);
        let sigma = 10.35 * s; // device px
        let lod = (1.2 * sigma).max(1.0).log2().min(area.levels as f32 - 1.0);
        let k = look.tint.clamp(0.0, 1.0);
        // Dark glass (light text) or light glass (dark text), eased between by `look.light`.
        let m = look.light.clamp(0.0, 1.0);
        let mixf = |a: f32, b: f32| a + (b - a) * m;
        let dark_tint = [20.0 / 255.0, 20.0 / 255.0, 24.0 / 255.0, 0.2 * k];
        let light_tint = [1.0, 1.0, 1.0, 0.45 + 0.4 * k];
        // (Readability whatever the Tint slider says is the shader's local ceiling / floor: uMisc.z / w below.)
        let tint = [mixf(dark_tint[0], 1.0), mixf(dark_tint[1], 1.0), mixf(dark_tint[2], 1.0), mixf(dark_tint[3], light_tint[3])];
        let (lum, contrast) = (mixf(1.0 - 0.4 * k, 1.0), mixf(1.0, 0.9));
        cbv = [
            aw as f32, ah as f32, 0.0, 0.0, //
            (l + r) / 2.0, (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0, //
            look.radius, s, rim_dip * s, lod, //
            1.6, 2.25, lum, contrast, //
            tint[0], tint[1], tint[2], tint[3], //
            0.25, 0.3 * s, 0.03, -135.0, //
            // frost at the edge; tone; light-text ceiling (0.30 at Tint 0 … 0.22 at 1); dark-text floor (0.76 … 0.84)
            0.12, m, 0.30 - 0.08 * k, 0.76 + 0.08 * k, //
            0.0, 0.0, 0.0, 0.0,
        ];
        ctx.UpdateSubresource(&self.cb, 0, None, cbv.as_ptr() as *const _, 0, 0);
        ctx.OMSetRenderTargets(Some(&[Some(area.out_rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: aw as f32, Height: ah as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
        ctx.PSSetShader(&self.ps_glass, None);
        ctx.PSSetShaderResources(0, Some(&[Some(area.srv_all.clone())]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);
        self.last_look = Some((*look, rect));

        // How bright the backdrop is under the outline: the mean of the most blurred level's texels whose centres
        // lie in the outline's box (not the rest of the canvas around a small closed notch).
        {
            let top = area.levels - 1;
            let (lw, lh) = ((aw >> top).max(1), (ah >> top).max(1));
            ctx.CopySubresourceRegion(&area.luma_stage, 0, 0, 0, 0, &area.pyr, top, None);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx.Map(&area.luma_stage, 0, D3D11_MAP_READ, 0, Some(&mut map)).is_ok() {
                let f = (1u32 << top) as f32;
                let (bl, bt) = ((look.rect[0] - dx) / f, (look.rect[1] - dy).max(0.0) / f);
                let (br, bb) = ((look.rect[2] - dx) / f, (look.rect[3] - dy) / f);
                let x0 = ((bl - 0.5).ceil().max(0.0) as u32).min(lw - 1);
                let y0 = ((bt - 0.5).ceil().max(0.0) as u32).min(lh - 1);
                let x1 = ((br - 0.5).ceil().max(0.0) as u32).clamp(x0 + 1, lw);
                let y1 = ((bb - 0.5).ceil().max(0.0) as u32).clamp(y0 + 1, lh);
                let (mut sum, mut n) = (0.0f32, 0u32);
                for yy in y0..y1 {
                    let row = (map.pData as *const u8).add(yy as usize * map.RowPitch as usize);
                    for xx in x0..x1 {
                        let p = row.add(xx as usize * 4);
                        let (b, g, r) = (*p as f32, *p.add(1) as f32, *p.add(2) as f32);
                        sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
                        n += 1;
                    }
                }
                ctx.Unmap(&area.luma_stage, 0);
                let new = (n > 0).then(|| sum / n as f32);
                // The readability floor used the previous value: render once more if it moved noticeably.
                if new.zip(self.luma).map_or(new != self.luma, |(a, b)| (a - b).abs() > 0.02) {
                    self.last_look = None;
                }
                self.luma = new;
            }
        }

        // 4. Read it back.
        ctx.CopyResource(&area.staging, &area.out);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&area.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut px = vec![0u8; (aw * ah * 4) as usize];
        let row = aw as usize * 4;
        for y in 0..ah as usize {
            let src = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row);
            px[y * row..(y + 1) * row].copy_from_slice(src);
        }
        ctx.Unmap(&area.staging, 0);
        Ok(Some((px, aw, ah)))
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
