//! n8n.io-inspired GPUI visual design system supporting Dark, Light, and System themes,
//! plus embedded crisp SVG icons loaded through GPUI's `AssetSource`.

use crate::storage::ThemeMode;
use anyhow::Result;
use gpui::{
    AnyView, App, AssetSource, Context, Hsla, IntoElement, Pixels, Render, SharedString, Svg,
    Window, WindowAppearance, div, prelude::*, px, rgba, svg,
};
use std::borrow::Cow;

// --- Semantic Accents Shared Across Themes ---
pub const STATUS_GREEN_HEX: u32 = 0x29CC7A;
pub const WARNING_AMBER_HEX: u32 = 0xF59E0B;
pub const INFO_CYAN_HEX: u32 = 0x0EA5E9;
pub const DANGER_RED_HEX: u32 = 0xEF4444;
pub const PRIVATE_PURPLE_HEX: u32 = 0xA855F7;

pub fn status_green() -> Hsla {
    rgb_hex(STATUS_GREEN_HEX)
}

pub fn warning_amber() -> Hsla {
    rgb_hex(WARNING_AMBER_HEX)
}

pub fn info_cyan() -> Hsla {
    rgb_hex(INFO_CYAN_HEX)
}

pub fn danger_red() -> Hsla {
    rgb_hex(DANGER_RED_HEX)
}

pub fn private_purple() -> Hsla {
    rgb_hex(PRIVATE_PURPLE_HEX)
}

#[inline]
pub fn rgb_hex(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

#[inline]
pub fn rgba_hex(hex: u32, alpha: f32) -> Hsla {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((hex << 8) | a).into()
}

#[inline]
pub fn hsla_alpha(color: Hsla, alpha: f32) -> Hsla {
    color.opacity(alpha.clamp(0.0, 1.0))
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub canvas_bg: Hsla,
    pub chrome_bg: Hsla,
    pub card_bg: Hsla,
    pub inactive_tab_bg: Hsla,
    pub input_bg: Hsla,
    pub hover_bg: Hsla,
    pub active_bg: Hsla,
    pub border_subtle: Hsla,
    pub grid_dot: Hsla,
    pub node_header_bg: Hsla,
    pub bookmark_pill_bg: Hsla,
    pub toggle_off_track: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub coral_primary: Hsla,
    pub brand_pink: Hsla,
    pub popup_bg: Hsla,
}

impl ThemePalette {
    pub fn for_dark(is_dark: bool) -> Self {
        if is_dark {
            Self {
                is_dark: true,
                canvas_bg: rgb_hex(0x0E0918),
                chrome_bg: rgb_hex(0x161124),
                card_bg: rgb_hex(0x1E1830),
                inactive_tab_bg: rgb_hex(0x120D1E),
                input_bg: rgb_hex(0x0E0918),
                hover_bg: rgb_hex(0x282040),
                active_bg: rgb_hex(0x322650),
                border_subtle: rgb_hex(0x31294B),
                grid_dot: rgb_hex(0x261E3E),
                node_header_bg: rgb_hex(0x181328),
                bookmark_pill_bg: rgb_hex(0x1A142A),
                toggle_off_track: rgb_hex(0x2C2642),
                text_primary: rgb_hex(0xF5F4F8),
                text_secondary: rgb_hex(0xC2BCD6),
                text_muted: rgb_hex(0x9B95B0),
                coral_primary: rgb_hex(0xFF6D5A),
                brand_pink: rgb_hex(0xEA4B71),
                popup_bg: rgba_hex(0x161124, 0.97),
            }
        } else {
            Self {
                is_dark: false,
                canvas_bg: rgb_hex(0xF7F7FA),
                chrome_bg: rgb_hex(0xFFFFFF),
                card_bg: rgb_hex(0xFFFFFF),
                inactive_tab_bg: rgb_hex(0xEFEFF5),
                input_bg: rgb_hex(0xF2F2F7),
                hover_bg: rgb_hex(0xEAE8F3),
                active_bg: rgb_hex(0xE1DDEE),
                border_subtle: rgb_hex(0xDCDCE6),
                grid_dot: rgb_hex(0xD4D3E0),
                node_header_bg: rgb_hex(0xF3F2F8),
                bookmark_pill_bg: rgb_hex(0xF4F3F9),
                toggle_off_track: rgb_hex(0xCECBDE),
                text_primary: rgb_hex(0x181622),
                text_secondary: rgb_hex(0x3E3A52),
                text_muted: rgb_hex(0x6E6985),
                coral_primary: rgb_hex(0xFF5A43),
                brand_pink: rgb_hex(0xE03B65),
                popup_bg: rgba_hex(0xFFFFFF, 0.98),
            }
        }
    }
}

pub fn parse_hex_color(hex: &str, fallback: Hsla) -> Hsla {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let Ok(val) = u32::from_str_radix(s, 16) {
            return rgb_hex(val);
        }
    }
    fallback
}

