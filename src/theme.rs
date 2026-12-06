//! Color schemes and accents (Settings → Appearance). Solid colors only.

use crate::gfx::{color, with_alpha};
use crate::services::settings;
use crate::ui::Theme;

pub struct Scheme {
    pub id: &'static str,
    pub name: &'static str,
    pub pill: u32,
    pub surface: u32,
    pub surface2: u32,
    pub hover: u32,
    pub text: u32,
    pub subtext: u32,
    pub light: bool,
    pub accent: &'static str,
}

const fn s(
    id: &'static str,
    name: &'static str,
    pill: u32,
    surface: u32,
    surface2: u32,
    hover: u32,
    text: u32,
    subtext: u32,
    light: bool,
    accent: &'static str,
) -> Scheme {
    Scheme { id, name, pill, surface, surface2, hover, text, subtext, light, accent }
}

pub const SCHEMES: &[Scheme] = &[
    s("midnight", "Midnight", 0x000000, 0x111318, 0x1A1D24, 0x262A33, 0xF4F6FA, 0x8B91A1, false, "snow"),
    s("graphite", "Graphite", 0x1B1B1D, 0x242427, 0x2D2D31, 0x38383D, 0xF2F2F4, 0x94949A, false, "blue"),
    s("slate", "Slate", 0x161A20, 0x1F242C, 0x283039, 0x333C47, 0xEEF1F5, 0x8F99A6, false, "sky"),
    s("nord", "Nord", 0x1A1F29, 0x232A36, 0x2C3442, 0x38414F, 0xECEFF4, 0x8E99AB, false, "teal"),
    s("ocean", "Ocean", 0x07141F, 0x0E1E2B, 0x152837, 0x1F3445, 0xE6F1F8, 0x86A0B3, false, "sky"),
    s("forest", "Forest", 0x0F1712, 0x17211B, 0x1F2B23, 0x29372E, 0xE9F2EC, 0x8BA295, false, "mint"),
    s("plum", "Plum", 0x170F1A, 0x211725, 0x2B1F30, 0x372A3D, 0xF4ECF6, 0xA592AB, false, "lavender"),
    s("mocha", "Mocha", 0x1C1714, 0x26201C, 0x302823, 0x3C332C, 0xF4EDE6, 0xA39589, false, "amber"),
    s("rosewood", "Rosewood", 0x1C1012, 0x27181B, 0x322024, 0x3E2A2F, 0xF7ECEE, 0xAE9196, false, "rose"),
    s("aurora", "Aurora", 0x04131A, 0x0B1E24, 0x12292F, 0x1B353B, 0xE8F6F5, 0x86A9A8, false, "mint"),
    s("nebula", "Nebula", 0x0B0718, 0x161026, 0x201833, 0x2B2241, 0xF1ECFA, 0x9C92B3, false, "lavender"),
    s("sunset", "Sunset", 0x130A12, 0x20121A, 0x2B1922, 0x38222C, 0xFAEEEB, 0xB0928F, false, "rose"),
    s("abyss", "Abyss", 0x02060F, 0x0A1220, 0x111B2C, 0x1A2639, 0xE9EEF7, 0x8995A8, false, "blue"),
    s("daylight", "Daylight", 0xFFFFFF, 0xF3F3F5, 0xE9E9EC, 0xDCDCE1, 0x1C1C1E, 0x6E6E75, true, "blue"),
    s("paper", "Paper", 0xFBF8F3, 0xF2EDE4, 0xE8E1D5, 0xDDD4C5, 0x24201A, 0x776E61, true, "orange"),
    s("frost", "Frost", 0xF6F9FC, 0xEAF0F6, 0xDFE7F0, 0xD2DCE8, 0x18212B, 0x66727F, true, "indigo"),
    s("dawn", "Dawn", 0xFFF7F0, 0xF5EDE8, 0xECE2DD, 0xE0D4CF, 0x241C1A, 0x7A6B66, true, "pink"),
];

