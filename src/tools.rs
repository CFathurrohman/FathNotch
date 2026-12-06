//! The tools (tabs): id, title, tab icon and the height their content wants.

pub struct Tool {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub height: f32,
}

/// Content width of the open panel (DIP, before "Panel size" scaling).
pub const CONTENT_W: f32 = 720.0;

/// Every tab is the same height, so switching tabs never makes the panel jump (Hardware scrolls inside it).
pub const TAB_H: f32 = 245.0;

pub const TOOLS: &[Tool] = &[
    Tool { id: "home", title: "", icon: "Grid", height: TAB_H },
    Tool { id: "control", title: "Control", icon: "Adjust", height: TAB_H },
    Tool { id: "shelf", title: "Shelf", icon: "ArchiveBox", height: TAB_H },
    Tool { id: "phone", title: "Phone", icon: "DevicePhone", height: TAB_H },
    Tool { id: "clipboard", title: "Clipboard", icon: "ClipboardList", height: TAB_H },
    Tool { id: "teleprompter", title: "Teleprompter", icon: "Teleprompter", height: TAB_H },
    Tool { id: "shortcuts", title: "Shortcuts", icon: "Stack", height: TAB_H },
    Tool { id: "nowplaying", title: "Now Playing", icon: "MusicNote", height: TAB_H },
    Tool { id: "note", title: "Quick Note", icon: "BookOpen", height: TAB_H },
    Tool { id: "todos", title: "To-Dos", icon: "ListBullet", height: TAB_H },
    Tool { id: "timer", title: "Timers", icon: "Clock", height: TAB_H },
    Tool { id: "calendar", title: "Calendar", icon: "CalendarDays", height: TAB_H },
    Tool { id: "prayer", title: "Prayer", icon: "Moon", height: TAB_H },
    Tool { id: "notifications", title: "Notifications", icon: "Bell", height: TAB_H },
    Tool { id: "weather", title: "Weather", icon: "Cloud", height: TAB_H },
    Tool { id: "system", title: "Hardware", icon: "Cpu", height: TAB_H },
    Tool { id: "emoji", title: "Emoji", icon: "FaceSmile", height: TAB_H },
];

/// Settings opens taller than the tools, without a tab bar (as the C# app).
pub const SETTINGS_H: f32 = 438.0;
pub const SETTINGS: Tool = Tool { id: "settings", title: "Settings", icon: "Gear", height: SETTINGS_H };

/// Tallest a resizable tool may get (content DIP).
pub const MAX_H: f32 = 340.0;
pub const MIN_H: f32 = 160.0;

/// Tools whose height the user drags (saved in settings, as the C# app did).
pub fn resizable(id: &str) -> bool {
    // None any more: every tab shares TAB_H (they used to be dragged to different heights).
    let _ = id;
    false
}

/// Content height of tool `id` (TAB_H for every tab; Settings is taller).
pub fn height(id: &str) -> f32 {
    find(id).height
}

pub fn set_height(id: &str, h: f32, save: bool) {
    let h = h.clamp(MIN_H, MAX_H).round() as f64;
    let f = |s: &mut crate::services::settings::Settings| match id {
        "note" => s.note_height = h,
        "notifications" => s.notifications_height = h,
        "phone" => s.phone_height = h,
        "teleprompter" => s.prompter_height = h,
        _ => {}
    };
    if save {
        crate::services::settings::update(f);
    } else {
        crate::services::settings::update_quiet(f);
    }
}

pub fn find(id: &str) -> &'static Tool {
    TOOLS.iter().find(|t| t.id == id).unwrap_or(if id == "settings" { &SETTINGS } else { &TOOLS[0] })
}

/// Tools in the user's order (Settings → Tabs), hidden ones left out.
pub fn ordered(order: &[String], hidden: &[String]) -> Vec<&'static Tool> {
    let mut out: Vec<&'static Tool> = order.iter().filter_map(|id| TOOLS.iter().find(|t| t.id == id)).collect();
    for t in TOOLS {
        if !out.iter().any(|o| o.id == t.id) {
            out.push(t);
        }
    }
    out.retain(|t| !hidden.iter().any(|h| h == t.id));
    if out.is_empty() {
        out.push(&TOOLS[0]);
    }
    out
}