#[cfg(all(test, windows))]
pub fn windows_system_is_dark() -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
    };
    if status == ERROR_SUCCESS {
        value == 0
    } else {
        true
    }
}

#[cfg(all(test, not(windows)))]
pub fn windows_system_is_dark() -> bool {
    true
}

pub fn resolve_is_dark(mode: ThemeMode, window: &Window) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => true,
            WindowAppearance::Light | WindowAppearance::VibrantLight => false,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarIcon {
    Back,
    Forward,
    Reload,
    Stop,
    Home,
    Private,
    Zap,
    Find,
    OpenFolder,
    Print,
    DevTools,
    Canvas,
    Shield,
    Bookmark,
    History,
    Downloads,
    Extensions,
    Passwords,
    MemoryChip,
    Settings,
    TabGroup,
    Plus,
    Close,
    Star,
    StarFilled,
    Lock,
    Globe,
    ChevronDown,
    ChevronUp,
    Mute,
    Pin,
    CloudSync,
}

impl ToolbarIcon {
    pub fn asset_path(self) -> &'static str {
        match self {
            Self::Back => "icons/back.svg",
            Self::Forward => "icons/forward.svg",
            Self::Reload => "icons/reload.svg",
            Self::Stop => "icons/stop.svg",
            Self::Home => "icons/home.svg",
            Self::Private => "icons/private.svg",
            Self::Zap => "icons/zap.svg",
            Self::Find => "icons/find.svg",
            Self::OpenFolder => "icons/folder.svg",
            Self::Print => "icons/print.svg",
            Self::DevTools => "icons/devtools.svg",
            Self::Canvas => "icons/canvas.svg",
            Self::Shield => "icons/shield.svg",
            Self::Bookmark => "icons/bookmark.svg",
            Self::History => "icons/history.svg",
            Self::Downloads => "icons/downloads.svg",
            Self::Extensions => "icons/extensions.svg",
            Self::Passwords => "icons/passwords.svg",
            Self::MemoryChip => "icons/memory.svg",
            Self::Settings => "icons/settings.svg",
            Self::TabGroup => "icons/tab_group.svg",
            Self::Plus => "icons/plus.svg",
            Self::Close => "icons/close.svg",
            Self::Star => "icons/star.svg",
            Self::StarFilled => "icons/star_filled.svg",
            Self::Lock => "icons/lock.svg",
            Self::Globe => "icons/globe.svg",
            Self::ChevronDown => "icons/chevron_down.svg",
            Self::ChevronUp => "icons/chevron_up.svg",
            Self::Mute => "icons/mute.svg",
            Self::Pin => "icons/pin.svg",
            Self::CloudSync => "icons/cloud_sync.svg",
        }
    }
}

/// Embedded crisp Lucide-style SVG icon registry served directly to GPUI's `svg()` element.
pub struct EmbeddedAssets;