pub const ACCENTS: &[(&str, &str, u32)] = &[
    ("orange", "Orange", 0xFF8A3D),
    ("amber", "Amber", 0xFFC233),
    ("lime", "Lime", 0xA3E635),
    ("green", "Green", 0x32D74B),
    ("mint", "Mint", 0x34D3A0),
    ("teal", "Teal", 0x3CD3E0),
    ("sky", "Sky", 0x38BDF8),
    ("blue", "Blue", 0x0A84FF),
    ("indigo", "Indigo", 0x6E6CF0),
    ("lavender", "Lavender", 0xA78BFA),
    ("purple", "Purple", 0xBF5AF2),
    ("pink", "Pink", 0xFF4F79),
    ("rose", "Rose", 0xFB7185),
    ("red", "Red", 0xFF453A),
    ("snow", "Snow", 0xF2F3F5),
    ("mono", "Mono", 0x9A9AA2),
];

pub fn scheme(id: &str) -> &'static Scheme {
    SCHEMES.iter().find(|s| s.id == id).unwrap_or(&SCHEMES[0])
}

pub fn accent(id: &str) -> u32 {
    ACCENTS.iter().find(|a| a.0 == id).map_or(0xF2F3F5, |a| a.2)
}

/// Builds the theme from Settings → Appearance. The open panel and the pill share it.
pub fn build(scheme_id: &str, accent_id: &str, glass: bool, glass_strength: f64) -> Theme {
    let sc = scheme(scheme_id);
    let acc = if accent_id.is_empty() || accent_id == "auto" { accent(sc.accent) } else { accent(accent_id) };
    // Translucent: panes become see-through, the pill stays mostly solid. Frosted: the pill is a lighter
    // tint over the blurred picture behind it (Tint sets how much), the panes lighter still.
    let k = glass_strength.clamp(0.0, 1.0) as f32;
    let frosted = glass && settings::shared().frosted;
    // Tint: lower shows more of what's behind, higher keeps text easier to read (both glass kinds).
    // Glass (live GPU blur) is clearer still: what's behind moves with it, so less tint reads as glass.
    let live = frosted && settings::shared().live_glass;
    // (Glass's own tint, dimming and rim light are in its shader, glassgpu.rs; the pill adds only a breath.)
    let pane = if live { 0.12 + 0.3 * k } else if frosted { 0.22 + 0.33 * k } else if glass { 0.42 + 0.4 * k } else { 1.0 };
    let pill = if live { 0.06 * k } else if frosted { 0.2 + 0.45 * k } else if glass { 0.5 + 0.38 * k } else { 1.0 };
    let text = color(sc.text, 1.0);
    let t = Theme {
        pill: color(sc.pill, pill),
        surface: color(sc.surface, pane),
        surface2: color(sc.surface2, pane),
        hover: with_alpha(color(sc.text, 1.0), if sc.light { 0.07 } else { 0.08 }),
        stroke: with_alpha(text, if sc.light { 0.12 } else { 0.08 }),
        track: with_alpha(text, if sc.light { 0.14 } else { 0.18 }),
        text,
        subtext: color(sc.subtext, 1.0),
        accent: color(acc, 1.0),
        on_accent: color(0xFFFFFF, 1.0),
        accent_soft: color(acc, 0.19),
        danger: color(if sc.light { 0xD7362B } else { 0xFF453A }, 1.0),
    };
    let mut t = t.with_accent(acc);
    // Glass: over a bright backdrop the glass turns light with dark text, over a dark one dark with light
    // text (RustyFiles' approach), whatever the scheme; eased, see `tone_mix`.
    if live {
        let flip = (tone_mix() - if sc.light { 1.0 } else { 0.0 }).abs();
        if flip > 0.001 {
            t = toward(&t, !sc.light, flip);
        }
    }
    // Frosted / Glass: mid greys (secondary text, idle and tab icons) sink into a busy backdrop, so they
    // sit close to the main text colour here (white on dark glass); only a touch softer.
    if frosted {
        t.subtext = crate::gfx::mix(t.subtext, t.text, 0.8);
    }
    t
}