impl EmbeddedAssets {
    fn svg_bytes(path: &str) -> Option<&'static [u8]> {
        let s: &'static str = match path {
            "icons/back.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><path d="M12 19l-7-7 7-7"/></svg>"##,
            "icons/forward.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M12 5l7 7-7 7"/></svg>"##,
            "icons/reload.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/></svg>"##,
            "icons/stop.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M18 6L6 18"/><path d="M6 6l12 12"/></svg>"##,
            "icons/home.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 10.5L12 3l9 7.5"/><path d="M5 9.5V20a1 1 0 0 0 1 1h4v-6h4v6h4a1 1 0 0 0 1-1V9.5"/></svg>"##,
            "icons/private.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 11h18"/><path d="M5 11l2-6h10l2 6"/><circle cx="8" cy="16.5" r="2.8"/><circle cx="16" cy="16.5" r="2.8"/><path d="M10.8 16.5h2.4"/></svg>"##,
            "icons/zap.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>"##,
            "icons/find.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="M21 21l-4.35-4.35"/></svg>"##,
            "icons/folder.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/></svg>"##,
            "icons/print.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 9V3h12v6"/><path d="M6 18H4a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-2"/><rect x="6" y="14" width="12" height="7" rx="1"/></svg>"##,
            "icons/devtools.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="8 6 2 12 8 18"/><polyline points="16 6 22 12 16 18"/><line x1="14" y1="4" x2="10" y2="20"/></svg>"##,
            "icons/canvas.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="6" height="6" rx="1.5"/><rect x="15" y="14" width="6" height="6" rx="1.5"/><rect x="15" y="4" width="6" height="6" rx="1.5"/><path d="M9 7h6"/><path d="M6 10v5a2 2 0 0 0 2 2h7"/></svg>"##,
            "icons/shield.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2l8 4v6c0 5.25-3.4 9.74-8 11-4.6-1.26-8-5.75-8-11V6l8-4z"/><path d="M9 12l2 2 4-4"/></svg>"##,
            "icons/bookmark.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3h12a1 1 0 0 1 1 1v17l-7-4-7 4V4a1 1 0 0 1 1-1z"/></svg>"##,
            "icons/history.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l3.5 2"/></svg>"##,
            "icons/downloads.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M5 20h14"/></svg>"##,
            "icons/extensions.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.439 7.85c-.049.322.059.648.289.878l1.568 1.568c.47.47.706 1.087.706 1.704s-.235 1.233-.706 1.704l-1.611 1.611a.98.98 0 0 1-.837.276c-.47-.07-.802-.48-.968-.925a2.501 2.501 0 1 0-3.214 3.214c.446.166.855.497.925.968a.979.979 0 0 1-.276.837l-1.61 1.61a2.404 2.404 0 0 1-1.705.707 2.402 2.402 0 0 1-1.704-.706l-1.568-1.568a1.026 1.026 0 0 0-.877-.29c-.493.074-.84.504-1.02.968a2.5 2.5 0 1 1-3.237-3.237c.464-.18.894-.527.967-1.02a1.026 1.026 0 0 0-.289-.877l-1.568-1.568A2.402 2.402 0 0 1 1.998 12c0-.617.236-1.234.706-1.704L4.23 8.77c.24-.24.581-.353.917-.303.515.077.877.528 1.073 1.01a2.5 2.5 0 1 0 3.259-3.259c-.482-.196-.933-.558-1.01-1.073-.05-.336.062-.676.303-.917l1.525-1.525A2.402 2.402 0 0 1 12 2c.617 0 1.234.236 1.704.706l1.568 1.568c.23.23.556.338.877.29.493-.074.84-.504 1.02-.968a2.5 2.5 0 1 1 3.237 3.237c-.464.18-.894.527-.967 1.02Z"/></svg>"##,
            "icons/passwords.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="7.5" cy="15.5" r="4.5"/><path d="M21 2l-9.6 9.6"/><path d="M15.5 7.5l3 3L22 7l-3-3"/></svg>"##,
            "icons/memory.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/><rect x="9.5" y="9.5" width="5" height="5" rx="0.5"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/></svg>"##,
            "icons/settings.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##,
            "icons/tab_group.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="13" height="10" rx="2"/><path d="M8 14v4a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-7a2 2 0 0 0-2-2h-3"/></svg>"##,
            "icons/plus.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M12 5v14"/><path d="M5 12h14"/></svg>"##,
            "icons/close.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round"><path d="M18 6L6 18"/><path d="M6 6l12 12"/></svg>"##,
            "icons/star.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"##,
            "icons/star_filled.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"##,
            "icons/lock.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>"##,
            "icons/globe.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a14 14 0 0 1 0 18 14 14 0 0 1 0-18"/></svg>"##,
            "icons/chevron_down.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"##,
            "icons/chevron_up.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"/></svg>"##,
            "icons/mute.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/></svg>"##,
            "icons/pin.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 1 1 0 0 0 1-1V4a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v1a1 1 0 0 0 1 1 1 1 0 0 1 1 1z"/></svg>"##,
            "icons/cloud_sync.svg" => r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/><path d="M12 12v6"/><path d="m9.5 14.5 2.5-2.5 2.5 2.5"/></svg>"##,
            other => {
                if let Some(spec) = TAB_GROUP_ICONS.iter().find(|i| i.asset_path == other) {
                    spec.svg
                } else {
                    return None;
                }
            }
        };
        Some(s.as_bytes())
    }
}

pub struct TabGroupIconSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub asset_path: &'static str,
    pub svg: &'static str,
}

pub const DEFAULT_TAB_GROUP_ICON: &str = "folder";

/// 24 crisp Hi.Icons-style Bold 24x24 rounded-corner filled vector icons for Tab Groups.
pub const TAB_GROUP_ICONS: &[TabGroupIconSpec] = &[
    TabGroupIconSpec {
        key: "folder",
        label: "Folder",
        asset_path: "icons/grp_folder.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M2 6.5A2.5 2.5 0 0 1 4.5 4h4.17a2.5 2.5 0 0 1 1.77.73L11.7 6h7.8A2.5 2.5 0 0 1 22 8.5v9a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 2 17.5v-11Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "home",
        label: "Home",
        asset_path: "icons/grp_home.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M11.12 2.47a1.5 1.5 0 0 1 1.76 0l8 5.8A1.5 1.5 0 0 1 21.5 9.5V19a2.5 2.5 0 0 1-2.5 2.5h-4a1 1 0 0 1-1-1v-4.5a2 2 0 1 0-4 0v4.5a1 1 0 0 1-1 1H5A2.5 2.5 0 0 1 2.5 19V9.5a1.5 1.5 0 0 1 .62-1.23l8-5.8Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "globe",
        label: "Web",
        asset_path: "icons/grp_globe.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a13.5 13.5 0 0 1 0 18 13.5 13.5 0 0 1 0-18"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "code",
        label: "Code",
        asset_path: "icons/grp_code.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="8 6 2 12 8 18"/><polyline points="16 6 22 12 16 18"/><line x1="14" y1="4" x2="10" y2="20"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "video",
        label: "Video",
        asset_path: "icons/grp_video.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="2" y="5.5" width="14" height="13" rx="3"/><path d="M17.5 10.2l3.4-2.1A1 1 0 0 1 22.5 9v6a1 1 0 0 1-1.6.85l-3.4-2.05V10.2Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "music",
        label: "Music",
        asset_path: "icons/grp_music.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M19 3.2a1.2 1.2 0 0 1 1.5 1.16V16.5a3.5 3.5 0 1 1-2-3.16V7.7l-8 1.9V18.5a3.5 3.5 0 1 1-2-3.16V6.6a1.5 1.5 0 0 1 1.15-1.46L19 3.2Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "mic",
        label: "Audio",
        asset_path: "icons/grp_mic.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="8.5" y="2.5" width="7" height="11.5" rx="3.5"/><path d="M5.5 11.5a1 1 0 1 0-2 0A8.5 8.5 0 0 0 11 19.94V21.5a1 1 0 1 0 2 0v-1.56A8.5 8.5 0 0 0 20.5 11.5a1 1 0 1 0-2 0 6.5 6.5 0 0 1-13 0Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "work",
        label: "Work",
        asset_path: "icons/grp_work.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M9 3.5A2.5 2.5 0 0 0 6.5 6v1H4.5A2.5 2.5 0 0 0 2 9.5v9A2.5 2.5 0 0 0 4.5 21h15a2.5 2.5 0 0 0 2.5-2.5v-9A2.5 2.5 0 0 0 19.5 7h-2V6A2.5 2.5 0 0 0 15 3.5H9ZM8.5 6a.5.5 0 0 1 .5-.5h6a.5.5 0 0 1 .5.5v1h-7V6Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "star",
        label: "Star",
        asset_path: "icons/grp_star.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M10.79 3.1a1.35 1.35 0 0 1 2.42 0l2.14 4.35 4.8.7a1.35 1.35 0 0 1 .75 2.3l-3.48 3.38.82 4.78a1.35 1.35 0 0 1-1.96 1.42L12 17.78l-4.28 2.25a1.35 1.35 0 0 1-1.96-1.42l.82-4.78-3.48-3.38a1.35 1.35 0 0 1 .75-2.3l4.8-.7 2.14-4.35Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "heart",
        label: "Heart",
        asset_path: "icons/grp_heart.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "bookmark",
        label: "Bookmark",
        asset_path: "icons/grp_bookmark.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M6.5 3A2.5 2.5 0 0 0 4 5.5v15.16a1 1 0 0 0 1.54.84L12 17.3l6.46 4.2a1 1 0 0 0 1.54-.84V5.5A2.5 2.5 0 0 0 17.5 3h-11Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "flame",
        label: "Flame",
        asset_path: "icons/grp_flame.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12.9 2.3a.8.8 0 0 0-1.33.4c-.64 2.75-2.05 4.46-3.7 6.32C6.14 10.97 5 12.68 5 15.2 5 19.07 8.13 22 12 22s7-2.93 7-6.8c0-3.28-1.95-6.12-4.3-8.22a.8.8 0 0 0-1.31.42c-.23 1.17-.75 2.13-1.49 2.75.44-2.28.5-5.32 1-7.85Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "bolt",
        label: "Bolt",
        asset_path: "icons/grp_bolt.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M13.5 2.2a.9.9 0 0 0-1.63-.37L4.3 12.1a1 1 0 0 0 .8 1.6h5.7l-1.3 8.1a.9.9 0 0 0 1.63.65l8.57-10.6a1 1 0 0 0-.78-1.62h-5.65l.23-8.03Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "cart",
        label: "Shop",
        asset_path: "icons/grp_cart.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M3 3.5a1 1 0 0 0 0 2h1.6l2.15 9.12A2.5 2.5 0 0 0 9.18 16.5h8.9a2.5 2.5 0 0 0 2.43-1.9l1.36-5.6A1.5 1.5 0 0 0 20.4 7.2H7.06l-.5-2.1A2 2 0 0 0 4.6 3.5H3Z"/><circle cx="9.5" cy="20" r="1.8"/><circle cx="17.5" cy="20" r="1.8"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "book",
        label: "Study",
        asset_path: "icons/grp_book.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M3.5 4A1.5 1.5 0 0 0 2 5.5v12A1.5 1.5 0 0 0 3.5 19H9a3 3 0 0 1 2.25 1.02V6.1A4 4 0 0 0 8.5 4h-5ZM20.5 4h-5a4 4 0 0 0-2.75 2.1v13.92A3 3 0 0 1 15 19h5.5a1.5 1.5 0 0 0 1.5-1.5v-12A1.5 1.5 0 0 0 20.5 4Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "cloud",
        label: "Cloud",
        asset_path: "icons/grp_cloud.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7.5 19.5h10a4.5 4.5 0 0 0 .82-8.93A6.5 6.5 0 0 0 5.66 9.2 5 5 0 0 0 7.5 19.5Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "send",
        label: "Social",
        asset_path: "icons/grp_send.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M21.43 2.57a1.2 1.2 0 0 0-1.26-.28L2.9 9.12a1.15 1.15 0 0 0 .06 2.17l6.73 2.25 2.25 6.73a1.15 1.15 0 0 0 2.17.06l6.83-17.27a1.2 1.2 0 0 0-.51-1.49Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "chat",
        label: "Chat",
        asset_path: "icons/grp_chat.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M4.5 3.5h15A2.5 2.5 0 0 1 22 6v9.5a2.5 2.5 0 0 1-2.5 2.5H9.4l-4.2 3.15A1 1 0 0 1 3.6 20.35V18A2.5 2.5 0 0 1 2 15.65V6a2.5 2.5 0 0 1 2.5-2.5Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "bell",
        label: "Alerts",
        asset_path: "icons/grp_bell.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5a6.5 6.5 0 0 0-6.5 6.5v3.6l-1.56 2.6A1.2 1.2 0 0 0 4.97 17h14.06a1.2 1.2 0 0 0 1.03-1.8L18.5 12.6V9A6.5 6.5 0 0 0 12 2.5ZM9.2 18.5a2.8 2.8 0 0 0 5.6 0H9.2Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "calendar",
        label: "Plan",
        asset_path: "icons/grp_calendar.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7.5 2.5a1 1 0 0 1 1 1V5h7V3.5a1 1 0 1 1 2 0V5h1.5A2.5 2.5 0 0 1 21.5 7.5V9h-19V7.5A2.5 2.5 0 0 1 5 5h1.5V3.5a1 1 0 0 1 1-1ZM2.5 10.5h19V19a2.5 2.5 0 0 1-2.5 2.5H5A2.5 2.5 0 0 1 2.5 19v-8.5Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "camera",
        label: "Media",
        asset_path: "icons/grp_camera.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M9.17 4a2 2 0 0 0-1.66.89L6.4 6.5H4.5A2.5 2.5 0 0 0 2 9v9a2.5 2.5 0 0 0 2.5 2.5h15A2.5 2.5 0 0 0 22 18V9a2.5 2.5 0 0 0-2.5-2.5h-1.9l-1.11-1.61A2 2 0 0 0 14.83 4H9.17ZM12 9.5a4 4 0 1 1 0 8 4 4 0 0 1 0-8Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "lock",
        label: "Private",
        asset_path: "icons/grp_lock.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7 10V7.5a5 5 0 0 1 10 0V10h1a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 18 22H6a2.5 2.5 0 0 1-2.5-2.5v-7A2.5 2.5 0 0 1 6 10h1Zm2 0h6V7.5a3 3 0 0 0-6 0V10Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "trophy",
        label: "Gaming",
        asset_path: "icons/grp_trophy.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M6 3.5h12a1 1 0 0 1 1 1V6h2a1 1 0 0 1 1 1v2a4 4 0 0 1-3.5 3.97A6.5 6.5 0 0 1 13 16.4V19h3.5a1 1 0 1 1 0 2h-9a1 1 0 1 1 0-2H11v-2.6a6.5 6.5 0 0 1-5.5-3.43A4 4 0 0 1 2 9V7a1 1 0 0 1 1-1h2V4.5a1 1 0 0 1 1-1ZM4 8v1a2 2 0 0 0 1 1.73V8H4Zm15 0v2.73A2 2 0 0 0 20 9V8h-1Z"/></svg>"##,
    },
    TabGroupIconSpec {
        key: "shield",
        label: "Shield",
        asset_path: "icons/grp_shield.svg",
        svg: r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M11.34 2.25a1.5 1.5 0 0 1 1.32 0l7.5 3.6A1.5 1.5 0 0 1 21 7.2v4.9c0 5.18-3.36 9.57-8.46 11.27a1.7 1.7 0 0 1-1.08 0C6.36 21.67 3 17.28 3 12.1V7.2a1.5 1.5 0 0 1 .84-1.35l7.5-3.6Z"/></svg>"##,
    },
];