/// `t` moved by `f` (0..1) toward a plain light (dark text) or dark (light text) palette. Glass colours keep
/// their see-through alpha; only their colour changes.
fn toward(t: &Theme, light: bool, f: f32) -> Theme {
    use crate::gfx::mix;
    let keep_a = |from: crate::gfx::Color, rgb: u32| with_alpha(mix(from, color(rgb, from.a), f), from.a);
    let lum = |c: crate::gfx::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let (pill, surface, surface2, text, subtext, ink) = if light {
        (0xFFFFFF, 0xFFFFFF, 0xF2F2F5, 0x111114, 0x5A5D66, 0x000000)
    } else {
        (0x000000, 0x1B1D21, 0x26292E, 0xF2F3F5, 0x8D929B, 0xFFFFFF)
    };
    // A white accent can't show on light glass (nor a black one on dark): it becomes the text colour.
    let lost = if light { lum(t.accent) > 0.8 } else { lum(t.accent) < 0.2 };
    let accent = if lost { mix(t.accent, color(text, 1.0), f) } else { t.accent };
    let on_accent = if lost { mix(t.on_accent, color(if light { 0xFFFFFF } else { 0x0B0E17 }, 1.0), f) } else { t.on_accent };
    Theme {
        pill: keep_a(t.pill, pill),
        surface: keep_a(t.surface, surface),
        surface2: keep_a(t.surface2, surface2),
        hover: mix(t.hover, color(ink, if light { 0.07 } else { 0.08 }), f),
        stroke: mix(t.stroke, color(ink, if light { 0.12 } else { 0.08 }), f),
        track: mix(t.track, color(ink, if light { 0.14 } else { 0.18 }), f),
        text: mix(t.text, color(text, 1.0), f),
        subtext: mix(t.subtext, color(subtext, 1.0), f),
        accent,
        on_accent,
        accent_soft: with_alpha(accent, t.accent_soft.a),
        danger: mix(t.danger, color(if light { 0xD7362B } else { 0xFF453A }, 1.0), f),
    }
}

/// Glass text tone (RustyFiles' dock/tone.rs rule): light glass with dark text once the backdrop is brighter
/// than 0.58, back to dark glass with light text below 0.46 (between the two it stays, so it never
/// flickers), eased over 300 ms. Without a measurement (Glass off or not started) the scheme decides.
struct Tone {
    light: bool,
    from: f32,
    at: Option<std::time::Instant>,
}

static TONE: std::sync::Mutex<Option<Tone>> = std::sync::Mutex::new(None);
const TO_DARK_TEXT_ABOVE: f32 = 0.58;
const TO_LIGHT_TEXT_BELOW: f32 = 0.46;
const TONE_SECS: f32 = 0.3;

fn tone_value(t: &Tone) -> f32 {
    let to = if t.light { 1.0 } else { 0.0 };
    let Some(at) = t.at else { return to };
    let k = (settings::anim_secs(at.elapsed().as_secs_f32()) / TONE_SECS).clamp(0.0, 1.0);
    let e = k * k * (3.0 - 2.0 * k);
    t.from + (to - t.from) * e
}

/// Feeds the brightness behind the glass (`None`: not known) for a scheme that is light or dark.
pub fn tone_feed(luma: Option<f32>, scheme_light: bool) {
    let mut g = TONE.lock().unwrap_or_else(|e| e.into_inner());
    let t = g.get_or_insert(Tone { light: scheme_light, from: 0.0, at: None });
    let want = match luma {
        Some(l) if l.is_finite() => {
            if t.light {
                l > TO_LIGHT_TEXT_BELOW
            } else {
                l > TO_DARK_TEXT_ABOVE
            }
        }
        _ => scheme_light,
    };
    if want != t.light {
        t.from = tone_value(t);
        t.light = want;
        t.at = Some(std::time::Instant::now());
    }
}

/// 0 = dark glass with light text, 1 = light glass with dark text.
pub fn tone_mix() -> f32 {
    let g = TONE.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().map_or_else(|| if scheme(&settings::shared().theme_scheme).light { 1.0 } else { 0.0 }, tone_value)
}

/// True while the tone is still easing (keep drawing frames).
pub fn tone_easing() -> bool {
    let g = TONE.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().is_some_and(|t| t.at.is_some_and(|at| settings::anim_secs(at.elapsed().as_secs_f32()) < TONE_SECS))
}

pub fn current() -> Theme {
    let s = settings::shared();
    build(&s.theme_scheme, &s.theme_accent, s.glass, s.glass_strength)
}