pub fn find_tab_group_icon(key: &str) -> &'static TabGroupIconSpec {
    let k = key.trim().to_ascii_lowercase();
    TAB_GROUP_ICONS
        .iter()
        .find(|i| i.key == k)
        .unwrap_or(&TAB_GROUP_ICONS[0])
}

/// Renders a crisp Tab Group SVG icon tinted with `color`.
pub fn group_icon_svg(icon_key: &str, sz: Pixels, color: Hsla) -> Svg {
    let spec = find_tab_group_icon(icon_key);
    svg().path(spec.asset_path).size(sz).text_color(color)
}

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::svg_bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Renders a crisp Lucide-style SVG toolbar/sidebar icon tinted with `color`.
pub fn icon_svg(icon: ToolbarIcon, sz: Pixels, color: Hsla) -> Svg {
    svg().path(icon.asset_path()).size(sz).text_color(color)
}

struct SimpleTooltip {
    text: SharedString,
    is_dark: bool,
}

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = ThemePalette::for_dark(self.is_dark);
        div()
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(7.0))
            .bg(palette.popup_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .shadow_md()
            .text_size(px(11.5))
            .text_color(palette.text_primary)
            .child(self.text.clone())
    }
}

pub fn simple_tooltip(text: impl Into<SharedString>, is_dark: bool, cx: &mut App) -> AnyView {
    let text = text.into();
    cx.new(|_| SimpleTooltip { text, is_dark }).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_light_and_dark_distinguish_surfaces_and_text() {
        let dark = ThemePalette::for_dark(true);
        let light = ThemePalette::for_dark(false);
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert!(light.chrome_bg.l > dark.chrome_bg.l);
        assert!(dark.text_primary.l > light.text_primary.l);
        assert_ne!(dark.canvas_bg, light.canvas_bg);
    }

    #[test]
    fn windows_system_theme_query_executes_cleanly() {
        let _ = windows_system_is_dark();
    }

    #[test]
    fn embedded_svg_icons_all_resolve() {
        let icons = [
            ToolbarIcon::Back,
            ToolbarIcon::Forward,
            ToolbarIcon::Reload,
            ToolbarIcon::Stop,
            ToolbarIcon::Home,
            ToolbarIcon::Private,
            ToolbarIcon::Zap,
            ToolbarIcon::Find,
            ToolbarIcon::OpenFolder,
            ToolbarIcon::Print,
            ToolbarIcon::DevTools,
            ToolbarIcon::Canvas,
            ToolbarIcon::Shield,
            ToolbarIcon::Bookmark,
            ToolbarIcon::History,
            ToolbarIcon::Downloads,
            ToolbarIcon::Extensions,
            ToolbarIcon::Passwords,
            ToolbarIcon::MemoryChip,
            ToolbarIcon::Settings,
            ToolbarIcon::TabGroup,
            ToolbarIcon::Plus,
            ToolbarIcon::Close,
            ToolbarIcon::Star,
            ToolbarIcon::StarFilled,
            ToolbarIcon::Lock,
            ToolbarIcon::Globe,
            ToolbarIcon::ChevronDown,
            ToolbarIcon::ChevronUp,
            ToolbarIcon::Mute,
            ToolbarIcon::Pin,
            ToolbarIcon::CloudSync,
        ];
        for icon in icons {
            let bytes = EmbeddedAssets
                .load(icon.asset_path())
                .unwrap()
                .expect("embedded svg should exist");
            assert!(bytes.starts_with(b"<svg"));
        }
        for spec in TAB_GROUP_ICONS {
            let bytes = EmbeddedAssets
                .load(spec.asset_path)
                .unwrap()
                .expect("tab group icon svg should exist");
            assert!(bytes.starts_with(b"<svg"));
            assert_eq!(find_tab_group_icon(spec.key).key, spec.key);
        }
        assert_eq!(find_tab_group_icon("unknown").key, DEFAULT_TAB_GROUP_ICON);
    }
}
