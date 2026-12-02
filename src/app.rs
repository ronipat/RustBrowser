//! RustBrowser main application state, native GPUI UI chrome, Side Panels, Command Palette,
//! tab lifecycle, Memory Saver, Light/Dark/System themes, and WebView2 event loop integration.

use crate::canvas::{self, CanvasAction, WorkflowCanvasState};
use crate::drive_sync::{self, DriveSyncOutcome, TabRestoreStrategy};
use crate::extensions::{ExtensionManager, InstalledExtension};
use crate::shields::{FilterUpdateReport, ShieldsEngine, extract_host};
use crate::storage::{
    Bookmark, BrowserSettings, CanvasNodeData, CustomFilterRule, DEFAULT_DRIVE_FOLDER_NAME,
    DEFAULT_HOME_URL, Database, DownloadEntry, DownloadStatus, DriveSyncMode, HistoryEntry,
    PasswordEntry, SearchEngine, SessionTabRecord, TabSyncSnapshot, ThemeMode,
};
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::{
    self, ThemePalette, ToolbarIcon, danger_red, hsla_alpha, icon_svg, info_cyan, private_purple,
    rgb_hex, simple_tooltip, status_green, warning_amber,
};
use crate::webview_bridge::{
    BrowserEvent, ExtensionPopupWindow, PopupAlign, PopupContent, SharedWebViewEnv,
    TabGroupMenuSnapshot, TabWebView, WebViewFactory, Win32ParentHandle, alloc_tab_id,
    cancel_download_operation, finalize_accel_probe, pause_download_operation,
    resume_download_operation, shell_open_file, shell_reveal_in_folder,
    take_pending_attached_tabs_for_window,
};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, DragMoveEvent, Entity,
    FocusHandle, Focusable, FontWeight, Hsla, IntoElement, KeyBinding, MouseButton, MouseUpEvent,
    Pixels, Point, Render, RenderImage, ScrollHandle, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, actions, canvas, div, img, point, prelude::*, px, relative, size,
};
use serde::Deserialize;
use smallvec::smallvec;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use url::Url;

pub const NEWTAB_URL: &str = "rust://newtab";
const EXT_STACK_MENU_ID: &str = "__ext_stack_menu__";
const DOWNLOADS_FLYOUT_ID: &str = "__downloads_flyout__";
const TAB_GROUP_COLORS: [&str; 9] = [
    "#EA4B71", "#3B82F6", "#10B981", "#F59E0B", "#A855F7", "#06B6D4", "#F97316", "#64748B",
    "#FFFFFF",
];

fn is_light_hex_color(hex: &str) -> bool {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return false;
    }
    let Ok(v) = u32::from_str_radix(h, 16) else {
        return false;
    };
    let r = ((v >> 16) & 0xFF) as f32;
    let g = ((v >> 8) & 0xFF) as f32;
    let b = (v & 0xFF) as f32;
    (0.299 * r + 0.587 * g + 0.114 * b) >= 180.0
}

fn tab_indicator_color(
    is_active: bool,
    incognito: bool,
    loading: bool,
    discarded: bool,
    sleeping: bool,
    palette: &ThemePalette,
) -> Hsla {
    if is_active {
        if incognito {
            private_purple()
        } else if loading {
            palette.coral_primary
        } else {
            status_green()
        }
    } else if incognito {
        hsla_alpha(private_purple(), 0.52)
    } else if loading {
        hsla_alpha(palette.coral_primary, 0.85)
    } else if discarded {
        hsla_alpha(palette.text_muted, 0.28)
    } else if sleeping {
        warning_amber()
    } else {
        hsla_alpha(palette.text_muted, if palette.is_dark { 0.44 } else { 0.48 })
    }
}

fn tab_dropdown_led_color(
    is_active: bool,
    incognito: bool,
    loading: bool,
    discarded: bool,
    sleeping: bool,
    is_dark: bool,
) -> &'static str {
    if is_active {
        if incognito {
            "#A855F7"
        } else if loading {
            "#FF6D5A"
        } else {
            "#29CC7A"
        }
    } else if incognito {
        "rgba(168, 85, 247, 0.52)"
    } else if loading {
        "#FF6D5A"
    } else if discarded {
        if is_dark {
            "rgba(155, 149, 176, 0.28)"
        } else {
            "rgba(110, 105, 133, 0.28)"
        }
    } else if sleeping {
        "#F59E0B"
    } else if is_dark {
        "rgba(155, 149, 176, 0.44)"
    } else {
        "rgba(110, 105, 133, 0.48)"
    }
}

actions!(
    rust_browser,
    [
        NewTab,
        NewWindow,
        NewPrivateTab,
        CloseTab,
        ReopenClosedTab,
        FocusOmnibox,
        ToggleBookmark,
        ToggleBookmarksBar,
        ToggleHistory,
        ToggleDownloads,
        ToggleFind,
        TogglePalette,
        ReloadTab,
        OpenDevTools,
        PrintPage,
        OpenLocalFile,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        MoveTabLeft,
        MoveTabRight,
        DismissOverlay,
    ]
);

pub fn bind_browser_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-t", NewTab, Some("RustBrowser")),
        KeyBinding::new("ctrl-n", NewWindow, Some("RustBrowser")),
        KeyBinding::new("ctrl-shift-n", NewPrivateTab, Some("RustBrowser")),
        KeyBinding::new("ctrl-w", CloseTab, Some("RustBrowser")),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, Some("RustBrowser")),
        KeyBinding::new("ctrl-l", FocusOmnibox, Some("RustBrowser")),
        KeyBinding::new("ctrl-d", ToggleBookmark, Some("RustBrowser")),
        KeyBinding::new("ctrl-shift-b", ToggleBookmarksBar, Some("RustBrowser")),
        KeyBinding::new("ctrl-h", ToggleHistory, Some("RustBrowser")),
        KeyBinding::new("ctrl-j", ToggleDownloads, Some("RustBrowser")),
        KeyBinding::new("ctrl-f", ToggleFind, Some("RustBrowser")),
        KeyBinding::new("ctrl-k", TogglePalette, Some("RustBrowser")),
        KeyBinding::new("ctrl-r", ReloadTab, Some("RustBrowser")),
        KeyBinding::new("f5", ReloadTab, Some("RustBrowser")),
        KeyBinding::new("f12", OpenDevTools, Some("RustBrowser")),
        KeyBinding::new("ctrl-p", PrintPage, Some("RustBrowser")),
        KeyBinding::new("ctrl-o", OpenLocalFile, Some("RustBrowser")),
        KeyBinding::new("ctrl-=", ZoomIn, Some("RustBrowser")),
        KeyBinding::new("ctrl-+", ZoomIn, Some("RustBrowser")),
        KeyBinding::new("ctrl--", ZoomOut, Some("RustBrowser")),
        KeyBinding::new("ctrl-0", ZoomReset, Some("RustBrowser")),
        KeyBinding::new("ctrl-shift-pageup", MoveTabLeft, Some("RustBrowser")),
        KeyBinding::new("ctrl-shift-pagedown", MoveTabRight, Some("RustBrowser")),
        KeyBinding::new("escape", DismissOverlay, Some("RustBrowser")),
    ]);
}

#[derive(Debug, Clone)]
struct LiveDownloadState {
    download_id: u64,
    db_id: Option<i64>,
    #[allow(dead_code)]
    tab_id: u64,
    filename: String,
    path: String,
    bytes_received: u64,
    total_bytes: Option<u64>,
    started_at: Instant,
    last_sample_at: Instant,
    last_sample_bytes: u64,
    speed_bps: f64,
    paused: bool,
    can_resume: bool,
    accelerated_streams: Option<u8>,
}

impl LiveDownloadState {
    fn progress_fraction(&self) -> Option<f32> {
        let total = self.total_bytes.filter(|&t| t > 0)?;
        Some((self.bytes_received as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    fn summary_line(&self) -> String {
        let recv = format_bytes(self.bytes_received);
        if self.paused {
            if let Some(total) = self.total_bytes.filter(|&t| t > 0) {
                let pct = ((self.bytes_received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                return format!("Paused • {recv} / {} ({pct:.0}%)", format_bytes(total));
            }
            return format!("Paused • {recv}");
        }
        let mut parts = Vec::new();
        if let Some(total) = self.total_bytes.filter(|&t| t > 0) {
            let pct = ((self.bytes_received as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
            parts.push(format!("{recv} / {} ({pct:.0}%)", format_bytes(total)));
        } else {
            parts.push(format!("{recv} downloaded"));
        }
        if self.speed_bps >= 1.0 {
            parts.push(format_speed(self.speed_bps));
            if let Some(total) = self.total_bytes.filter(|&t| t > self.bytes_received) {
                if let Some(eta) = format_eta(total - self.bytes_received, self.speed_bps) {
                    parts.push(eta);
                }
            }
        }
        parts.join(" • ")
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

fn format_speed(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return "0 B/s".to_string();
    }
    format!("{}/s", format_bytes(bps.round() as u64))
}

fn format_eta(remaining_bytes: u64, speed_bps: f64) -> Option<String> {
    if !speed_bps.is_finite() || speed_bps < 1.0 {
        return None;
    }
    let secs = (remaining_bytes as f64 / speed_bps).ceil() as u64;
    if secs < 60 {
        Some(format!("{secs}s left"))
    } else if secs < 3600 {
        Some(format!("{}m {:02}s left", secs / 60, secs % 60))
    } else {
        Some(format!("{}h {:02}m left", secs / 3600, (secs % 3600) / 60))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabGroup {
    pub id: u64,
    pub name: String,
    pub color_hex: String,
    pub icon: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TabStripEntry {
    Tab(u64),
    Group(u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveTabDrag {
    entry: TabStripEntry,
    start_pos: Point<Pixels>,
    did_reorder: bool,
    hover_target_group: Option<u64>,
    hover_target_tab: Option<u64>,
}

#[derive(Debug, Clone)]
struct DraggedTabStripItem {
    entry: TabStripEntry,
    label: String,
    accent_color: Hsla,
    width: f32,
    is_pinned: bool,
    member_count: Option<usize>,
    group_icon: Option<String>,
    is_dark: bool,
    card_bg: Hsla,
    text_primary: Hsla,
}

struct DraggedTabGhost {
    item: DraggedTabStripItem,
}

impl Render for DraggedTabGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let item = &self.item;
        let light_on_light = !item.is_dark && item.accent_color.l > 0.85;
        let border_col = if light_on_light {
            rgb_hex(0x64748B)
        } else {
            item.accent_color
        };
        let leading: AnyElement = if let Some(icon_key) = &item.group_icon {
            if light_on_light {
                div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(5.0))
                    .bg(rgb_hex(0x334155))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(theme::group_icon_svg(icon_key, px(11.5), gpui::white()))
                    .into_any_element()
            } else {
                theme::group_icon_svg(icon_key, px(13.0), item.accent_color)
                    .flex_shrink_0()
                    .into_any_element()
            }
        } else {
            div()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .bg(border_col)
                .flex_shrink_0()
                .into_any_element()
        };
        let mut pill = div()
            .w(px(item.width.clamp(68.0, 220.0)))
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(8.0))
            .bg(hsla_alpha(item.card_bg, 0.95))
            .border_1()
            .border_color(border_col)
            .shadow_lg()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(leading);

        if item.is_pinned {
            pill = pill.child(
                icon_svg(ToolbarIcon::Pin, px(11.0), item.accent_color).flex_shrink_0(),
            );
        }

        pill = pill.child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(item.text_primary)
                .truncate()
                .child(item.label.clone()),
        );

        if let Some(count) = item.member_count {
            pill = pill.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(5.0))
                    .bg(hsla_alpha(
                        item.accent_color,
                        if item.is_dark { 0.30 } else { 0.22 },
                    ))
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if item.is_dark {
                        gpui::white()
                    } else {
                        item.text_primary
                    })
                    .flex_shrink_0()
                    .child(count.to_string()),
            );
        }

        pill
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideTool {
    Shields,
    Bookmarks,
    History,
    Downloads,
    Extensions,
    Passwords,
    Memory,
    Sync,
    Settings,
}

impl SideTool {
    fn label(&self) -> &'static str {
        match self {
            Self::Shields => "Shields & Adblock",
            Self::Bookmarks => "Bookmarks",
            Self::History => "History",
            Self::Downloads => "Downloads",
            Self::Extensions => "WebExtensions",
            Self::Passwords => "Password Vault",
            Self::Memory => "Memory Saver",
            Self::Sync => "Google Drive Sync",
            Self::Settings => "Settings & Sync",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "shields" => Some(Self::Shields),
            "bookmarks" => Some(Self::Bookmarks),
            "history" => Some(Self::History),
            "downloads" => Some(Self::Downloads),
            "extensions" => Some(Self::Extensions),
            "passwords" => Some(Self::Passwords),
            "performance" | "memory" => Some(Self::Memory),
            "sync" | "drive" => Some(Self::Sync),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }
}

pub struct TabState {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub pinned: bool,
    pub group_id: Option<u64>,
    pub muted: bool,
    pub incognito: bool,
    pub sleeping: bool,
    pub discarded: bool,
    pub last_active_at: Instant,
    pub opened_at: Instant,
    pub created_as_popup: bool,
    pub opener_tab_id: Option<u64>,
    pub committed_document: bool,
    pub blocked_count: u64,
    pub webview: Option<TabWebView>,
}

#[derive(Debug, Clone)]
pub struct ClosedTabRecord {
    #[allow(dead_code)]
    pub title: String,
    pub url: String,
    pub incognito: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ContentIpcMessage {
    #[serde(rename = "zapper_rule")]
    ZapperRule {
        #[serde(default)]
        domain: String,
        #[serde(default)]
        selector: String,
    },
    #[serde(rename = "cosmetic_probe")]
    CosmeticProbe {
        #[serde(default)]
        url: String,
        #[serde(default)]
        classes: Vec<String>,
        #[serde(default)]
        ids: Vec<String>,
    },
    #[serde(rename = "install_store_ext")]
    InstallStoreExt {
        #[serde(default)]
        store: String,
        #[serde(default)]
        ext_id: String,
    },
}

#[derive(Debug, Clone)]
struct ExtensionBadgeState {
    text: String,
    color_rgb: (u8, u8, u8),
    state: String,
    detail: Option<String>,
}

impl ExtensionBadgeState {
    fn to_hsla(&self) -> Hsla {
        let (r, g, b) = self.color_rgb;
        rgb_hex(((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    fn to_hex(&self) -> String {
        let (r, g, b) = self.color_rgb;
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

fn parse_hex_rgb(hex: &str, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            return (r, g, b);
        }
    }
    fallback
}

#[derive(Default)]
struct AnchorCache {
    group_pill_anchors: HashMap<u64, Point<Pixels>>,
    strip_entry_bounds: HashMap<TabStripEntry, Bounds<Pixels>>,
    strip_bounds_stale: bool,
    ext_toolbar_anchors: HashMap<String, Point<Pixels>>,
    ext_stack_anchor: Option<Point<Pixels>>,
    last_central_phys: Option<(i32, i32, i32, i32)>,
}

pub struct RustBrowserApp {
    focus_handle: FocusHandle,
    parent_handle: Win32ParentHandle,
    webview_factory: WebViewFactory,
    db: Database,
    shields: ShieldsEngine,
    extensions: ExtensionManager,
    tx: Sender<BrowserEvent>,
    rx: Receiver<BrowserEvent>,

    // Tabs & Navigation
    tabs: Vec<TabState>,
    tab_groups: Vec<TabGroup>,
    next_group_id: u64,
    anchors: Rc<RefCell<AnchorCache>>,
    tab_strip_scroll_handle: ScrollHandle,
    active_tab_drag: Option<ActiveTabDrag>,
    pending_tab_ctx_menu: Option<(u64, Point<Pixels>)>,
    pending_group_dropdown: Option<(u64, Option<Point<Pixels>>, bool)>,
    pending_ext_stack_toggle: Option<Option<Point<Pixels>>>,
    active_tab_id: u64,
    closed_tabs: Vec<ClosedTabRecord>,
    background_download_webviews: Vec<(u64, TabWebView)>,
    active_download_counts: HashMap<u64, usize>,
    is_secondary_window: bool,
    should_close_window: bool,
    omnibox_input: Entity<TextInput>,
    session_dirty_since: Option<Instant>,

    // UI Panels, Theme & Overlays
    active_panel: Option<SideTool>,
    find_bar_open: bool,
    find_input: Entity<TextInput>,
    palette_open: bool,
    palette_input: Entity<TextInput>,
    status_toast: Option<(String, Instant)>,
    applied_theme_state: Option<(ThemeMode, bool)>,
    left_rail_expanded: bool,
    brand_icon_light: Option<Arc<RenderImage>>,
    brand_icon_dark: Option<Arc<RenderImage>>,

    // Cached Data Views & Inputs
    settings: BrowserSettings,
    bookmarks: Vec<Bookmark>,
    history: Vec<HistoryEntry>,
    history_filter_input: Entity<TextInput>,
    downloads: Vec<DownloadEntry>,
    live_downloads: HashMap<u64, LiveDownloadState>,
    download_final_sizes: HashMap<i64, u64>,
    download_errors: HashMap<i64, String>,
    custom_filters: Vec<CustomFilterRule>,
    custom_filter_input: Entity<TextInput>,
    installed_extensions: Vec<InstalledExtension>,
    disabled_ext_folders: HashSet<String>,
    ext_icon_images: HashMap<String, Option<Arc<RenderImage>>>,
    ext_badges: HashMap<String, ExtensionBadgeState>,
    ext_synced_once: bool,
    ext_popup: Option<ExtensionPopupWindow>,
    last_ext_popup_closed: Option<(String, Instant)>,
    pending_ext_popup: Option<(String, String, Option<Point<Pixels>>)>,
    pending_downloads_flyout: bool,
    pending_remove_ext_folder: Option<String>,
    store_ext_input: Entity<TextInput>,
    ext_installing: bool,
    ext_install_rx: Option<Receiver<(Option<u64>, Result<InstalledExtension, String>)>>,
    passwords: Vec<PasswordEntry>,
    new_pw_origin_input: Entity<TextInput>,
    new_pw_user_input: Entity<TextInput>,
    new_pw_secret_input: Entity<TextInput>,
    new_pw_label_input: Entity<TextInput>,
    revealed_pw: Option<(i64, String)>,
    home_url_input: Entity<TextInput>,
    pub(crate) canvas_nodes: Vec<CanvasNodeData>,
    pub(crate) canvas_state: WorkflowCanvasState,

    // Google Drive Manual Tab Sync
    drive_client_id_input: Entity<TextInput>,
    drive_client_secret_input: Entity<TextInput>,
    drive_folder_input: Entity<TextInput>,
    drive_local_dir_input: Entity<TextInput>,
    drive_has_tokens: bool,
    drive_has_secret: bool,
    drive_sync_busy: Option<String>,
    drive_sync_rx: Option<Receiver<DriveSyncOutcome>>,
    drive_oauth_cancel: Option<Arc<AtomicBool>>,
    drive_last_status: Option<(bool, String)>,
    drive_show_setup_guide: bool,

    // Background Filter Updater Channel
    filter_update_rx: Option<Receiver<FilterUpdateReport>>,
    filter_updating: bool,
    last_filter_report: Option<String>,
    runtime_version: String,
}

impl Focusable for RustBrowserApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn open_browser_window(
    initial_url: Option<(String, bool)>,
    shared_env: Option<SharedWebViewEnv>,
    is_secondary_window: bool,
    cx: &mut App,
) {
    let restore_bounds = Bounds::centered(None, size(px(1380.0), px(860.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Maximized(restore_bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("RustBrowser".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(960.0), px(620.0))),
        ..Default::default()
    };

    let _ = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            RustBrowserApp::new_with_options(
                window,
                initial_url,
                shared_env,
                is_secondary_window,
                cx,
            )
            .expect("Failed to initialize RustBrowser window")
        })
    });
    cx.activate(true);
}

impl RustBrowserApp {
    pub fn new_with_options(
        window: &mut Window,
        initial_url: Option<(String, bool)>,
        shared_env: Option<SharedWebViewEnv>,
        is_secondary_window: bool,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let parent_handle = Win32ParentHandle::from_window_handle(window)?;
        let db = Database::open_default()?;
        let settings = db.load_settings();
        let site_rules = db.load_all_site_shields();
        let custom_filters = db.list_custom_filters();

        let is_dark = theme::resolve_is_dark(settings.theme_mode, window);
        apply_win32_titlebar_theme(parent_handle.hwnd_raw(), is_dark);
        apply_win32_window_icon(parent_handle.hwnd_raw(), crate::APP_ICON_PNG);

        let (brand_icon_light, brand_icon_dark) = load_brand_icon_variants(crate::APP_ICON_PNG);

        let extensions = ExtensionManager::new(db.data_dir())?;
        let installed_extensions = extensions.scan_installed();

        let shields = ShieldsEngine::new(
            db.data_dir(),
            settings.clone(),
            site_rules,
            custom_filters.clone(),
        );
        let webview_factory = WebViewFactory::new_with_shared_env(
            db.data_dir().to_path_buf(),
            extensions.extensions_dir().to_path_buf(),
            shared_env,
        );
        webview_factory.update_download_accel(
            settings.download_accelerator_enabled,
            settings.download_accelerator_connections,
        );

        let (tx, rx) = mpsc::channel();
        if !is_secondary_window {
            let _ = db.mark_stale_in_progress_downloads_failed();
        }
        let bookmarks = db.list_bookmarks();
        let history = db.list_history("", 150);
        let downloads = db.list_downloads();
        let passwords = db.list_password_entries();
        let canvas_nodes = db.list_canvas_nodes();
        let initial_home = settings.home_url.clone();

        // Native GPUI text inputs
        let omnibox_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, "Search or enter URL (Ctrl+L)...", false);
            ti.set_text(initial_home.clone(), cx);
            ti
        });
        let find_input = cx.new(|cx| TextInput::new(cx, "Search text in page...", false));
        let palette_input = cx.new(|cx| {
            TextInput::new(cx, "Type command, tab title, bookmark, or URL...", false)
        });
        let history_filter_input = cx.new(|cx| TextInput::new(cx, "Filter history...", false));
        let custom_filter_input =
            cx.new(|cx| TextInput::new(cx, "||ads.example.com^ or ##.banner", false));
        let store_ext_input = cx.new(|cx| {
            TextInput::new(cx, "Paste Chrome/Edge Store URL or 32-char ID...", false)
        });
        let new_pw_origin_input =
            cx.new(|cx| TextInput::new(cx, "Host (e.g. github.com)", false));
        let new_pw_user_input = cx.new(|cx| TextInput::new(cx, "Username / Email", false));
        let new_pw_secret_input = cx.new(|cx| TextInput::new(cx, "Password", true));
        let new_pw_label_input = cx.new(|cx| TextInput::new(cx, "Label (optional)", false));
        let home_url_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, DEFAULT_HOME_URL, false);
            ti.set_text(initial_home.clone(), cx);
            ti
        });
        let initial_drive_client_id = settings.google_drive_sync.oauth_client_id.clone();
        let initial_drive_folder = settings.google_drive_sync.effective_folder_name();
        let initial_drive_local_dir = settings.google_drive_sync.local_drive_dir.clone();
        let drive_client_id_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, "xxxx.apps.googleusercontent.com", false);
            ti.set_text(initial_drive_client_id, cx);
            ti
        });
        let drive_client_secret_input = cx.new(|cx| {
            TextInput::new(cx, "Optional Client Secret (stored in Credential Manager)", true)
        });
        let drive_folder_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, DEFAULT_DRIVE_FOLDER_NAME, false);
            ti.set_text(initial_drive_folder, cx);
            ti
        });
        let drive_local_dir_input = cx.new(|cx| {
            let mut ti = TextInput::new(cx, r"G:\My Drive\RustBrowser", false);
            ti.set_text(initial_drive_local_dir, cx);
            ti
        });
        let drive_has_tokens = drive_sync::has_stored_oauth_tokens();
        let drive_has_secret = drive_sync::has_stored_client_secret();
        let canvas_state = WorkflowCanvasState::new(cx);

        // Subscribe to input events
        cx.subscribe_in(
            &omnibox_input,
            window,
            |this, input, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Submit(text) => {
                    let target = text.clone();
                    window.focus(&this.focus_handle);
                    this.navigate_active_tab(&target, cx);
                    cx.notify();
                }
                TextInputEvent::Escape => {
                    window.focus(&this.focus_handle);
                    if !this.tabs.is_empty() {
                        let url = this.active_tab().url.clone();
                        input.update(cx, |ti, cx| ti.set_text(url, cx));
                    }
                    cx.notify();
                }
                TextInputEvent::Change(_) => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &find_input,
            window,
            |this, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Submit(query) => {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.find_in_page(query, false);
                        }
                    }
                }
                TextInputEvent::Escape => {
                    this.find_bar_open = false;
                    window.focus(&this.focus_handle);
                    cx.notify();
                }
                TextInputEvent::Change(_) => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &palette_input,
            window,
            |this, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Change(_) => {
                    cx.notify();
                }
                TextInputEvent::Escape => {
                    this.palette_open = false;
                    window.focus(&this.focus_handle);
                    cx.notify();
                }
                TextInputEvent::Submit(query) => {
                    let q = query.trim().to_string();
                    if !q.is_empty() {
                        this.palette_open = false;
                        window.focus(&this.focus_handle);
                        this.navigate_active_tab(&q, cx);
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        cx.subscribe(
            &history_filter_input,
            |this, _, event: &TextInputEvent, cx| {
                if let TextInputEvent::Change(q) = event {
                    this.history = this.db.list_history(q, 150);
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe(
            &custom_filter_input,
            |this, input, event: &TextInputEvent, cx| {
                if let TextInputEvent::Submit(rule) = event {
                    let rule_str = rule.trim().to_string();
                    if !rule_str.is_empty() {
                        input.update(cx, |ti, cx| ti.clear(cx));
                        let _ = this.db.add_custom_filter(&rule_str);
                        this.custom_filters = this.db.list_custom_filters();
                        this.shields
                            .rebuild_with_custom_filters(this.custom_filters.clone());
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        cx.subscribe(
            &store_ext_input,
            |this, _, event: &TextInputEvent, cx| {
                if let TextInputEvent::Submit(spec) = event {
                    let trimmed = spec.trim().to_string();
                    if !trimmed.is_empty() && !this.ext_installing {
                        this.start_store_extension_install(None, trimmed);
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        cx.subscribe(&home_url_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = event {
                this.settings.home_url = val.clone();
                let _ = this.db.save_settings(&this.settings);
                this.shields.update_settings(this.settings.clone());
                cx.notify();
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();

        let mut app = Self {
            focus_handle,
            parent_handle,
            webview_factory,
            db,
            shields,
            extensions,
            tx,
            rx,
            tabs: Vec::new(),
            tab_groups: Vec::new(),
            next_group_id: 1,
            anchors: Rc::new(RefCell::new(AnchorCache::default())),
            tab_strip_scroll_handle: ScrollHandle::new(),
            active_tab_drag: None,
            pending_tab_ctx_menu: None,
            pending_group_dropdown: None,
            pending_ext_stack_toggle: None,
            active_tab_id: 0,
            closed_tabs: Vec::new(),
            background_download_webviews: Vec::new(),
            active_download_counts: HashMap::new(),
            is_secondary_window,
            should_close_window: false,
            omnibox_input,
            session_dirty_since: None,
            active_panel: None,
            find_bar_open: false,
            find_input,
            palette_open: false,
            palette_input,
            status_toast: None,
            applied_theme_state: Some((settings.theme_mode, is_dark)),
            left_rail_expanded: false,
            brand_icon_light,
            brand_icon_dark,
            settings,
            bookmarks,
            history,
            history_filter_input,
            downloads,
            live_downloads: HashMap::new(),
            download_final_sizes: HashMap::new(),
            download_errors: HashMap::new(),
            custom_filters,
            custom_filter_input,
            installed_extensions,
            disabled_ext_folders: HashSet::new(),
            ext_icon_images: HashMap::new(),
            ext_badges: HashMap::new(),
            ext_synced_once: false,
            ext_popup: None,
            last_ext_popup_closed: None,
            pending_ext_popup: None,
            pending_downloads_flyout: false,
            pending_remove_ext_folder: None,
            store_ext_input,
            ext_installing: false,
            ext_install_rx: None,
            passwords,
            new_pw_origin_input,
            new_pw_user_input,
            new_pw_secret_input,
            new_pw_label_input,
            revealed_pw: None,
            home_url_input,
            canvas_nodes,
            canvas_state,
            drive_client_id_input,
            drive_client_secret_input,
            drive_folder_input,
            drive_local_dir_input,
            drive_has_tokens,
            drive_has_secret,
            drive_sync_busy: None,
            drive_sync_rx: None,
            drive_oauth_cancel: None,
            drive_last_status: None,
            drive_show_setup_guide: false,
            filter_update_rx: None,
            filter_updating: false,
            last_filter_report: None,
            runtime_version: WebViewFactory::runtime_version(),
        };

        if let Some((target_url, incognito)) = initial_url {
            app.open_tab(&target_url, incognito, true, cx);
        } else if !is_secondary_window && app.settings.restore_last_session {
            let saved_tabs = app.db.load_session_tabs();
            if saved_tabs.is_empty() {
                app.open_tab(&initial_home, false, true, cx);
            } else {
                let mut target_active_id: Option<u64> = None;
                let mut restored_groups: HashMap<(String, String), u64> = HashMap::new();
                for rec in saved_tabs {
                    let restored_gid = if !rec.pinned {
                        if let Some(gname) =
                            rec.group_name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        {
                            let gcolor = rec
                                .group_color
                                .as_deref()
                                .filter(|c| c.starts_with('#') && c.len() == 7)
                                .unwrap_or(TAB_GROUP_COLORS[0])
                                .to_string();
                            let gicon = rec
                                .group_icon
                                .as_deref()
                                .map(|k| theme::find_tab_group_icon(k).key.to_string())
                                .unwrap_or_else(|| theme::DEFAULT_TAB_GROUP_ICON.to_string());
                            let key = (gname.to_string(), gcolor.clone());
                            let gid = *restored_groups.entry(key).or_insert_with(|| {
                                let id = app.next_group_id;
                                app.next_group_id += 1;
                                app.tab_groups.push(TabGroup {
                                    id,
                                    name: gname.to_string(),
                                    color_hex: gcolor,
                                    icon: gicon,
                                });
                                id
                            });
                            Some(gid)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let created_id =
                        app.open_tab_in_group(&rec.url, false, false, restored_gid, cx);
                    if let Some(tab) = app.tabs.iter_mut().find(|t| t.id == created_id) {
                        tab.pinned = rec.pinned;
                        if rec.pinned {
                            tab.group_id = None;
                        }
                        if !rec.title.trim().is_empty() {
                            tab.title = rec.title;
                        }
                        if rec.active {
                            target_active_id = Some(created_id);
                        }
                    }
                }
                app.prune_empty_tab_groups();
                app.sort_pinned_first();
                if let Some(active_id) =
                    target_active_id.or_else(|| app.tabs.first().map(|t| t.id))
                {
                    app.switch_to_tab(active_id, cx);
                }
                app.persist_session_tabs();
            }
        } else {
            app.open_tab(&initial_home, false, true, cx);
        }
        if !app.shields.has_remote_filters() {
            app.trigger_filter_update();
        }
        app.sync_extensions_from_profile();

        // Flush session tabs & close floating popups cleanly on window exit
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_window, cx| {
            if let Some(entity) = weak_close.upgrade() {
                entity.update(cx, |this, _| {
                    this.ext_popup = None;
                    this.flush_session_tabs_now();
                });
            }
            true
        });

        // Foreground event pump: drains WebView2 / extension / filter events without busy-spinning.
        // Never break on transient `update_in` errors — WebView2 creation pumps a nested Win32
        // message loop while GPUI's `Window` may temporarily be checked out on the call stack.
        // Only terminate once the `RustBrowserApp` entity itself has been dropped.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                if this.upgrade().is_none() {
                    break;
                }
                let _ = this.update_in(cx, |app, window, cx| {
                    app.tick_background_pump(window, cx);
                });
            }
        })
        .detach();

        Ok(app)
    }

    fn tick_background_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dirty = false;

        // If Windows maximized the window asynchronously during WebView2 startup before GPUI's
        // resize callback finished attaching, resync GPUI's swap chain & viewport to the exact
        // physical Win32 client rect so the UI and WebView2 fill 100% of the maximized monitor.
        sync_win32_client_size_if_desynced(self.parent_handle.hwnd_raw(), window);

        // Detect Windows system Light/Dark change
        let mode = self.settings.theme_mode;
        let is_dark = theme::resolve_is_dark(mode, window);
        if self.applied_theme_state != Some((mode, is_dark)) {
            self.sync_theme(window);
            dirty = true;
        }

        if self.adopt_attached_popup_tabs(cx) {
            dirty = true;
        }
        if self.process_events(window, cx) {
            dirty = true;
        }
        if self.auto_sleep_idle_tabs() {
            dirty = true;
        }

        // Dismiss floating extension / tab-group / context popup when user clicks outside it
        if let Some(popup) = &self.ext_popup {
            let grace = if popup.folder_name == DOWNLOADS_FLYOUT_ID {
                Duration::from_millis(1800)
            } else {
                Duration::from_millis(550)
            };
            if popup.opened_at.elapsed() > grace && !popup.is_foreground() {
                self.last_ext_popup_closed = Some((popup.folder_name.clone(), Instant::now()));
                self.ext_popup = None;
                dirty = true;
            }
        }

        // Open deferred popups cleanly outside GPUI's mouse-event handlers so Win32 SetCapture
        // and nested WebView2 COM message pumps never collide with GPUI input dispatch.
        if let Some((tab_id, anchor)) = self.pending_tab_ctx_menu.take() {
            self.open_tab_context_menu(window, tab_id, anchor);
            dirty = true;
        } else if let Some(anchor) = self.pending_ext_stack_toggle.take() {
            self.toggle_extensions_stack_menu(window, anchor);
            dirty = true;
        } else if let Some((folder_name, url, anchor)) = self.pending_ext_popup.take() {
            self.toggle_extension_popup(window, &folder_name, &url, anchor);
            dirty = true;
        } else if self.pending_downloads_flyout {
            self.pending_downloads_flyout = false;
            self.open_downloads_flyout(window);
            dirty = true;
        } else if !dirty {
            // Wait one frame after a group was just created so `group_pill_anchors` has its exact rect.
            if let Some((group_id, anchor, autofocus_name)) = self.pending_group_dropdown.take() {
                self.toggle_tab_group_dropdown(window, group_id, anchor, autofocus_name);
                dirty = true;
            }
        }

        if let Some((_, at)) = &self.status_toast {
            if at.elapsed() >= Duration::from_secs(4) {
                self.status_toast = None;
                dirty = true;
            }
        }

        if self
            .live_downloads
            .values()
            .any(|d| !d.paused && d.total_bytes.is_none())
        {
            dirty = true;
        }

        if let Some(dirty_at) = self.session_dirty_since {
            if dirty_at.elapsed() >= Duration::from_millis(1500) {
                self.flush_session_tabs_now();
            }
        }

        if self.should_close_window || self.tabs.is_empty() {
            self.ext_popup = None;
            self.background_download_webviews.clear();
            self.flush_session_tabs_now();
            window.remove_window();
            return;
        }

        if dirty {
            cx.notify();
        }
    }

    pub(crate) fn handle_canvas_action(&mut self, act: CanvasAction, cx: &mut Context<Self>) {
        match act {
            CanvasAction::Navigate(url) => self.navigate_active_tab(&url, cx),
            CanvasAction::OpenPanel(key) => {
                if key == "palette" {
                    self.palette_open = true;
                    self.palette_input.update(cx, |ti, cx| ti.clear(cx));
                    self.hide_all_webviews();
                } else if let Some(tool) = SideTool::from_key(&key) {
                    if tool == SideTool::Downloads
                && self
                    .ext_popup
                    .as_ref()
                    .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
            {
                self.ext_popup = None;
            }
            self.active_panel = Some(tool);
                }
            }
            CanvasAction::AddNode {
                title,
                url,
                category,
                color_hex,
            } => {
                let resolved = resolve_omnibox_input(&url, self.settings.search_engine);
                let node = CanvasNodeData {
                    id: format!("node-{}", chrono::Utc::now().timestamp_millis()),
                    title,
                    url: resolved,
                    category: if category.is_empty() {
                        "Custom".to_string()
                    } else {
                        category
                    },
                    x: 700.0,
                    y: 440.0,
                    color_hex: if color_hex.starts_with('#') && color_hex.len() == 7 {
                        color_hex
                    } else {
                        "#EA4B71".to_string()
                    },
                };
                let _ = self.db.upsert_canvas_node(&node);
                self.canvas_nodes = self.db.list_canvas_nodes();
            }
            CanvasAction::DeleteNode(id) => {
                let _ = self.db.delete_canvas_node(&id);
                self.canvas_nodes = self.db.list_canvas_nodes();
            }
        }
        cx.notify();
    }

    pub(crate) fn persist_moved_canvas_node(&self, idx: usize) {
        if let Some(node) = self.canvas_nodes.get(idx) {
            let _ = self.db.upsert_canvas_node(node);
        }
    }

    fn sync_theme(&mut self, window: &Window) -> ThemePalette {
        let mode = self.settings.theme_mode;
        let is_dark = theme::resolve_is_dark(mode, window);
        let palette = ThemePalette::for_dark(is_dark);

        if self.applied_theme_state != Some((mode, is_dark)) {
            apply_win32_titlebar_theme(self.parent_handle.hwnd_raw(), is_dark);
            if self
                .ext_popup
                .as_ref()
                .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
            {
                if let Some(popup) = &self.ext_popup {
                    popup.set_popup_theme(mode, is_dark);
                    let flag = if is_dark { "true" } else { "false" };
                    popup.eval_js(&format!(
                        "window.__setTheme && window.__setTheme({flag});"
                    ));
                }
            } else {
                self.ext_popup = None;
            }
            for tab in &self.tabs {
                if let Some(wv) = &tab.webview {
                    wv.apply_theme(mode, is_dark);
                }
            }
            self.applied_theme_state = Some((mode, is_dark));
        }

        palette
    }

    fn set_theme_mode(&mut self, mode: ThemeMode, window: &Window, cx: &mut Context<Self>) {
        self.settings.theme_mode = mode;
        let _ = self.db.save_settings(&self.settings);
        self.applied_theme_state = None;
        let _ = self.sync_theme(window);
        self.set_toast(format!("Theme: {}", mode.label()));
        cx.notify();
    }

    fn current_theme_flags(&self, window: &Window) -> (ThemeMode, bool) {
        let mode = self.settings.theme_mode;
        (mode, theme::resolve_is_dark(mode, window))
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn active_tab_index(&self) -> usize {
        self.tabs
            .iter()
            .position(|t| t.id == self.active_tab_id)
            .unwrap_or(0)
    }

    fn active_tab(&self) -> &TabState {
        let idx = self.active_tab_index();
        &self.tabs[idx]
    }

    fn sync_omnibox_from_active(&mut self, window: Option<&Window>, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let is_focused = window.is_some_and(|w| self.omnibox_input.read(cx).is_focused(w));
        if !is_focused {
            let url = self.active_tab().url.clone();
            self.omnibox_input.update(cx, |ti, cx| {
                if ti.text() != url {
                    ti.set_text(url, cx);
                }
            });
        }
    }

    fn persist_session_tabs(&mut self) {
        if self.is_secondary_window || self.tabs.is_empty() {
            return;
        }
        if self.session_dirty_since.is_none() {
            self.session_dirty_since = Some(Instant::now());
        }
    }

    fn collect_open_tab_records(&self) -> Vec<SessionTabRecord> {
        let active_id = self.active_tab_id;
        self.tabs
            .iter()
            .filter(|t| !t.incognito && !t.url.trim().is_empty())
            .map(|t| {
                let grp = t
                    .group_id
                    .and_then(|gid| self.tab_groups.iter().find(|g| g.id == gid));
                SessionTabRecord {
                    url: t.url.clone(),
                    title: t.title.clone(),
                    pinned: t.pinned,
                    active: t.id == active_id,
                    group_name: grp.map(|g| g.name.clone()),
                    group_color: grp.map(|g| g.color_hex.clone()),
                    group_icon: grp.map(|g| g.icon.clone()),
                }
            })
            .collect()
    }

    fn flush_session_tabs_now(&mut self) {
        self.session_dirty_since = None;
        if self.is_secondary_window || self.tabs.is_empty() {
            return;
        }
        let records = self.collect_open_tab_records();
        let _ = self.db.save_session_tabs(&records);
    }

    fn is_drive_sync_ready(&self) -> bool {
        let cfg = &self.settings.google_drive_sync;
        match cfg.mode {
            DriveSyncMode::CloudApi => {
                !cfg.oauth_client_id.trim().is_empty() && self.drive_has_tokens
            }
            DriveSyncMode::DesktopFolder => !cfg.local_drive_dir.trim().is_empty(),
        }
    }

    fn save_drive_sync_inputs(&mut self, cx: &mut Context<Self>) {
        let client_id = self.drive_client_id_input.read(cx).text().trim().to_string();
        let folder_name = self.drive_folder_input.read(cx).text().trim().to_string();
        let local_dir = self.drive_local_dir_input.read(cx).text().trim().to_string();
        let new_secret = self
            .drive_client_secret_input
            .read(cx)
            .text()
            .trim()
            .to_string();

        let cfg = &mut self.settings.google_drive_sync;
        if cfg.folder_name != folder_name {
            cfg.remote_folder_id = None;
            cfg.remote_file_id = None;
        }
        cfg.oauth_client_id = client_id;
        cfg.folder_name = if folder_name.is_empty() {
            DEFAULT_DRIVE_FOLDER_NAME.to_string()
        } else {
            folder_name
        };
        cfg.local_drive_dir = local_dir;

        if !new_secret.is_empty() {
            match drive_sync::save_client_secret(&new_secret) {
                Ok(()) => {
                    self.drive_has_secret = true;
                    self.drive_client_secret_input
                        .update(cx, |ti, cx| ti.clear(cx));
                }
                Err(e) => {
                    self.drive_last_status = Some((true, e));
                }
            }
        }
        let _ = self.db.save_settings(&self.settings);
    }

    fn import_google_oauth_json(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Google OAuth JSON", &["json"])
            .pick_file()
        {
            match std::fs::read_to_string(&path)
                .map_err(|e| format!("Failed reading file: {e}"))
                .and_then(|raw| drive_sync::parse_google_oauth_client_json(&raw))
            {
                Ok(parsed) => {
                    self.settings.google_drive_sync.oauth_client_id = parsed.client_id.clone();
                    self.drive_client_id_input
                        .update(cx, |ti, cx| ti.set_text(parsed.client_id, cx));
                    if !parsed.client_secret.is_empty() {
                        match drive_sync::save_client_secret(&parsed.client_secret) {
                            Ok(()) => self.drive_has_secret = true,
                            Err(e) => {
                                self.drive_last_status = Some((true, e.clone()));
                                self.set_toast(e);
                                return;
                            }
                        }
                    }
                    self.drive_client_secret_input
                        .update(cx, |ti, cx| ti.clear(cx));
                    let _ = self.db.save_settings(&self.settings);
                    let msg = "Imported Google OAuth credentials — click 'Connect Google Drive'";
                    self.drive_last_status = Some((false, msg.to_string()));
                    self.set_toast(msg);
                }
                Err(err) => {
                    self.drive_last_status = Some((true, err.clone()));
                    self.set_toast(err);
                }
            }
        }
    }

    fn start_google_drive_connect(&mut self, cx: &mut Context<Self>) {
        if self.drive_sync_busy.is_some() {
            return;
        }
        self.save_drive_sync_inputs(cx);
        let client_id = self.settings.google_drive_sync.oauth_client_id.trim().to_string();
        if client_id.is_empty() {
            let msg = "Enter a Google OAuth Client ID (or import OAuth JSON) first.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        self.drive_sync_rx = Some(rx);
        self.drive_oauth_cancel = Some(cancel);
        self.drive_sync_busy = Some("Waiting for Google sign-in in your browser...".to_string());
        self.drive_last_status = None;
        self.set_toast("Opened Google sign-in in browser...");

        std::thread::spawn(move || {
            let outcome = match drive_sync::run_google_oauth_connect(&client_id, cancel_bg) {
                Ok((email, display_name)) => DriveSyncOutcome::Connected {
                    email,
                    display_name,
                },
                Err(err) => DriveSyncOutcome::Error(err),
            };
            let _ = tx.send(outcome);
        });
    }

    fn cancel_google_drive_connect(&mut self) {
        if let Some(flag) = &self.drive_oauth_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn disconnect_google_drive(&mut self) {
        let _ = drive_sync::clear_oauth_tokens();
        self.drive_has_tokens = false;
        let cfg = &mut self.settings.google_drive_sync;
        cfg.connected_email = None;
        cfg.remote_folder_id = None;
        cfg.remote_file_id = None;
        let _ = self.db.save_settings(&self.settings);
        let msg = "Disconnected Google Drive account".to_string();
        self.drive_last_status = Some((false, msg.clone()));
        self.set_toast(msg);
    }

    fn start_manual_drive_save(&mut self, cx: &mut Context<Self>) {
        if self.drive_sync_busy.is_some() {
            return;
        }
        self.save_drive_sync_inputs(cx);
        let records = self.collect_open_tab_records();
        if records.is_empty() {
            let msg = "No non-private tabs are open to sync.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }
        let cfg = self.settings.google_drive_sync.clone();
        if cfg.mode == DriveSyncMode::CloudApi && !self.drive_has_tokens {
            let msg = "Connect your Google Drive account first.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }
        if cfg.mode == DriveSyncMode::DesktopFolder && cfg.local_drive_dir.trim().is_empty() {
            let msg = "Pick or auto-detect your Google Drive folder first.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }

        let snapshot = drive_sync::build_tab_sync_snapshot(records);
        let (tx, rx) = mpsc::channel();
        self.drive_sync_rx = Some(rx);
        self.drive_oauth_cancel = None;
        self.drive_sync_busy = Some(format!(
            "Saving {} opened {} to Google Drive...",
            snapshot.tab_count,
            if snapshot.tab_count == 1 { "tab" } else { "tabs" }
        ));
        self.drive_last_status = None;

        std::thread::spawn(move || {
            let outcome = match drive_sync::save_tabs_to_google_drive(&cfg, &snapshot) {
                Ok(res) => DriveSyncOutcome::Uploaded(res),
                Err(err) => DriveSyncOutcome::Error(err),
            };
            let _ = tx.send(outcome);
        });
    }

    fn start_manual_drive_restore(&mut self, strategy: TabRestoreStrategy, cx: &mut Context<Self>) {
        if self.drive_sync_busy.is_some() {
            return;
        }
        self.save_drive_sync_inputs(cx);
        let cfg = self.settings.google_drive_sync.clone();
        if cfg.mode == DriveSyncMode::CloudApi && !self.drive_has_tokens {
            let msg = "Connect your Google Drive account first.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }
        if cfg.mode == DriveSyncMode::DesktopFolder && cfg.local_drive_dir.trim().is_empty() {
            let msg = "Pick or auto-detect your Google Drive folder first.".to_string();
            self.drive_last_status = Some((true, msg.clone()));
            self.set_toast(msg);
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.drive_sync_rx = Some(rx);
        self.drive_oauth_cancel = None;
        self.drive_sync_busy = Some("Loading saved tabs from Google Drive...".to_string());
        self.drive_last_status = None;

        std::thread::spawn(move || {
            let outcome = match drive_sync::load_tabs_from_google_drive(&cfg) {
                Ok(result) => DriveSyncOutcome::Downloaded { result, strategy },
                Err(err) => DriveSyncOutcome::Error(err),
            };
            let _ = tx.send(outcome);
        });
    }

    fn apply_restored_tabs_snapshot(
        &mut self,
        snapshot: TabSyncSnapshot,
        strategy: TabRestoreStrategy,
        cx: &mut Context<Self>,
    ) -> usize {
        if snapshot.tabs.is_empty() {
            return 0;
        }

        if strategy == TabRestoreStrategy::Replace {
            let mut kept_incognito = Vec::new();
            for mut tab in self.tabs.drain(..) {
                if tab.incognito {
                    kept_incognito.push(tab);
                } else {
                    if let Some(wv) = &mut tab.webview {
                        wv.set_visible_cached(false);
                    }
                    drop(tab.webview);
                }
            }
            self.tabs = kept_incognito;
            self.prune_empty_tab_groups();
        }

        let existing_urls: HashSet<String> = if strategy == TabRestoreStrategy::Merge {
            self.tabs
                .iter()
                .filter(|t| !t.incognito)
                .map(|t| t.url.trim().to_string())
                .collect()
        } else {
            HashSet::new()
        };

        let mut group_lookup: HashMap<(String, String), u64> = self
            .tab_groups
            .iter()
            .map(|g| ((g.name.clone(), g.color_hex.clone()), g.id))
            .collect();

        let mut target_active_id: Option<u64> = None;
        let mut opened_count = 0usize;

        for rec in snapshot.tabs {
            let trimmed_url = rec.url.trim();
            if trimmed_url.is_empty() {
                continue;
            }
            if strategy == TabRestoreStrategy::Merge && existing_urls.contains(trimmed_url) {
                continue;
            }

            let restored_gid = if !rec.pinned {
                if let Some(gname) = rec
                    .group_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let gcolor = rec
                        .group_color
                        .as_deref()
                        .filter(|c| c.starts_with('#') && c.len() == 7)
                        .unwrap_or(TAB_GROUP_COLORS[0])
                        .to_string();
                    let gicon = rec
                        .group_icon
                        .as_deref()
                        .map(|k| theme::find_tab_group_icon(k).key.to_string())
                        .unwrap_or_else(|| theme::DEFAULT_TAB_GROUP_ICON.to_string());
                    let key = (gname.to_string(), gcolor.clone());
                    let gid = *group_lookup.entry(key).or_insert_with(|| {
                        let id = self.next_group_id;
                        self.next_group_id += 1;
                        self.tab_groups.push(TabGroup {
                            id,
                            name: gname.to_string(),
                            color_hex: gcolor,
                            icon: gicon,
                        });
                        id
                    });
                    Some(gid)
                } else {
                    None
                }
            } else {
                None
            };

            let created_id =
                self.open_tab_in_group(trimmed_url, false, false, restored_gid, cx);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == created_id) {
                tab.pinned = rec.pinned;
                if rec.pinned {
                    tab.group_id = None;
                }
                if !rec.title.trim().is_empty() {
                    tab.title = rec.title;
                }
                if rec.active {
                    target_active_id = Some(created_id);
                }
            }
            opened_count += 1;
        }

        self.prune_empty_tab_groups();
        self.sort_pinned_first();
        if let Some(active_id) = target_active_id.or_else(|| {
            if strategy == TabRestoreStrategy::Replace {
                self.tabs.first().map(|t| t.id)
            } else {
                None
            }
        }) {
            self.switch_to_tab(active_id, cx);
        }
        self.persist_session_tabs();
        opened_count
    }

    fn open_tab(
        &mut self,
        raw_url: &str,
        incognito: bool,
        make_active: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_tab_in_group(raw_url, incognito, make_active, None, cx);
    }

    fn open_tab_in_group(
        &mut self,
        raw_url: &str,
        incognito: bool,
        make_active: bool,
        group_id: Option<u64>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let fallback_home = if self.settings.home_url.trim().is_empty() {
            DEFAULT_HOME_URL.to_string()
        } else {
            self.settings.home_url.clone()
        };
        let target = if raw_url.trim().is_empty() {
            fallback_home
        } else {
            resolve_omnibox_input(raw_url, self.settings.search_engine)
        };
        let target = self.shields.maybe_upgrade_https(&target);
        let id = alloc_tab_id();

        let valid_group = group_id.filter(|gid| self.tab_groups.iter().any(|g| g.id == *gid));
        let now = Instant::now();

        let mut tab = TabState {
            id,
            title: if target == NEWTAB_URL {
                "Flow Canvas".to_string()
            } else {
                friendly_host_title(&target)
            },
            url: target.clone(),
            loading: target != NEWTAB_URL,
            pinned: false,
            group_id: valid_group,
            muted: false,
            incognito,
            sleeping: false,
            discarded: false,
            last_active_at: now,
            opened_at: now,
            created_as_popup: false,
            opener_tab_id: None,
            committed_document: false,
            blocked_count: 0,
            webview: None,
        };

        if target != NEWTAB_URL {
            let (mode, is_dark) = self
                .applied_theme_state
                .unwrap_or((self.settings.theme_mode, true));
            match self.webview_factory.create_tab_webview(
                &self.parent_handle,
                id,
                &target,
                incognito,
                self.settings.fingerprint_protection,
                mode,
                is_dark,
                self.shields.clone(),
                self.tx.clone(),
            ) {
                Ok(wv) => tab.webview = Some(wv),
                Err(err) => {
                    tab.loading = false;
                    self.set_toast(format!("WebView error: {err}"));
                }
            }
        }

        let insert_idx = if let Some(gid) = valid_group {
            self.tabs
                .iter()
                .rposition(|t| t.group_id == Some(gid))
                .map(|i| i + 1)
                .unwrap_or_else(|| {
                    compute_new_tab_insert_index(
                        &self.tabs.iter().map(|t| (t.id, t.pinned)).collect::<Vec<_>>(),
                        self.active_tab_id,
                    )
                })
        } else {
            let active_gid = self
                .tabs
                .iter()
                .find(|t| t.id == self.active_tab_id)
                .and_then(|t| t.group_id);
            if let Some(gid) = active_gid {
                self.tabs
                    .iter()
                    .rposition(|t| t.group_id == Some(gid))
                    .map(|i| i + 1)
                    .unwrap_or(self.tabs.len())
            } else {
                compute_new_tab_insert_index(
                    &self.tabs.iter().map(|t| (t.id, t.pinned)).collect::<Vec<_>>(),
                    self.active_tab_id,
                )
            }
        };
        self.tabs.insert(insert_idx.min(self.tabs.len()), tab);
        self.sort_pinned_first();
        self.sync_group_menu_snapshot();
        if make_active {
            self.switch_to_tab(id, cx);
        }
        if !incognito {
            if !self.ext_synced_once
                && self
                    .tabs
                    .iter()
                    .any(|t| !t.incognito && t.webview.is_some())
            {
                self.ext_synced_once = true;
                self.sync_extensions_from_profile();
            }
            self.persist_session_tabs();
        }
        id
    }

    fn adopt_attached_popup_tabs(&mut self, cx: &mut Context<Self>) -> bool {
        let attached = take_pending_attached_tabs_for_window(self.parent_handle.hwnd_raw());
        if attached.is_empty() {
            return false;
        }
        for item in attached {
            let now = Instant::now();
            let opener_group = self
                .tabs
                .iter()
                .find(|t| t.id == item.opener_tab_id)
                .and_then(|t| t.group_id);
            let initial_title = if item.initial_url.is_empty()
                || item.initial_url.eq_ignore_ascii_case("about:blank")
            {
                "Opening...".to_string()
            } else {
                friendly_host_title(&item.initial_url)
            };
            let tab = TabState {
                id: item.tab_id,
                title: initial_title,
                url: item.initial_url.clone(),
                loading: true,
                pinned: false,
                group_id: opener_group,
                muted: false,
                incognito: item.incognito,
                sleeping: false,
                discarded: false,
                last_active_at: now,
                opened_at: now,
                created_as_popup: true,
                opener_tab_id: Some(item.opener_tab_id),
                committed_document: false,
                blocked_count: 0,
                webview: Some(item.webview),
            };
            let insert_idx = if let Some(gid) = opener_group {
                self.tabs
                    .iter()
                    .rposition(|t| t.group_id == Some(gid))
                    .map(|i| i + 1)
                    .unwrap_or(self.tabs.len())
            } else {
                compute_new_tab_insert_index(
                    &self.tabs.iter().map(|t| (t.id, t.pinned)).collect::<Vec<_>>(),
                    item.opener_tab_id,
                )
            };
            self.tabs.insert(insert_idx.min(self.tabs.len()), tab);
            self.sort_pinned_first();
            self.sync_group_menu_snapshot();
            self.switch_to_tab(item.tab_id, cx);
        }
        true
    }

    fn switch_to_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        self.active_tab_id = id;

        let idx = self.active_tab_index();
        let tab = &mut self.tabs[idx];
        tab.last_active_at = Instant::now();

        if tab.sleeping {
            tab.sleeping = false;
            if let Some(wv) = &tab.webview {
                wv.set_memory_sleeping(false);
            }
        }

        if tab.discarded && tab.url != NEWTAB_URL {
            let url = tab.url.clone();
            let incognito = tab.incognito;
            let tab_id = tab.id;
            let (mode, is_dark) = self
                .applied_theme_state
                .unwrap_or((self.settings.theme_mode, true));
            match self.webview_factory.create_tab_webview(
                &self.parent_handle,
                tab_id,
                &url,
                incognito,
                self.settings.fingerprint_protection,
                mode,
                is_dark,
                self.shields.clone(),
                self.tx.clone(),
            ) {
                Ok(wv) => {
                    let tab = &mut self.tabs[idx];
                    if tab.muted {
                        wv.set_muted(true);
                    }
                    tab.webview = Some(wv);
                    tab.discarded = false;
                    tab.loading = true;
                }
                Err(err) => {
                    self.set_toast(format!("Failed restoring hibernated tab: {err}"));
                }
            }
        }

        let url = self.active_tab().url.clone();
        self.omnibox_input
            .update(cx, |ti, cx| ti.set_text(url, cx));
        let last_phys = self.anchors.borrow().last_central_phys;
        if let Some((x, y, w, h)) = last_phys {
            self.apply_webview_bounds_physical(x, y, w, h);
        }
        self.persist_session_tabs();
    }

    fn navigate_active_tab(&mut self, raw_input: &str, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.open_tab(raw_input, false, true, cx);
            return;
        }
        let resolved = resolve_omnibox_input(raw_input, self.settings.search_engine);
        let url = self.shields.maybe_upgrade_https(&resolved);
        let idx = self.active_tab_index();
        self.tabs[idx].url = url.clone();
        self.tabs[idx].last_active_at = Instant::now();
        self.tabs[idx].sleeping = false;
        self.tabs[idx].discarded = false;
        self.omnibox_input
            .update(cx, |ti, cx| ti.set_text(url.clone(), cx));

        if url == NEWTAB_URL {
            self.tabs[idx].title = "Flow Canvas".to_string();
            self.tabs[idx].loading = false;
            self.hide_all_webviews();
            self.persist_session_tabs();
            return;
        }

        self.tabs[idx].loading = true;
        if self.tabs[idx].title == "Flow Canvas" || self.tabs[idx].title.is_empty() {
            self.tabs[idx].title = friendly_host_title(&url);
        }

        let tab_id = self.tabs[idx].id;
        let incognito = self.tabs[idx].incognito;
        let muted = self.tabs[idx].muted;

        if let Some(wv) = &self.tabs[idx].webview {
            wv.set_memory_sleeping(false);
            wv.load_url(&url);
        } else {
            let (mode, is_dark) = self
                .applied_theme_state
                .unwrap_or((self.settings.theme_mode, true));
            match self.webview_factory.create_tab_webview(
                &self.parent_handle,
                tab_id,
                &url,
                incognito,
                self.settings.fingerprint_protection,
                mode,
                is_dark,
                self.shields.clone(),
                self.tx.clone(),
            ) {
                Ok(wv) => {
                    if muted {
                        wv.set_muted(true);
                    }
                    self.tabs[idx].webview = Some(wv);
                }
                Err(err) => {
                    self.tabs[idx].loading = false;
                    self.set_toast(format!("Navigation error: {err}"));
                }
            }
        }
        let last_phys = self.anchors.borrow().last_central_phys;
        if let Some((x, y, w, h)) = last_phys {
            self.apply_webview_bounds_physical(x, y, w, h);
        }
        self.persist_session_tabs();
    }

    fn close_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.tabs.iter().position(|t| t.id == id) {
            let mut removed = self.tabs.remove(pos);
            if let Some(wv) = &mut removed.webview {
                wv.set_visible_cached(false);
            }
            if removed.url != NEWTAB_URL {
                self.closed_tabs.push(ClosedTabRecord {
                    title: removed.title,
                    url: removed.url,
                    incognito: removed.incognito,
                });
                if self.closed_tabs.len() > 25 {
                    self.closed_tabs.remove(0);
                }
            }
            if self.active_download_counts.get(&id).copied().unwrap_or(0) > 0 {
                if let Some(wv) = removed.webview.take() {
                    self.background_download_webviews.push((id, wv));
                }
            } else {
                drop(removed.webview);
            }

            if self.tabs.is_empty() {
                self.should_close_window = true;
                return;
            }
            if self.active_tab_id == id {
                if let Some(next_idx) =
                    compute_next_active_tab_index_after_close(pos, self.tabs.len())
                {
                    let next_id = self.tabs[next_idx].id;
                    self.switch_to_tab(next_id, cx);
                }
            }
            self.prune_empty_tab_groups();
            self.persist_session_tabs();
        }
    }

    fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(rec) = self.closed_tabs.pop() {
            self.open_tab(&rec.url, rec.incognito, true, cx);
        }
    }

    fn sleep_tab(&mut self, id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if let Some(wv) = &tab.webview {
                wv.set_memory_sleeping(true);
                tab.sleeping = true;
            }
        }
    }

    fn discard_tab(&mut self, id: u64) {
        if self.active_tab_id == id {
            self.set_toast("Switch to another tab before hibernating the active tab");
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if let Some(wv) = &mut tab.webview {
                wv.set_visible_cached(false);
            }
            tab.webview = None;
            tab.discarded = true;
            tab.sleeping = false;
            tab.loading = false;
        }
    }

    fn sort_pinned_first(&mut self) {
        self.tabs.sort_by_key(|t| !t.pinned);
    }

    fn tab_strip_entries(&self) -> Vec<TabStripEntry> {
        let mut entries: Vec<TabStripEntry> = Vec::with_capacity(self.tabs.len());
        let mut emitted_groups: HashSet<u64> = HashSet::new();
        for tab in &self.tabs {
            if let Some(gid) = tab.group_id {
                if self.tab_groups.iter().any(|g| g.id == gid) {
                    if emitted_groups.insert(gid) {
                        entries.push(TabStripEntry::Group(gid));
                    }
                    continue;
                }
            }
            entries.push(TabStripEntry::Tab(tab.id));
        }
        entries
    }

    fn is_strip_entry_pinned(&self, entry: TabStripEntry) -> bool {
        match entry {
            TabStripEntry::Tab(id) => self
                .tabs
                .iter()
                .find(|t| t.id == id)
                .is_some_and(|t| t.pinned && t.group_id.is_none()),
            TabStripEntry::Group(_) => false,
        }
    }

    fn move_strip_entry(&mut self, entry: TabStripEntry, target_idx: usize) -> bool {
        let entries = self.tab_strip_entries();
        let pinned_count = entries
            .iter()
            .take_while(|e| self.is_strip_entry_pinned(**e))
            .count();
        let is_pinned = self.is_strip_entry_pinned(entry);
        let Some(new_entries) =
            reorder_tab_strip_entries(&entries, entry, target_idx, pinned_count, is_pinned)
        else {
            return false;
        };

        reorder_tabs_to_match_strip(
            &mut self.tabs,
            &new_entries,
            |t| t.id,
            |t| t.group_id,
        );
        self.sort_pinned_first();
        self.anchors.borrow_mut().strip_bounds_stale = true;
        self.persist_session_tabs();
        true
    }

    fn reorder_tab_in_group(
        &mut self,
        group_id: u64,
        tab_id: u64,
        target_group_idx: usize,
    ) -> bool {
        let moved = reorder_group_member_in_vec(
            &mut self.tabs,
            group_id,
            tab_id,
            target_group_idx,
            |t| t.id,
            |t| t.group_id,
        );
        if moved {
            self.persist_session_tabs();
        }
        moved
    }

    fn move_tab_by_offset(&mut self, tab_id: u64, delta: isize) -> bool {
        if delta == 0 {
            return false;
        }
        let Some(group_id) = self.tabs.iter().find(|t| t.id == tab_id).map(|t| t.group_id) else {
            return false;
        };
        if let Some(gid) = group_id {
            let members: Vec<u64> = self
                .tabs
                .iter()
                .filter(|t| t.group_id == Some(gid))
                .map(|t| t.id)
                .collect();
            let Some(cur_idx) = members.iter().position(|&id| id == tab_id) else {
                return false;
            };
            let target = cur_idx.checked_add_signed(delta);
            if let Some(target_idx) = target.filter(|&i| i < members.len()) {
                return self.reorder_tab_in_group(gid, tab_id, target_idx);
            }
            return false;
        }

        let entries = self.tab_strip_entries();
        let entry = TabStripEntry::Tab(tab_id);
        let Some(cur_idx) = entries.iter().position(|&e| e == entry) else {
            return false;
        };
        let Some(target_idx) = cur_idx.checked_add_signed(delta) else {
            return false;
        };
        if target_idx >= entries.len() {
            return false;
        }
        self.move_strip_entry(entry, target_idx)
    }

    fn can_move_tab_by_offset(&self, tab_id: u64, delta: isize) -> bool {
        if delta == 0 {
            return false;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return false;
        };
        if let Some(gid) = tab.group_id {
            let members: Vec<u64> = self
                .tabs
                .iter()
                .filter(|t| t.group_id == Some(gid))
                .map(|t| t.id)
                .collect();
            let Some(cur_idx) = members.iter().position(|&id| id == tab_id) else {
                return false;
            };
            return cur_idx
                .checked_add_signed(delta)
                .is_some_and(|i| i < members.len());
        }

        let entries = self.tab_strip_entries();
        let entry = TabStripEntry::Tab(tab_id);
        let Some(cur_idx) = entries.iter().position(|&e| e == entry) else {
            return false;
        };
        let pinned_count = entries
            .iter()
            .take_while(|e| self.is_strip_entry_pinned(**e))
            .count();
        let is_pinned = self.is_strip_entry_pinned(entry);
        let (zone_start, zone_end) = if is_pinned {
            (0, pinned_count)
        } else {
            (pinned_count, entries.len())
        };
        cur_idx
            .checked_add_signed(delta)
            .is_some_and(|i| i >= zone_start && i < zone_end)
    }

    fn sync_group_menu_snapshot(&self) {
        let mut tab_to_group = HashMap::new();
        for t in &self.tabs {
            if let Some(gid) = t.group_id {
                tab_to_group.insert(t.id, gid);
            }
        }
        let groups = self
            .tab_groups
            .iter()
            .map(|g| (g.id, g.name.clone()))
            .collect();
        self.webview_factory
            .update_group_menu_snapshot(TabGroupMenuSnapshot {
                tab_to_group,
                groups,
            });
    }

    fn prune_empty_tab_groups(&mut self) {
        let mut active_gids: HashSet<u64> = HashSet::new();
        for tab in &self.tabs {
            if let Some(gid) = tab.group_id {
                active_gids.insert(gid);
            }
        }
        self.tab_groups.retain(|g| active_gids.contains(&g.id));
        self.anchors
            .borrow_mut()
            .group_pill_anchors
            .retain(|gid, _| active_gids.contains(gid));
        if let Some(popup) = &self.ext_popup {
            if let Some(rest) = popup.folder_name.strip_prefix("__tab_group_") {
                if let Some(gid_str) = rest.strip_suffix("__") {
                    if let Ok(gid) = gid_str.parse::<u64>() {
                        if !active_gids.contains(&gid) {
                            self.ext_popup = None;
                        }
                    }
                }
            }
        }
        self.sync_group_menu_snapshot();
    }

    fn create_tab_group_with_tab(&mut self, tab_id: u64) -> u64 {
        let gid = self.next_group_id;
        self.next_group_id += 1;
        let color_hex =
            TAB_GROUP_COLORS[((gid as usize).saturating_sub(1)) % TAB_GROUP_COLORS.len()]
                .to_string();
        let name = format!("Group {gid}");
        self.tab_groups.push(TabGroup {
            id: gid,
            name,
            color_hex,
            icon: theme::DEFAULT_TAB_GROUP_ICON.to_string(),
        });
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.pinned = false;
            tab.group_id = Some(gid);
        }
        self.prune_empty_tab_groups();
        self.sort_pinned_first();
        self.persist_session_tabs();
        gid
    }

    fn create_tab_group_with_two_tabs(
        &mut self,
        target_tab_id: u64,
        dragged_tab_id: u64,
    ) -> Option<u64> {
        if target_tab_id == dragged_tab_id {
            return None;
        }
        let target_valid = self
            .tabs
            .iter()
            .find(|t| t.id == target_tab_id)
            .is_some_and(|t| !t.pinned && t.group_id.is_none());
        let dragged_pos = self
            .tabs
            .iter()
            .position(|t| t.id == dragged_tab_id && !t.pinned && t.group_id.is_none())?;
        if !target_valid {
            return None;
        }

        let gid = self.next_group_id;
        self.next_group_id += 1;
        let color_hex =
            TAB_GROUP_COLORS[((gid as usize).saturating_sub(1)) % TAB_GROUP_COLORS.len()]
                .to_string();
        let name = format!("Group {gid}");
        self.tab_groups.push(TabGroup {
            id: gid,
            name,
            color_hex,
            icon: theme::DEFAULT_TAB_GROUP_ICON.to_string(),
        });

        let mut dragged = self.tabs.remove(dragged_pos);
        dragged.pinned = false;
        dragged.group_id = Some(gid);

        if let Some(target_pos) = self.tabs.iter().position(|t| t.id == target_tab_id) {
            self.tabs[target_pos].pinned = false;
            self.tabs[target_pos].group_id = Some(gid);
            self.tabs.insert((target_pos + 1).min(self.tabs.len()), dragged);
        } else {
            self.tabs.push(dragged);
        }

        self.prune_empty_tab_groups();
        self.sort_pinned_first();
        self.anchors.borrow_mut().strip_bounds_stale = true;
        self.persist_session_tabs();
        Some(gid)
    }

    fn add_tab_to_group(&mut self, tab_id: u64, group_id: u64) {
        if !self.tab_groups.iter().any(|g| g.id == group_id) {
            return;
        }
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let mut tab = self.tabs.remove(pos);
        tab.pinned = false;
        tab.group_id = Some(group_id);
        let insert_idx = self
            .tabs
            .iter()
            .rposition(|t| t.group_id == Some(group_id))
            .map(|i| i + 1)
            .unwrap_or_else(|| pos.min(self.tabs.len()));
        self.tabs.insert(insert_idx.min(self.tabs.len()), tab);
        self.prune_empty_tab_groups();
        self.sort_pinned_first();
        self.persist_session_tabs();
    }

    fn remove_tab_from_group(&mut self, tab_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.group_id = None;
        }
        self.prune_empty_tab_groups();
        self.persist_session_tabs();
    }

    fn ungroup_all_tabs(&mut self, group_id: u64) {
        for tab in &mut self.tabs {
            if tab.group_id == Some(group_id) {
                tab.group_id = None;
            }
        }
        self.prune_empty_tab_groups();
        self.persist_session_tabs();
    }

    fn close_tab_group(&mut self, group_id: u64, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.group_id == Some(group_id))
            .map(|t| t.id)
            .collect();
        for id in ids {
            self.close_tab(id, cx);
            if self.should_close_window || self.tabs.is_empty() {
                break;
            }
        }
        self.prune_empty_tab_groups();
    }

    fn toggle_tab_group_dropdown(
        &mut self,
        window: &Window,
        group_id: u64,
        anchor_logical: Option<Point<Pixels>>,
        autofocus_name: bool,
    ) {
        let popup_key = format!("__tab_group_{group_id}__");
        if self
            .ext_popup
            .as_ref()
            .is_some_and(|p| p.folder_name == popup_key)
        {
            self.ext_popup = None;
            return;
        }
        if let Some((prev_key, closed_at)) = self.last_ext_popup_closed.take() {
            if prev_key == popup_key && closed_at.elapsed() < Duration::from_millis(350) {
                return;
            }
        }
        self.ext_popup = None;

        let Some(group) = self.tab_groups.iter().find(|g| g.id == group_id).cloned() else {
            return;
        };
        let group_tabs: Vec<&TabState> = self
            .tabs
            .iter()
            .filter(|t| t.group_id == Some(group_id))
            .collect();
        if group_tabs.is_empty() {
            self.prune_empty_tab_groups();
            return;
        }

        let active_not_in_group = if !self.tabs.is_empty() {
            let at = self.active_tab();
            if at.group_id != Some(group_id) {
                Some(at.title.clone())
            } else {
                None
            }
        } else {
            None
        };

        let (mode, is_dark) = self.current_theme_flags(window);
        let html = build_tab_group_dropdown_html(
            &group,
            &group_tabs,
            self.active_tab_id,
            active_not_in_group.as_deref(),
            autofocus_name,
            is_dark,
        );

        let scale = window.scale_factor();
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let anchor = anchor_logical
            .or_else(|| self.anchors.borrow().group_pill_anchors.get(&group_id).copied())
            .unwrap_or_else(|| point(px(64.0), px(44.0)));

        let extra_add_h = if active_not_in_group.is_some() {
            38.0
        } else {
            0.0
        };
        let rows_h = (group_tabs.len() as f32) * 46.0;
        let menu_w_logical = 348.0_f32.min((vp_w - 24.0).max(260.0));
        let menu_h_logical = (176.0 + extra_add_h + rows_h)
            .clamp(248.0, 500.0)
            .min((vp_h - f32::from(anchor.y) - 16.0).max(248.0));

        let anchor_x_px = (f32::from(anchor.x) * scale).round() as i32;
        let anchor_y_px = (f32::from(anchor.y) * scale).round() as i32;
        let width_px = (menu_w_logical * scale).round() as i32;
        let height_px = (menu_h_logical * scale).round() as i32;

        match self.webview_factory.create_extension_popup_webview(
            &self.parent_handle,
            popup_key,
            PopupContent::Html(&html),
            anchor_x_px,
            anchor_y_px,
            width_px,
            height_px,
            PopupAlign::Left,
            mode,
            is_dark,
            self.tx.clone(),
        ) {
            Ok(popup) => {
                self.ext_popup = Some(popup);
            }
            Err(err) => {
                self.set_toast(format!("Tab group menu error: {err}"));
            }
        }
    }

    fn open_downloaded_file(&mut self, path: &str) {
        if let Err(err) = shell_open_file(std::path::Path::new(path)) {
            self.set_toast(err);
        }
    }

    fn reveal_downloaded_file(&mut self, path: &str) {
        let fallback = self.webview_factory.downloads_dir().to_path_buf();
        if let Err(err) = shell_reveal_in_folder(std::path::Path::new(path), &fallback) {
            self.set_toast(err);
        }
    }

    fn downloads_flyout_items_json(&self) -> String {
        let mut items: Vec<serde_json::Value> = Vec::new();
        for dl in self.downloads.iter().take(6) {
            let live = self
                .live_downloads
                .values()
                .find(|l| l.db_id == Some(dl.id))
                .or_else(|| self.live_downloads.values().find(|l| l.path == dl.path));
            let err_text = self.download_errors.get(&dl.id);
            let final_size = self.download_final_sizes.get(&dl.id).copied();

            let (status_kind, badge, detail, progress_pct, indeterminate, op_id, can_resume) =
                if let Some(l) = live {
                    let frac = l.progress_fraction();
                    let kind = if l.paused { "paused" } else { "active" };
                    let badge = if l.paused {
                        "Paused".to_string()
                    } else if let Some(f) = frac {
                        format!("{:.0}%", f * 100.0)
                    } else {
                        "Active".to_string()
                    };
                    (
                        kind,
                        badge,
                        l.summary_line(),
                        frac.map(|f| (f * 100.0).clamp(0.0, 100.0)),
                        frac.is_none(),
                        Some(l.download_id),
                        l.can_resume,
                    )
                } else {
                    match dl.status {
                        DownloadStatus::Completed => {
                            let sz_txt = final_size
                                .or_else(|| std::fs::metadata(&dl.path).ok().map(|m| m.len()))
                                .filter(|&s| s > 0)
                                .map(format_bytes);
                            let detail = match sz_txt {
                                Some(sz) => format!("Completed • {sz}"),
                                None => "Completed".to_string(),
                            };
                            ("done", "Done".to_string(), detail, None, false, None, false)
                        }
                        DownloadStatus::InProgress => (
                            "active",
                            "Active".to_string(),
                            "Downloading...".to_string(),
                            None,
                            true,
                            None,
                            false,
                        ),
                        DownloadStatus::Failed => {
                            let is_cancelled = err_text
                                .map(|s| s.eq_ignore_ascii_case("Cancelled"))
                                .unwrap_or(false);
                            let (kind, badge) = if is_cancelled {
                                ("cancelled", "Cancelled".to_string())
                            } else {
                                ("failed", "Failed".to_string())
                            };
                            let detail = err_text
                                .cloned()
                                .unwrap_or_else(|| "Download interrupted".to_string());
                            (kind, badge, detail, None, false, None, false)
                        }
                    }
                };

            let accel_streams = live.and_then(|l| l.accelerated_streams);
            items.push(serde_json::json!({
                "id": dl.id,
                "filename": dl.filename,
                "path": dl.path,
                "status": status_kind,
                "badge": badge,
                "detail": detail,
                "progress": progress_pct,
                "indeterminate": indeterminate,
                "op_id": op_id,
                "can_resume": can_resume,
                "accel_streams": accel_streams,
            }));
        }
        serde_json::to_string(&items)
            .unwrap_or_else(|_| "[]".to_string())
            .replace("</", "<\\/")
    }

    fn push_downloads_flyout_update(&self) {
        if let Some(popup) = &self.ext_popup {
            if popup.folder_name == DOWNLOADS_FLYOUT_ID {
                let items_json = self.downloads_flyout_items_json();
                popup.eval_js(&format!(
                    "window.__updateDownloads && window.__updateDownloads({items_json});"
                ));
            }
        }
    }

    fn open_downloads_flyout(&mut self, window: &Window) {
        if self.active_panel == Some(SideTool::Downloads) {
            return;
        }
        if self
            .ext_popup
            .as_ref()
            .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
        {
            self.push_downloads_flyout_update();
            return;
        }
        let (mode, is_dark) = self.current_theme_flags(window);
        let items_json = self.downloads_flyout_items_json();
        let html = build_downloads_flyout_html(&items_json, is_dark);

        let scale = window.scale_factor();
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let anchor_y_logical = self
            .anchors
            .borrow()
            .last_central_phys
            .map(|(_, y, _, _)| (y as f32 / scale.max(1.0)) + 6.0)
            .unwrap_or(92.0);
        let anchor_x_logical = (vp_w - 14.0).max(200.0);

        let item_count = self.downloads.len().clamp(1, 3) as f32;
        let flyout_w_logical = 368.0_f32.min((vp_w - 24.0).max(280.0));
        let flyout_h_logical = (76.0 + item_count * 122.0)
            .clamp(198.0, 446.0)
            .min((vp_h - anchor_y_logical - 20.0).max(198.0));

        let anchor_x_px = (anchor_x_logical * scale).round() as i32;
        let anchor_y_px = (anchor_y_logical * scale).round() as i32;
        let width_px = (flyout_w_logical * scale).round() as i32;
        let height_px = (flyout_h_logical * scale).round() as i32;

        self.ext_popup = None;
        self.last_ext_popup_closed = None;
        match self.webview_factory.create_extension_popup_webview(
            &self.parent_handle,
            DOWNLOADS_FLYOUT_ID.to_string(),
            PopupContent::Html(&html),
            anchor_x_px,
            anchor_y_px,
            width_px,
            height_px,
            PopupAlign::Right,
            mode,
            is_dark,
            self.tx.clone(),
        ) {
            Ok(popup) => {
                self.ext_popup = Some(popup);
            }
            Err(err) => {
                self.set_toast(format!("Downloads flyout error: {err}"));
            }
        }
    }

    fn open_tab_context_menu(
        &mut self,
        window: &Window,
        tab_id: u64,
        anchor_logical: Point<Pixels>,
    ) {
        let popup_key = format!("__tab_ctx_{tab_id}__");
        self.ext_popup = None;
        self.last_ext_popup_closed = None;

        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let group_counts: Vec<(TabGroup, usize)> = self
            .tab_groups
            .iter()
            .map(|g| {
                let c = self
                    .tabs
                    .iter()
                    .filter(|t| t.group_id == Some(g.id))
                    .count();
                (g.clone(), c)
            })
            .filter(|(_, c)| *c > 0)
            .collect();

        let (mode, is_dark) = self.current_theme_flags(window);
        let can_move_left = self.can_move_tab_by_offset(tab_id, -1);
        let can_move_right = self.can_move_tab_by_offset(tab_id, 1);
        let html = build_tab_context_menu_html(
            tab,
            &group_counts,
            can_move_left,
            can_move_right,
            is_dark,
        );

        let scale = window.scale_factor();
        let vp_h = f32::from(window.viewport_size().height);
        let group_rows_h = if group_counts.is_empty() {
            0.0
        } else {
            24.0 + (group_counts.len() as f32) * 32.0
        };
        let menu_w_logical = 244.0_f32;
        let menu_h_logical = (232.0 + group_rows_h)
            .clamp(232.0, 440.0)
            .min((vp_h - f32::from(anchor_logical.y) - 16.0).max(232.0));

        let anchor_x_px = (f32::from(anchor_logical.x) * scale).round() as i32;
        let anchor_y_px = (f32::from(anchor_logical.y) * scale).round() as i32;
        let width_px = (menu_w_logical * scale).round() as i32;
        let height_px = (menu_h_logical * scale).round() as i32;

        match self.webview_factory.create_extension_popup_webview(
            &self.parent_handle,
            popup_key,
            PopupContent::Html(&html),
            anchor_x_px,
            anchor_y_px,
            width_px,
            height_px,
            PopupAlign::Left,
            mode,
            is_dark,
            self.tx.clone(),
        ) {
            Ok(popup) => {
                self.ext_popup = Some(popup);
            }
            Err(err) => {
                self.set_toast(format!("Tab menu error: {err}"));
            }
        }
    }

    fn load_extension_into_profile(&self, folder: &std::path::Path, folder_name: &str) -> bool {
        for tab in &self.tabs {
            if !tab.incognito {
                if let Some(wv) = &tab.webview {
                    let _ = self.extensions.load_into_webview(
                        &wv.raw_webview(),
                        folder,
                        folder_name.to_string(),
                        self.tx.clone(),
                    );
                    return true;
                }
            }
        }
        false
    }

    fn sync_extensions_from_profile(&self) {
        for tab in &self.tabs {
            if !tab.incognito {
                if let Some(wv) = &tab.webview {
                    let _ = self
                        .extensions
                        .sync_profile_extensions(&wv.raw_webview(), self.tx.clone());
                    break;
                }
            }
        }
    }

    fn open_extension_page(&mut self, url: &str, cx: &mut Context<Self>) {
        self.ext_popup = None;
        let base = url.split('?').next().unwrap_or(url);
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|t| !t.incognito && t.url.split('?').next().unwrap_or(&t.url) == base)
            .map(|t| t.id)
        {
            self.switch_to_tab(existing, cx);
            if self.active_tab().url != url {
                self.navigate_active_tab(url, cx);
            } else if let Some(wv) = &self.active_tab().webview {
                wv.reload();
            }
        } else {
            self.open_tab(url, false, true, cx);
        }
    }

    fn toggle_extension_popup(
        &mut self,
        window: &Window,
        folder_name: &str,
        url: &str,
        anchor_logical: Option<Point<Pixels>>,
    ) {
        if self
            .ext_popup
            .as_ref()
            .is_some_and(|p| p.folder_name == folder_name)
        {
            self.ext_popup = None;
            return;
        }
        if let Some((prev_folder, closed_at)) = self.last_ext_popup_closed.take() {
            if prev_folder == folder_name && closed_at.elapsed() < Duration::from_millis(350) {
                return;
            }
        }
        self.ext_popup = None;

        let scale = window.scale_factor();
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let anchor = anchor_logical
            .or_else(|| {
                let a = self.anchors.borrow();
                a.ext_toolbar_anchors
                    .get(folder_name)
                    .copied()
                    .or(a.ext_stack_anchor)
            })
            .unwrap_or_else(|| point(px((vp_w - 16.0).max(400.0)), px(84.0)));

        let popup_w_logical = 376.0_f32.min((vp_w - 24.0).max(300.0));
        let popup_h_logical = 548.0_f32.min((vp_h - f32::from(anchor.y) - 16.0).max(320.0));
        let anchor_x_px = (f32::from(anchor.x) * scale).round() as i32;
        let anchor_y_px = (f32::from(anchor.y) * scale).round() as i32;
        let width_px = (popup_w_logical * scale).round() as i32;
        let height_px = (popup_h_logical * scale).round() as i32;

        let (mode, is_dark) = self.current_theme_flags(window);
        match self.webview_factory.create_extension_popup_webview(
            &self.parent_handle,
            folder_name.to_string(),
            PopupContent::Url(url),
            anchor_x_px,
            anchor_y_px,
            width_px,
            height_px,
            PopupAlign::Right,
            mode,
            is_dark,
            self.tx.clone(),
        ) {
            Ok(popup) => {
                self.ext_popup = Some(popup);
            }
            Err(err) => {
                self.set_toast(format!("Popup failed ({err})"));
            }
        }
    }

    fn is_extension_pinned(&self, folder_name: &str) -> bool {
        self.settings
            .pinned_extensions
            .iter()
            .any(|f| f == folder_name)
    }

    fn toggle_pin_extension(&mut self, folder_name: &str) {
        if let Some(pos) = self
            .settings
            .pinned_extensions
            .iter()
            .position(|f| f == folder_name)
        {
            self.settings.pinned_extensions.remove(pos);
        } else {
            self.settings.pinned_extensions.push(folder_name.to_string());
        }
        let _ = self.db.save_settings(&self.settings);
    }

    fn toggle_extensions_stack_menu(
        &mut self,
        window: &Window,
        anchor_logical: Option<Point<Pixels>>,
    ) {
        if self
            .ext_popup
            .as_ref()
            .is_some_and(|p| p.folder_name == EXT_STACK_MENU_ID)
        {
            self.ext_popup = None;
            return;
        }
        if let Some((prev_folder, closed_at)) = self.last_ext_popup_closed.take() {
            if prev_folder == EXT_STACK_MENU_ID && closed_at.elapsed() < Duration::from_millis(350)
            {
                return;
            }
        }
        self.ext_popup = None;

        let (mode, is_dark) = self.current_theme_flags(window);
        let user_exts: Vec<&InstalledExtension> = self
            .installed_extensions
            .iter()
            .filter(|e| !e.is_builtin)
            .collect();
        let html = build_extensions_stack_menu_html(
            &user_exts,
            &self.disabled_ext_folders,
            &self.settings.pinned_extensions,
            &self.ext_badges,
            is_dark,
        );

        let scale = window.scale_factor();
        let vp = window.viewport_size();
        let vp_w = f32::from(vp.width);
        let vp_h = f32::from(vp.height);
        let anchor = anchor_logical
            .or_else(|| self.anchors.borrow().ext_stack_anchor)
            .unwrap_or_else(|| point(px((vp_w - 16.0).max(360.0)), px(84.0)));

        let rows_h = if user_exts.is_empty() {
            102.0_f32
        } else {
            (user_exts.len() as f32) * 52.0
        };
        let menu_w_logical = 320.0_f32.min((vp_w - 24.0).max(260.0));
        let menu_h_logical = (98.0 + rows_h)
            .clamp(176.0, 440.0)
            .min((vp_h - f32::from(anchor.y) - 16.0).max(176.0));

        let anchor_x_px = (f32::from(anchor.x) * scale).round() as i32;
        let anchor_y_px = (f32::from(anchor.y) * scale).round() as i32;
        let width_px = (menu_w_logical * scale).round() as i32;
        let height_px = (menu_h_logical * scale).round() as i32;

        match self.webview_factory.create_extension_popup_webview(
            &self.parent_handle,
            EXT_STACK_MENU_ID.to_string(),
            PopupContent::Html(&html),
            anchor_x_px,
            anchor_y_px,
            width_px,
            height_px,
            PopupAlign::Right,
            mode,
            is_dark,
            self.tx.clone(),
        ) {
            Ok(popup) => {
                self.ext_popup = Some(popup);
            }
            Err(_) => {
                self.toggle_panel(SideTool::Extensions, None);
            }
        }
    }

    fn ensure_ext_icon_image(&mut self, ext: &InstalledExtension) -> Option<Arc<RenderImage>> {
        if let Some(cached) = self.ext_icon_images.get(&ext.folder_name) {
            return cached.clone();
        }
        let loaded = ext
            .manifest
            .best_icon_rel_path()
            .and_then(|rel| std::fs::read(ext.path.join(rel)).ok())
            .and_then(|bytes| image::load_from_memory(&bytes).ok())
            .and_then(|dyn_img| {
                let rgba = dyn_img.to_rgba8();
                rgba_to_render_image(rgba.as_raw(), rgba.width(), rgba.height())
            });
        self.ext_icon_images
            .insert(ext.folder_name.clone(), loaded.clone());
        loaded
    }

    fn start_store_extension_install(&mut self, tab_id: Option<u64>, spec: String) {
        if self.ext_installing {
            self.set_toast("Extension install already in progress...");
            return;
        }
        self.ext_installing = true;
        self.set_toast("Downloading & unpacking extension...");
        let mgr = self.extensions.clone();
        let (tx, rx) = mpsc::channel();
        self.ext_install_rx = Some(rx);
        std::thread::spawn(move || {
            let res = mgr.download_and_install_store_extension(&spec);
            let _ = tx.send((tab_id, res));
        });
    }

    fn process_events(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let mut pending_store_installs: Vec<(Option<u64>, String)> = Vec::new();
        let events: Vec<BrowserEvent> = self.rx.try_iter().collect();
        if !events.is_empty() {
            changed = true;
        }
        for ev in events {
            match ev {
                BrowserEvent::PageLoad {
                    tab_id,
                    started,
                    url,
                } => {
                    let mut need_sync = false;
                    let mut need_persist = false;
                    let refresh_history = self.active_panel == Some(SideTool::History);
                    let hist_q = if refresh_history {
                        self.history_filter_input.read(cx).text().to_string()
                    } else {
                        String::new()
                    };
                    let current_is_dark = self
                        .applied_theme_state
                        .map(|(_, d)| d)
                        .unwrap_or(true);
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.loading = started;
                        if !url.is_empty() && url != "about:blank" {
                            tab.url = url.clone();
                            if !started {
                                if let Some(wv) = &tab.webview {
                                    wv.apply_content_theme_script(current_is_dark);
                                    if let Some(js) = self.shields.cosmetic_script_for_url(&url) {
                                        wv.eval_js(&js);
                                    }
                                }
                            }
                        }
                        if tab.id == self.active_tab_id {
                            need_sync = true;
                        }
                        if !started && !url.is_empty() && url != "about:blank" {
                            tab.committed_document = true;
                            if !tab.incognito {
                                let _ = self.db.record_history(&tab.title, &url);
                                if refresh_history {
                                    self.history = self.db.list_history(&hist_q, 150);
                                }
                                need_persist = true;
                            }
                        }
                    }
                    if need_sync {
                        self.sync_omnibox_from_active(Some(window), cx);
                    }
                    if need_persist {
                        self.persist_session_tabs();
                    }
                }
                BrowserEvent::UrlChanged { tab_id, url } => {
                    let mut need_sync = false;
                    let mut need_persist = false;
                    let refresh_history = self.active_panel == Some(SideTool::History);
                    let hist_q = if refresh_history {
                        self.history_filter_input.read(cx).text().to_string()
                    } else {
                        String::new()
                    };
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if !url.is_empty() && url != "about:blank" && tab.url != url {
                            let host_changed = extract_host(&tab.url) != extract_host(&url);
                            tab.url = url.clone();
                            if host_changed {
                                if let Some(js) = self.shields.cosmetic_script_for_url(&url) {
                                    if let Some(wv) = &tab.webview {
                                        wv.eval_js(&js);
                                    }
                                }
                            }
                            if tab.id == self.active_tab_id {
                                need_sync = true;
                            }
                            if !tab.incognito {
                                let _ = self.db.record_history(&tab.title, &url);
                                if refresh_history {
                                    self.history = self.db.list_history(&hist_q, 150);
                                }
                                need_persist = true;
                            }
                        }
                    }
                    if need_sync {
                        self.sync_omnibox_from_active(Some(window), cx);
                    }
                    if need_persist {
                        self.persist_session_tabs();
                    }
                }
                BrowserEvent::TitleChanged { tab_id, title } => {
                    let mut need_persist = false;
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        let clean = title.trim();
                        if !clean.is_empty() && tab.title != clean {
                            tab.title = clean.to_string();
                            if !tab.incognito && tab.url != NEWTAB_URL && !tab.url.is_empty() {
                                let _ = self.db.record_history(&tab.title, &tab.url);
                                need_persist = true;
                            }
                        }
                    }
                    if need_persist {
                        self.persist_session_tabs();
                    }
                }
                BrowserEvent::OpenNewTab { url, opener_tab_id } => {
                    let incog = opener_tab_id
                        .and_then(|oid| self.tabs.iter().find(|t| t.id == oid))
                        .is_some_and(|t| t.incognito);
                    self.open_tab(&url, incog, true, cx);
                }
                BrowserEvent::AttachedPopupTabReady => {
                    self.adopt_attached_popup_tabs(cx);
                }
                BrowserEvent::OpenLinkInNewWindow { url, opener_tab_id } => {
                    let incog = opener_tab_id
                        .and_then(|oid| self.tabs.iter().find(|t| t.id == oid))
                        .is_some_and(|t| t.incognito);
                    let shared_env = self.webview_factory.shared_env();
                    window.defer(cx, move |_window, cx| {
                        open_browser_window(Some((url, incog)), shared_env, true, cx);
                    });
                }
                BrowserEvent::OpenLinkInGroup {
                    url,
                    opener_tab_id,
                    group_id,
                } => {
                    let incog = self
                        .tabs
                        .iter()
                        .find(|t| t.id == opener_tab_id)
                        .is_some_and(|t| t.incognito);
                    if let Some(gid) = group_id {
                        self.open_tab_in_group(&url, incog, true, Some(gid), cx);
                    } else {
                        self.open_tab(&url, incog, true, cx);
                        let new_tid = self.active_tab_id;
                        let gid = self.create_tab_group_with_tab(new_tid);
                        self.pending_group_dropdown = Some((gid, None, true));
                    }
                }
                BrowserEvent::RequestBlocked { tab_id, .. } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.blocked_count += 1;
                    }
                }
                BrowserEvent::AccelProbeFinished {
                    download_id,
                    result,
                } => {
                    finalize_accel_probe(download_id, result, self.tx.clone());
                }
                BrowserEvent::DownloadStarted {
                    download_id,
                    tab_id,
                    url,
                    filename,
                    path,
                    total_bytes,
                    accelerated_streams,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.committed_document {
                            tab.loading = false;
                        }
                    }
                    *self.active_download_counts.entry(tab_id).or_insert(0) += 1;
                    let db_id = self.db.insert_download(&filename, &url, &path).ok();
                    let now = Instant::now();
                    self.live_downloads.insert(
                        download_id,
                        LiveDownloadState {
                            download_id,
                            db_id,
                            tab_id,
                            filename: filename.clone(),
                            path: path.clone(),
                            bytes_received: 0,
                            total_bytes,
                            started_at: now,
                            last_sample_at: now,
                            last_sample_bytes: 0,
                            speed_bps: 0.0,
                            paused: false,
                            can_resume: accelerated_streams.is_some(),
                            accelerated_streams,
                        },
                    );
                    self.downloads = self.db.list_downloads();
                    if let Some(streams) = accelerated_streams {
                        self.set_toast(format!("Downloading {filename} (⚡ {streams}×)"));
                    } else {
                        self.set_toast(format!("Downloading {filename}"));
                    }

                    // If a `target="_blank"` / `window.open` popup tab immediately started a file
                    // download without ever committing a web document, hide its WebView2 in the
                    // background until the download completes and return focus to the opener tab.
                    let should_reclaim_popup = self.tabs.len() > 1
                        && self.tabs.iter().any(|t| {
                            t.id == tab_id
                                && t.created_as_popup
                                && !t.committed_document
                                && t.opened_at.elapsed() < Duration::from_secs(20)
                        });
                    if should_reclaim_popup {
                        if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
                            let mut removed = self.tabs.remove(pos);
                            let opener_id = removed.opener_tab_id;
                            if let Some(mut wv) = removed.webview.take() {
                                wv.set_visible_cached(false);
                                self.background_download_webviews.push((tab_id, wv));
                            }
                            self.prune_empty_tab_groups();
                            self.sync_group_menu_snapshot();
                            if self.active_tab_id == tab_id {
                                let fallback_id = opener_id
                                    .filter(|oid| self.tabs.iter().any(|t| t.id == *oid))
                                    .or_else(|| {
                                        compute_next_active_tab_index_after_close(
                                            pos,
                                            self.tabs.len(),
                                        )
                                        .and_then(|idx| self.tabs.get(idx).map(|t| t.id))
                                    });
                                if let Some(next_id) = fallback_id {
                                    self.switch_to_tab(next_id, cx);
                                }
                            }
                        }
                    }

                    if self.active_panel != Some(SideTool::Downloads) {
                        if self
                            .ext_popup
                            .as_ref()
                            .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
                        {
                            self.push_downloads_flyout_update();
                        } else if self.ext_popup.is_none() {
                            self.pending_downloads_flyout = true;
                        }
                    }
                }
                BrowserEvent::DownloadProgress {
                    download_id,
                    bytes_received,
                    total_bytes,
                    can_resume,
                    paused,
                    ..
                } => {
                    if let Some(live) = self.live_downloads.get_mut(&download_id) {
                        let now = Instant::now();
                        if paused {
                            live.speed_bps = 0.0;
                            live.last_sample_at = now;
                            live.last_sample_bytes = bytes_received;
                        } else {
                            let elapsed = now.duration_since(live.last_sample_at).as_secs_f64();
                            if elapsed >= 0.25 && bytes_received >= live.last_sample_bytes {
                                let inst_bps =
                                    (bytes_received - live.last_sample_bytes) as f64 / elapsed;
                                live.speed_bps = if live.speed_bps <= 0.0 {
                                    inst_bps
                                } else {
                                    live.speed_bps * 0.65 + inst_bps * 0.35
                                };
                                live.last_sample_at = now;
                                live.last_sample_bytes = bytes_received;
                            } else if live.last_sample_bytes == 0 && bytes_received > 0 {
                                let since_start =
                                    now.duration_since(live.started_at).as_secs_f64().max(0.05);
                                live.speed_bps = bytes_received as f64 / since_start;
                            }
                        }
                        live.bytes_received = bytes_received;
                        if let Some(tot) = total_bytes {
                            live.total_bytes = Some(tot);
                        }
                        live.can_resume = can_resume;
                        live.paused = paused;
                    }
                    self.push_downloads_flyout_update();
                }
                BrowserEvent::DownloadCompleted {
                    download_id,
                    tab_id,
                    url,
                    path,
                    bytes_received,
                    total_bytes,
                    success,
                    canceled,
                    error_reason,
                } => {
                    let live = self.live_downloads.remove(&download_id);
                    let remaining = if let Some(cnt) = self.active_download_counts.get_mut(&tab_id) {
                        *cnt = cnt.saturating_sub(1);
                        *cnt
                    } else {
                        0
                    };
                    if remaining == 0 {
                        self.active_download_counts.remove(&tab_id);
                        self.background_download_webviews.retain(|(tid, _)| *tid != tab_id);
                    }
                    if let Some(db_id) = live.as_ref().and_then(|l| l.db_id) {
                        let _ = self
                            .db
                            .complete_download_by_id(db_id, path.as_deref(), success);
                        let final_sz = bytes_received.max(total_bytes.unwrap_or(0));
                        if final_sz > 0 {
                            self.download_final_sizes.insert(db_id, final_sz);
                        }
                        if !success {
                            let err = if canceled {
                                "Cancelled".to_string()
                            } else {
                                error_reason
                                    .clone()
                                    .unwrap_or_else(|| "Download interrupted".to_string())
                            };
                            self.download_errors.insert(db_id, err);
                        }
                    } else {
                        let _ = self.db.complete_download(&url, path.as_deref(), success);
                    }
                    self.downloads = self.db.list_downloads();
                    self.push_downloads_flyout_update();
                    if success {
                        let done_name = path
                            .as_deref()
                            .and_then(|p| std::path::Path::new(p).file_name())
                            .and_then(|s| s.to_str())
                            .or_else(|| live.as_ref().map(|l| l.filename.as_str()))
                            .unwrap_or("file");
                        self.set_toast(format!("Downloaded {done_name}"));
                    } else if canceled {
                        self.set_toast("Download cancelled");
                    } else if let Some(reason) = error_reason {
                        self.set_toast(format!("Download failed: {reason}"));
                    } else {
                        self.set_toast("Download failed");
                    }
                }
                BrowserEvent::InstallExtensionSpec { tab_id, spec } => {
                    pending_store_installs.push((Some(tab_id), spec));
                }
                BrowserEvent::ExtensionLoaded {
                    folder_name,
                    name,
                    webview2_id,
                    error,
                } => {
                    if let Some(err) = error {
                        self.set_toast(format!("WebView2 could not load {name}: {err}"));
                    } else {
                        let mut popup_to_open: Option<String> = None;
                        let mut display_name = name.clone();
                        let active_host = if !self.tabs.is_empty() {
                            let h = extract_host(&self.active_tab().url);
                            if h.is_empty() { None } else { Some(h) }
                        } else {
                            None
                        };

                        if let Some(ext) = self
                            .installed_extensions
                            .iter_mut()
                            .find(|e| e.folder_name == folder_name)
                        {
                            if let Some(id) = webview2_id.clone() {
                                ext.webview2_id = Some(id);
                            }
                            ext.enabled = true;
                            display_name = ext.manifest.name.clone();
                            popup_to_open = ext.popup_url(active_host.as_deref());
                        }
                        self.disabled_ext_folders.remove(&folder_name);
                        self.sync_extensions_from_profile();

                        if !self.tabs.is_empty() {
                            let tab = self.active_tab();
                            if !tab.incognito
                                && (tab.url.starts_with("http://")
                                    || tab.url.starts_with("https://"))
                            {
                                if let Some(wv) = &tab.webview {
                                    wv.reload();
                                }
                            }
                        }

                        if let Some(url) = popup_to_open {
                            self.pending_ext_popup = Some((folder_name, url, None));
                            self.set_toast(format!(
                                "{display_name} active — click its toolbar icon anytime"
                            ));
                        } else {
                            self.set_toast(format!(
                                "{display_name} loaded in WebView2 — active tab reloaded"
                            ));
                        }
                    }
                }
                BrowserEvent::CloseExtensionPopup => {
                    self.ext_popup = None;
                }
                BrowserEvent::ExtensionMenuLaunch { folder_name } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    let active_host = if !self.tabs.is_empty() {
                        let h = extract_host(&self.active_tab().url);
                        if h.is_empty() { None } else { Some(h) }
                    } else {
                        None
                    };
                    if let Some(ext) = self
                        .installed_extensions
                        .iter()
                        .find(|e| e.folder_name == folder_name)
                        .cloned()
                    {
                        if self.disabled_ext_folders.contains(&ext.folder_name) {
                            self.active_panel = Some(SideTool::Extensions);
                            self.set_toast(format!(
                                "{} is disabled — enable it in Extensions",
                                ext.manifest.name
                            ));
                        } else if let Some(url) = ext.popup_url(active_host.as_deref()) {
                            self.pending_ext_popup = Some((ext.folder_name, url, None));
                        } else if let Some(url) = ext.options_url() {
                            self.open_extension_page(&url, cx);
                        } else {
                            self.active_panel = Some(SideTool::Extensions);
                            self.set_toast(format!(
                                "{} runs automatically on pages (no popup)",
                                ext.manifest.name
                            ));
                        }
                    }
                }
                BrowserEvent::ExtensionMenuTogglePin { folder_name } => {
                    self.toggle_pin_extension(&folder_name);
                }
                BrowserEvent::ExtensionMenuManage => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    self.active_panel = Some(SideTool::Extensions);
                }
                BrowserEvent::TabGroupSelectTab { tab_id } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    if self.tabs.iter().any(|t| t.id == tab_id) {
                        self.switch_to_tab(tab_id, cx);
                    }
                }
                BrowserEvent::TabGroupCloseTab { tab_id } => {
                    self.close_tab(tab_id, cx);
                }
                BrowserEvent::TabGroupUngroupTab { tab_id } => {
                    self.remove_tab_from_group(tab_id);
                }
                BrowserEvent::TabGroupNewTab { group_id } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    let home = self.settings.home_url.clone();
                    self.open_tab_in_group(&home, false, true, Some(group_id), cx);
                }
                BrowserEvent::TabGroupAddActive { group_id } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    if !self.tabs.is_empty() {
                        let active_id = self.active_tab_id;
                        self.add_tab_to_group(active_id, group_id);
                        self.pending_group_dropdown = Some((group_id, None, false));
                    }
                }
                BrowserEvent::TabGroupRename { group_id, name } => {
                    let clean = name.trim();
                    if !clean.is_empty() {
                        if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
                            g.name = clean.chars().take(28).collect();
                        }
                        self.sync_group_menu_snapshot();
                        self.persist_session_tabs();
                    }
                }
                BrowserEvent::TabGroupRecolor {
                    group_id,
                    color_hex,
                } => {
                    if color_hex.starts_with('#') && color_hex.len() == 7 {
                        if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
                            g.color_hex = color_hex;
                        }
                        self.persist_session_tabs();
                    }
                }
                BrowserEvent::TabGroupSetIcon { group_id, icon } => {
                    let normalized = theme::find_tab_group_icon(&icon).key.to_string();
                    if let Some(g) = self.tab_groups.iter_mut().find(|g| g.id == group_id) {
                        g.icon = normalized;
                    }
                    self.persist_session_tabs();
                }
                BrowserEvent::TabGroupUngroupAll { group_id } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    self.ungroup_all_tabs(group_id);
                }
                BrowserEvent::TabGroupCloseAll { group_id } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    self.close_tab_group(group_id, cx);
                }
                BrowserEvent::TabGroupReorderTab {
                    group_id,
                    tab_id,
                    target_index,
                } => {
                    self.reorder_tab_in_group(group_id, tab_id, target_index);
                }
                BrowserEvent::TabContextAction {
                    tab_id,
                    action,
                    group_id,
                } => {
                    self.ext_popup = None;
                    self.last_ext_popup_closed = None;
                    match action.as_str() {
                        "new_group" => {
                            let gid = self.create_tab_group_with_tab(tab_id);
                            self.pending_group_dropdown = Some((gid, None, true));
                        }
                        "add_to_group" => {
                            if let Some(gid) = group_id {
                                self.add_tab_to_group(tab_id, gid);
                                self.pending_group_dropdown = Some((gid, None, false));
                            }
                        }
                        "move_left" => {
                            self.move_tab_by_offset(tab_id, -1);
                        }
                        "move_right" => {
                            self.move_tab_by_offset(tab_id, 1);
                        }
                        "pin" => {
                            if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                                t.pinned = !t.pinned;
                                if t.pinned {
                                    t.group_id = None;
                                }
                            }
                            self.prune_empty_tab_groups();
                            self.sort_pinned_first();
                            self.persist_session_tabs();
                        }
                        "mute" => {
                            if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                                t.muted = !t.muted;
                                if let Some(wv) = &t.webview {
                                    wv.set_muted(t.muted);
                                }
                            }
                        }
                        "duplicate" => {
                            if let Some((u, incog, gid)) = self
                                .tabs
                                .iter()
                                .find(|t| t.id == tab_id)
                                .map(|t| (t.url.clone(), t.incognito, t.group_id))
                            {
                                self.open_tab_in_group(&u, incog, true, gid, cx);
                            }
                        }
                        "close" => {
                            self.close_tab(tab_id, cx);
                        }
                        _ => {}
                    }
                }
                BrowserEvent::DownloadsFlyoutAction {
                    action,
                    download_id,
                    path,
                } => match action.as_str() {
                    "pause" => {
                        if let Some(op_id) = download_id {
                            if pause_download_operation(op_id) {
                                if let Some(state) = self.live_downloads.get_mut(&op_id) {
                                    state.paused = true;
                                    state.speed_bps = 0.0;
                                }
                                self.push_downloads_flyout_update();
                            }
                        }
                    }
                    "resume" => {
                        if let Some(op_id) = download_id {
                            if resume_download_operation(op_id) {
                                if let Some(state) = self.live_downloads.get_mut(&op_id) {
                                    state.paused = false;
                                    state.last_sample_at = Instant::now();
                                    state.last_sample_bytes = state.bytes_received;
                                }
                                self.push_downloads_flyout_update();
                            }
                        }
                    }
                    "cancel" => {
                        if let Some(op_id) = download_id {
                            let _ = cancel_download_operation(op_id);
                            self.push_downloads_flyout_update();
                        }
                    }
                    "open_file" => {
                        if let Some(p) = path {
                            self.open_downloaded_file(&p);
                        }
                    }
                    "open_folder" => {
                        if let Some(p) = path {
                            self.reveal_downloaded_file(&p);
                        }
                    }
                    "open_downloads_dir" => {
                        let dir = self.webview_factory.downloads_dir().display().to_string();
                        self.reveal_downloaded_file(&dir);
                    }
                    "open_all" => {
                        self.ext_popup = None;
                        self.last_ext_popup_closed = None;
                        self.active_panel = Some(SideTool::Downloads);
                    }
                    _ => {}
                },
                BrowserEvent::ExtensionBadge {
                    folder_name,
                    ext_name,
                    text,
                    color,
                    state,
                    detail,
                } => {
                    let resolved_folder = folder_name.or_else(|| {
                        ext_name.as_deref().and_then(|nm| {
                            self.installed_extensions
                                .iter()
                                .find(|e| e.manifest.name.eq_ignore_ascii_case(nm))
                                .map(|e| e.folder_name.clone())
                        })
                    });
                    if let Some(folder) = resolved_folder {
                        self.ext_badges.insert(
                            folder,
                            ExtensionBadgeState {
                                text,
                                color_rgb: parse_hex_rgb(&color, (100, 116, 139)),
                                state,
                                detail,
                            },
                        );
                    }
                }
                BrowserEvent::ExtensionsSynced { entries } => {
                    for ext in &mut self.installed_extensions {
                        let matched = entries.iter().find(|(nm, id, _)| {
                            ext.webview2_id.as_deref() == Some(id.as_str())
                                || nm.eq_ignore_ascii_case(&ext.manifest.name)
                        });
                        if let Some((_, id, is_en)) = matched {
                            ext.webview2_id = Some(id.clone());
                            ext.enabled = *is_en;
                            if *is_en {
                                self.disabled_ext_folders.remove(&ext.folder_name);
                            } else {
                                self.disabled_ext_folders.insert(ext.folder_name.clone());
                            }
                        }
                    }
                }
                BrowserEvent::IpcMessage { tab_id, body } => {
                    if let Ok(msg) = serde_json::from_str::<ContentIpcMessage>(&body) {
                        match msg {
                            ContentIpcMessage::ZapperRule { domain, selector } => {
                                if !selector.trim().is_empty() {
                                    let rule_str = if domain.is_empty() {
                                        format!("##{}", selector.trim())
                                    } else {
                                        format!("{}##{}", domain.trim(), selector.trim())
                                    };
                                    let _ = self.db.add_custom_filter(&rule_str);
                                    self.custom_filters = self.db.list_custom_filters();
                                    self.shields
                                        .rebuild_with_custom_filters(self.custom_filters.clone());
                                    self.set_toast(format!("Added Zapper rule: {rule_str}"));
                                }
                            }
                            ContentIpcMessage::CosmeticProbe { url, classes, ids } => {
                                if let Some(js) =
                                    self.shields.dynamic_cosmetic_script(&url, &classes, &ids)
                                {
                                    if let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) {
                                        if let Some(wv) = &tab.webview {
                                            wv.eval_js(&js);
                                        }
                                    }
                                }
                            }
                            ContentIpcMessage::InstallStoreExt { store, ext_id } => {
                                let clean_id = ext_id.trim();
                                if !clean_id.is_empty() {
                                    let prefix = if store.eq_ignore_ascii_case("edge") {
                                        "edge"
                                    } else {
                                        "chrome"
                                    };
                                    pending_store_installs
                                        .push((Some(tab_id), format!("{prefix}:{clean_id}")));
                                }
                            }
                        }
                    }
                }
            }
        }

        for (tid, spec) in pending_store_installs {
            self.start_store_extension_install(tid, spec);
            changed = true;
        }

        if let Some(rx) = &self.ext_install_rx {
            if let Ok((origin_tab_id, res)) = rx.try_recv() {
                changed = true;
                self.ext_installing = false;
                self.ext_install_rx = None;
                let (ok, feedback_msg) = match res {
                    Ok(ext) => {
                        self.ext_icon_images.remove(&ext.folder_name);
                        self.installed_extensions = self.extensions.scan_installed();
                        let loaded_now =
                            self.load_extension_into_profile(&ext.path, &ext.folder_name);
                        self.store_ext_input.update(cx, |ti, cx| ti.clear(cx));
                        let label = if loaded_now {
                            format!(
                                "Installed {} v{} — activating...",
                                ext.manifest.name, ext.manifest.version
                            )
                        } else {
                            format!(
                                "Installed {} v{} — open a web tab to activate",
                                ext.manifest.name, ext.manifest.version
                            )
                        };
                        self.set_toast(&label);
                        (true, format!("Installed {}", ext.manifest.name))
                    }
                    Err(err) => {
                        self.set_toast(format!("Extension install failed: {err}"));
                        (false, err)
                    }
                };
                if let Some(tid) = origin_tab_id {
                    if let Some(tab) = self.tabs.iter().find(|t| t.id == tid) {
                        if let Some(wv) = &tab.webview {
                            let msg_json = serde_json::to_string(&feedback_msg)
                                .unwrap_or_else(|_| "\"Done\"".to_string());
                            let ok_lit = if ok { "true" } else { "false" };
                            wv.eval_js(&format!(
                                "window.__rbStoreInstallFeedback && window.__rbStoreInstallFeedback({ok_lit}, {msg_json});"
                            ));
                        }
                    }
                }
            }
        }

        if let Some(rx) = &self.filter_update_rx {
            if let Ok(report) = rx.try_recv() {
                changed = true;
                self.filter_updating = false;
                self.filter_update_rx = None;
                self.settings.last_filter_update = Some(report.timestamp.clone());
                let _ = self.db.save_settings(&self.settings);
                if let Some(err) = report.error {
                    self.last_filter_report = Some(format!(
                        "Updated {} lists ({} KB); warning: {}",
                        report.updated_lists,
                        report.total_rules_bytes / 1024,
                        err
                    ));
                } else {
                    self.last_filter_report = Some(format!(
                        "Updated {} remote lists ({} KB)",
                        report.updated_lists,
                        report.total_rules_bytes / 1024
                    ));
                }
                self.set_toast("Filter lists refreshed");
            }
        }

        if let Some(rx) = &self.drive_sync_rx {
            if let Ok(outcome) = rx.try_recv() {
                changed = true;
                self.drive_sync_busy = None;
                self.drive_sync_rx = None;
                self.drive_oauth_cancel = None;
                match outcome {
                    DriveSyncOutcome::Connected {
                        email,
                        display_name,
                    } => {
                        self.drive_has_tokens = true;
                        let label = match display_name.filter(|s| !s.trim().is_empty()) {
                            Some(name) if !email.is_empty() && name != email => {
                                format!("{name} ({email})")
                            }
                            _ => email,
                        };
                        self.settings.google_drive_sync.connected_email = Some(label.clone());
                        let _ = self.db.save_settings(&self.settings);
                        let msg = format!("Connected to Google Drive as {label}");
                        self.drive_last_status = Some((false, msg.clone()));
                        self.set_toast(msg);
                    }
                    DriveSyncOutcome::Uploaded(res) => {
                        let cfg = &mut self.settings.google_drive_sync;
                        if let Some(fid) = res.folder_id {
                            cfg.remote_folder_id = Some(fid);
                        }
                        if let Some(id) = res.file_id {
                            cfg.remote_file_id = Some(id);
                        }
                        cfg.last_synced_at = Some(res.synced_at.clone());
                        cfg.last_synced_tab_count = res.tab_count;
                        cfg.last_synced_group_count = res.group_count;
                        let _ = self.db.save_settings(&self.settings);
                        let msg = format!(
                            "Saved {} {} ({} {}) to {}",
                            res.tab_count,
                            if res.tab_count == 1 { "tab" } else { "tabs" },
                            res.group_count,
                            if res.group_count == 1 { "group" } else { "groups" },
                            res.destination
                        );
                        self.drive_last_status = Some((false, msg.clone()));
                        self.set_toast(msg);
                    }
                    DriveSyncOutcome::Downloaded { result, strategy } => {
                        let cfg = &mut self.settings.google_drive_sync;
                        if let Some(fid) = result.folder_id {
                            cfg.remote_folder_id = Some(fid);
                        }
                        if let Some(id) = result.file_id {
                            cfg.remote_file_id = Some(id);
                        }
                        let _ = self.db.save_settings(&self.settings);
                        let total_in_backup = result.snapshot.tabs.len();
                        let synced_at = result.snapshot.synced_at.clone();
                        let opened = self.apply_restored_tabs_snapshot(result.snapshot, strategy, cx);
                        let msg = if opened == 0 && strategy == TabRestoreStrategy::Merge {
                            format!(
                                "All {total_in_backup} backed-up tabs from Google Drive are already open"
                            )
                        } else {
                            let mode_lbl = match strategy {
                                TabRestoreStrategy::Merge => "Merged",
                                TabRestoreStrategy::Replace => "Restored",
                            };
                            format!(
                                "{mode_lbl} {opened} {} from {} (saved {})",
                                if opened == 1 { "tab" } else { "tabs" },
                                result.source,
                                format_sync_timestamp(&synced_at)
                            )
                        };
                        self.drive_last_status = Some((false, msg.clone()));
                        self.set_toast(msg);
                    }
                    DriveSyncOutcome::Error(err) => {
                        self.drive_has_tokens = drive_sync::has_stored_oauth_tokens();
                        self.drive_last_status = Some((true, err.clone()));
                        self.set_toast(err);
                    }
                }
            }
        }

        changed
    }

    fn auto_sleep_idle_tabs(&mut self) -> bool {
        if self.settings.tab_sleep_minutes == 0 {
            return false;
        }
        let mut any = false;
        let threshold = Duration::from_secs(u64::from(self.settings.tab_sleep_minutes) * 60);
        let active_id = self.active_tab_id;
        for tab in &mut self.tabs {
            let has_active_dl = self
                .active_download_counts
                .get(&tab.id)
                .copied()
                .unwrap_or(0)
                > 0;
            if tab.id != active_id
                && !has_active_dl
                && !tab.sleeping
                && !tab.discarded
                && tab.webview.is_some()
                && tab.last_active_at.elapsed() >= threshold
            {
                if let Some(wv) = &tab.webview {
                    wv.set_memory_sleeping(true);
                    tab.sleeping = true;
                    any = true;
                }
            }
        }
        any
    }

    fn toggle_panel(&mut self, tool: SideTool, cx: Option<&mut Context<Self>>) {
        self.pending_remove_ext_folder = None;
        if self.active_panel == Some(tool) {
            self.active_panel = None;
        } else {
            if tool == SideTool::History {
                let q = cx
                    .as_ref()
                    .map(|c| self.history_filter_input.read(*c).text().to_string())
                    .unwrap_or_default();
                self.history = self.db.list_history(&q, 150);
            }
            if tool == SideTool::Passwords {
                if let Some(cx) = cx {
                    let host = if !self.tabs.is_empty() {
                        extract_host(&self.active_tab().url)
                    } else {
                        String::new()
                    };
                    if !host.is_empty() && self.new_pw_origin_input.read(cx).text().is_empty() {
                        self.new_pw_origin_input
                            .update(cx, |ti, cx| ti.set_text(host, cx));
                    }
                }
            }
            if tool == SideTool::Downloads
                && self
                    .ext_popup
                    .as_ref()
                    .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
            {
                self.ext_popup = None;
            }
            self.active_panel = Some(tool);
        }
    }

    fn toggle_bookmark_for_active_tab(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let url = self.active_tab().url.clone();
        let raw_title = self.active_tab().title.clone();
        let title = if raw_title.trim().is_empty() {
            friendly_host_title(&url)
        } else {
            raw_title
        };
        if url == NEWTAB_URL {
            return;
        }
        if self.db.is_bookmarked(&url) {
            let _ = self.db.delete_bookmark_by_url(&url);
            self.set_toast("Bookmark removed");
        } else {
            let _ = self.db.upsert_bookmark(&title, &url, "Bookmarks Bar");
            self.set_toast("Bookmarked page");
        }
        self.bookmarks = self.db.list_bookmarks();
    }

    fn open_local_pdf_or_html(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "PDF / Web Documents",
                &["pdf", "html", "htm", "svg", "txt"],
            )
            .pick_file()
        {
            if let Ok(url) = Url::from_file_path(&path) {
                self.navigate_active_tab(url.as_str(), cx);
            }
        }
    }

    fn trigger_filter_update(&mut self) {
        if self.filter_updating {
            return;
        }
        self.filter_updating = true;
        let shields = self.shields.clone();
        let (tx, rx) = mpsc::channel();
        self.filter_update_rx = Some(rx);
        std::thread::spawn(move || {
            let report = shields.update_remote_lists_blocking();
            let _ = tx.send(report);
        });
    }

    fn hide_all_webviews(&mut self) {
        for tab in &mut self.tabs {
            if let Some(wv) = &mut tab.webview {
                wv.set_visible_cached(false);
            }
        }
    }

    fn apply_webview_bounds_physical(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if self.tabs.is_empty() {
            return;
        }
        let active_id = self.active_tab_id;
        let show_active_webview = self.active_tab().url != NEWTAB_URL
            && !self.palette_open
            && self.active_tab().webview.is_some();

        for tab in &mut self.tabs {
            if let Some(wv) = &mut tab.webview {
                if tab.id == active_id && show_active_webview {
                    wv.set_bounds_cached(x, y, w, h);
                    wv.set_visible_cached(true);
                } else {
                    wv.set_visible_cached(false);
                }
            }
        }
    }

    fn sync_all_input_colors(&self, palette: &ThemePalette, cx: &mut Context<Self>) {
        let sel = hsla_alpha(palette.brand_pink, 0.34);
        for (entity, sz) in [
            (&self.omnibox_input, px(13.0)),
            (&self.find_input, px(12.5)),
            (&self.palette_input, px(13.5)),
            (&self.history_filter_input, px(12.0)),
            (&self.custom_filter_input, px(12.0)),
            (&self.store_ext_input, px(12.0)),
            (&self.new_pw_origin_input, px(12.0)),
            (&self.new_pw_user_input, px(12.0)),
            (&self.new_pw_secret_input, px(12.0)),
            (&self.new_pw_label_input, px(12.0)),
            (&self.home_url_input, px(12.0)),
            (&self.drive_client_id_input, px(12.0)),
            (&self.drive_client_secret_input, px(12.0)),
            (&self.drive_folder_input, px(12.0)),
            (&self.drive_local_dir_input, px(12.0)),
        ] {
            entity.update(cx, |input, _| {
                input.set_colors(
                    palette.text_primary,
                    palette.text_muted,
                    sel,
                    palette.brand_pink,
                    sz,
                );
            });
        }
        self.canvas_state.sync_input_colors(palette, cx);
    }

    // --- Keyboard Action Handlers ---
    fn on_new_tab(&mut self, _: &NewTab, _: &mut Window, cx: &mut Context<Self>) {
        let home = self.settings.home_url.clone();
        self.open_tab(&home, false, true, cx);
        cx.notify();
    }

    fn on_new_window(&mut self, _: &NewWindow, window: &mut Window, cx: &mut Context<Self>) {
        let shared_env = self.webview_factory.shared_env();
        window.defer(cx, move |_window, cx| {
            open_browser_window(None, shared_env, true, cx);
        });
    }

    fn on_new_private_tab(&mut self, _: &NewPrivateTab, _: &mut Window, cx: &mut Context<Self>) {
        let home = self.settings.home_url.clone();
        self.open_tab(&home, true, true, cx);
        cx.notify();
    }

    fn on_close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            let id = self.active_tab_id;
            self.close_tab(id, cx);
            if self.should_close_window || self.tabs.is_empty() {
                self.ext_popup = None;
                self.flush_session_tabs_now();
                window.remove_window();
                return;
            }
            cx.notify();
        }
    }

    fn on_reopen_closed_tab(
        &mut self,
        _: &ReopenClosedTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reopen_closed_tab(cx);
        cx.notify();
    }

    fn on_focus_omnibox(&mut self, _: &FocusOmnibox, window: &mut Window, cx: &mut Context<Self>) {
        ensure_parent_hwnd_focus(self.parent_handle.hwnd_raw());
        self.omnibox_input
            .update(cx, |ti, cx| ti.focus_and_select_all(window, cx));
        cx.notify();
    }

    fn on_toggle_bookmark(&mut self, _: &ToggleBookmark, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_bookmark_for_active_tab();
        cx.notify();
    }

    fn on_toggle_bookmarks_bar(
        &mut self,
        _: &ToggleBookmarksBar,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.show_bookmarks_bar = !self.settings.show_bookmarks_bar;
        let _ = self.db.save_settings(&self.settings);
        cx.notify();
    }

    fn on_toggle_history(&mut self, _: &ToggleHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(SideTool::History, Some(cx));
        cx.notify();
    }

    fn on_toggle_downloads(&mut self, _: &ToggleDownloads, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_panel(SideTool::Downloads, Some(cx));
        cx.notify();
    }

    fn on_toggle_find(&mut self, _: &ToggleFind, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar_open = !self.find_bar_open;
        if self.find_bar_open {
            ensure_parent_hwnd_focus(self.parent_handle.hwnd_raw());
            self.find_input
                .update(cx, |ti, cx| ti.focus_and_select_all(window, cx));
        }
        cx.notify();
    }

    fn on_toggle_palette(&mut self, _: &TogglePalette, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            self.hide_all_webviews();
            ensure_parent_hwnd_focus(self.parent_handle.hwnd_raw());
            self.palette_input.update(cx, |ti, cx| {
                ti.clear(cx);
                ti.focus_and_select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn on_reload_tab(&mut self, _: &ReloadTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            if let Some(wv) = &self.active_tab().webview {
                wv.reload();
            }
        }
        cx.notify();
    }

    fn on_open_devtools(&mut self, _: &OpenDevTools, _: &mut Window, _: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            if let Some(wv) = &self.active_tab().webview {
                wv.open_devtools();
            }
        }
    }

    fn on_print_page(&mut self, _: &PrintPage, _: &mut Window, _: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            if let Some(wv) = &self.active_tab().webview {
                wv.print();
            }
        }
    }

    fn on_open_local_file(&mut self, _: &OpenLocalFile, _: &mut Window, cx: &mut Context<Self>) {
        self.open_local_pdf_or_html(cx);
        cx.notify();
    }

    fn adjust_zoom(&mut self, delta: Option<f64>, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            let idx = self.active_tab_index();
            if let Some(wv) = &mut self.tabs[idx].webview {
                let target = match delta {
                    Some(d) => wv.zoom_level + d,
                    None => 1.0,
                };
                wv.set_zoom(target);
                cx.notify();
            }
        }
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(Some(0.1), cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(Some(-0.1), cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(None, cx);
    }

    fn on_move_tab_left(&mut self, _: &MoveTabLeft, _: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() && self.move_tab_by_offset(self.active_tab_id, -1) {
            cx.notify();
        }
    }

    fn on_move_tab_right(&mut self, _: &MoveTabRight, _: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() && self.move_tab_by_offset(self.active_tab_id, 1) {
            cx.notify();
        }
    }

    fn on_tab_strip_drag_move(
        &mut self,
        ev: &DragMoveEvent<DraggedTabStripItem>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = ev.drag(cx).entry;
        let pos = ev.event.position;

        let drag_state = self.active_tab_drag.get_or_insert(ActiveTabDrag {
            entry,
            start_pos: pos,
            did_reorder: false,
            hover_target_group: None,
            hover_target_tab: None,
        });
        if drag_state.entry != entry {
            *drag_state = ActiveTabDrag {
                entry,
                start_pos: pos,
                did_reorder: false,
                hover_target_group: None,
                hover_target_tab: None,
            };
        }

        // Ignore tiny (< 6px) hand jitter before the first reorder/drop-hover so clicks never misfire.
        if !drag_state.did_reorder
            && drag_state.hover_target_group.is_none()
            && drag_state.hover_target_tab.is_none()
        {
            let dx = f32::from(pos.x) - f32::from(drag_state.start_pos.x);
            let dy = f32::from(pos.y) - f32::from(drag_state.start_pos.y);
            if (dx * dx + dy * dy).sqrt() < 6.0 {
                return;
            }
        }

        // Auto-scroll vertical multi-row tab strip when dragging near its top/bottom edges (5+ rows).
        let strip_top = f32::from(ev.bounds.top());
        let strip_bottom = f32::from(ev.bounds.bottom());
        let cursor_x = f32::from(pos.x);
        let cursor_y = f32::from(pos.y);
        let max_off_y = f32::from(self.tab_strip_scroll_handle.max_offset().height);
        if max_off_y > 0.5 {
            let cur_off = self.tab_strip_scroll_handle.offset();
            let mut next_y = f32::from(cur_off.y);
            let edge_zone = 20.0_f32;
            if cursor_y < strip_top + edge_zone {
                next_y = (next_y + 12.0).min(0.0);
            } else if cursor_y > strip_bottom - edge_zone {
                next_y = (next_y - 12.0).max(-max_off_y);
            }
            if (next_y - f32::from(cur_off.y)).abs() > 0.5 {
                self.tab_strip_scroll_handle
                    .set_offset(point(cur_off.x, px(next_y)));
                cx.notify();
            }
        }

        // Wait until the post-swap layout frame refreshes item bounds before reordering again.
        if self.anchors.borrow().strip_bounds_stale {
            return;
        }

        let entries = self.tab_strip_entries();
        let Some(cur_idx) = entries.iter().position(|e| *e == entry) else {
            return;
        };

        let bounds_map = self.anchors.borrow().strip_entry_bounds.clone();
        let is_pinned = self.is_strip_entry_pinned(entry);

        // 1. Check if a single dragged tab is hovering inside an existing Tab Group pill's drop zone.
        let group_rects: Vec<(u64, f32, f32, f32, f32)> = entries
            .iter()
            .filter_map(|e| match *e {
                TabStripEntry::Group(gid) => bounds_map.get(e).map(|b| {
                    (
                        gid,
                        f32::from(b.left()),
                        f32::from(b.right()),
                        f32::from(b.top()),
                        f32::from(b.bottom()),
                    )
                }),
                TabStripEntry::Tab(_) => None,
            })
            .collect();
        let next_hover_group =
            find_drop_into_group_target(entry, cursor_x, cursor_y, &group_rects);

        // 2. Otherwise, check if an unpinned single tab is hovering inside another unpinned single tab's center drop zone (create new group).
        let next_hover_tab = if next_hover_group.is_some() {
            None
        } else {
            let tab_rects: Vec<(u64, bool, f32, f32, f32, f32)> = entries
                .iter()
                .filter_map(|e| match *e {
                    TabStripEntry::Tab(tid) => bounds_map.get(e).map(|b| {
                        (
                            tid,
                            self.is_strip_entry_pinned(*e),
                            f32::from(b.left()),
                            f32::from(b.right()),
                            f32::from(b.top()),
                            f32::from(b.bottom()),
                        )
                    }),
                    TabStripEntry::Group(_) => None,
                })
                .collect();
            find_drop_onto_tab_target(entry, is_pinned, cursor_x, cursor_y, &tab_rects)
        };

        if let Some(state) = self.active_tab_drag.as_mut() {
            if state.hover_target_group != next_hover_group
                || state.hover_target_tab != next_hover_tab
            {
                state.hover_target_group = next_hover_group;
                state.hover_target_tab = next_hover_tab;
                cx.notify();
            }
        }
        // Hold tab order steady while hovering inside a group or single-tab drop zone so releasing groups immediately.
        if next_hover_group.is_some() || next_hover_tab.is_some() {
            return;
        }

        let pinned_count = entries
            .iter()
            .take_while(|e| self.is_strip_entry_pinned(**e))
            .count();
        let (zone_start, zone_end) = if is_pinned {
            (0, pinned_count)
        } else {
            (pinned_count, entries.len())
        };

        let is_dragging_single_tab = matches!(entry, TabStripEntry::Tab(_));
        let mut entry_rects: Vec<Option<(f32, f32, f32, f32)>> = Vec::with_capacity(entries.len());
        let mut right_thresholds: Vec<Option<f32>> = Vec::with_capacity(entries.len());
        let mut left_thresholds: Vec<Option<f32>> = Vec::with_capacity(entries.len());
        for e in &entries {
            if let Some(b) = bounds_map.get(e) {
                let left = f32::from(b.left());
                let right = f32::from(b.right());
                let top = f32::from(b.top());
                let bottom = f32::from(b.bottom());
                let w = f32::from(b.size.width);
                entry_rects.push(Some((left, right, top, bottom)));
                if is_dragging_single_tab && matches!(e, TabStripEntry::Group(_)) {
                    let inset = (w * 0.20).min(24.0);
                    right_thresholds.push(Some(left + w - inset));
                    left_thresholds.push(Some(left + inset));
                } else if is_dragging_single_tab
                    && !is_pinned
                    && matches!(e, TabStripEntry::Tab(_))
                    && !self.is_strip_entry_pinned(*e)
                {
                    let inset = (w * 0.25).clamp(10.0, 26.0);
                    right_thresholds.push(Some(left + w - inset));
                    left_thresholds.push(Some(left + inset));
                } else {
                    let center = left + w * 0.5;
                    right_thresholds.push(Some(center));
                    left_thresholds.push(Some(center));
                }
            } else {
                entry_rects.push(None);
                right_thresholds.push(None);
                left_thresholds.push(None);
            }
        }

        if let Some(target_idx) = compute_drag_target_index_2d(
            cur_idx,
            zone_start,
            zone_end,
            cursor_x,
            cursor_y,
            &entry_rects,
            &right_thresholds,
            &left_thresholds,
        ) {
            if self.move_strip_entry(entry, target_idx) {
                if let Some(state) = self.active_tab_drag.as_mut() {
                    state.did_reorder = true;
                }
                cx.notify();
            }
        }
    }

    fn finish_tab_drag(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if ev.button != MouseButton::Left {
            return;
        }
        let Some(drag) = self.active_tab_drag.take() else {
            return;
        };

        let dx = f32::from(ev.position.x) - f32::from(drag.start_pos.x);
        let dy = f32::from(ev.position.y) - f32::from(drag.start_pos.y);
        let dist = (dx * dx + dy * dy).sqrt();

        // Drop a single tab into an existing Tab Group pill OR onto another single tab to create a new Tab Group.
        if let TabStripEntry::Tab(tab_id) = drag.entry {
            let bounds_map = self.anchors.borrow().strip_entry_bounds.clone();
            let entries = self.tab_strip_entries();

            let drop_gid = drag.hover_target_group.or_else(|| {
                if dist < 6.0 {
                    return None;
                }
                let group_rects: Vec<(u64, f32, f32, f32, f32)> = entries
                    .iter()
                    .filter_map(|e| match *e {
                        TabStripEntry::Group(gid) => bounds_map.get(e).map(|b| {
                            (
                                gid,
                                f32::from(b.left()),
                                f32::from(b.right()),
                                f32::from(b.top()),
                                f32::from(b.bottom()),
                            )
                        }),
                        TabStripEntry::Tab(_) => None,
                    })
                    .collect();
                find_drop_into_group_target(
                    drag.entry,
                    f32::from(ev.position.x),
                    f32::from(ev.position.y),
                    &group_rects,
                )
            });

            if let Some(target_gid) = drop_gid {
                if self.tab_groups.iter().any(|g| g.id == target_gid)
                    && self.tabs.iter().any(|t| t.id == tab_id)
                {
                    let tab_title = self
                        .tabs
                        .iter()
                        .find(|t| t.id == tab_id)
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| "Tab".to_string());
                    let group_name = self
                        .tab_groups
                        .iter()
                        .find(|g| g.id == target_gid)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "Group".to_string());
                    self.add_tab_to_group(tab_id, target_gid);
                    self.set_toast(format!(
                        "Moved '{}' into group '{}'",
                        truncate_str(&tab_title, 28),
                        group_name
                    ));
                    cx.notify();
                    return;
                }
            }

            let dragged_pinned = self.is_strip_entry_pinned(drag.entry);
            let drop_target_tid = drag.hover_target_tab.or_else(|| {
                if dist < 6.0 || dragged_pinned {
                    return None;
                }
                let tab_rects: Vec<(u64, bool, f32, f32, f32, f32)> = entries
                    .iter()
                    .filter_map(|e| match *e {
                        TabStripEntry::Tab(tid) => bounds_map.get(e).map(|b| {
                            (
                                tid,
                                self.is_strip_entry_pinned(*e),
                                f32::from(b.left()),
                                f32::from(b.right()),
                                f32::from(b.top()),
                                f32::from(b.bottom()),
                            )
                        }),
                        TabStripEntry::Group(_) => None,
                    })
                    .collect();
                find_drop_onto_tab_target(
                    drag.entry,
                    dragged_pinned,
                    f32::from(ev.position.x),
                    f32::from(ev.position.y),
                    &tab_rects,
                )
            });

            if let Some(target_tid) = drop_target_tid {
                if let Some(new_gid) = self.create_tab_group_with_two_tabs(target_tid, tab_id) {
                    let gname = self
                        .tab_groups
                        .iter()
                        .find(|g| g.id == new_gid)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| format!("Group {new_gid}"));
                    self.pending_group_dropdown = Some((new_gid, None, true));
                    self.set_toast(format!("Created '{gname}' with 2 tabs"));
                    cx.notify();
                    return;
                }
            }
        }

        if drag.did_reorder {
            self.persist_session_tabs();
        } else if dist <= 18.0 {
            // Recover clicks that jiggled past GPUI's 2px drag threshold without reordering.
            match drag.entry {
                TabStripEntry::Tab(tab_id) => {
                    if self.tabs.iter().any(|t| t.id == tab_id) {
                        self.switch_to_tab(tab_id, cx);
                    }
                }
                TabStripEntry::Group(gid) => {
                    let anchor = self
                        .anchors
                        .borrow()
                        .group_pill_anchors
                        .get(&gid)
                        .copied();
                    self.pending_group_dropdown = Some((gid, anchor, false));
                }
            }
        }
        cx.notify();
    }

    fn on_dismiss_overlay(&mut self, _: &DismissOverlay, _: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab_drag.take().is_some() {
            cx.notify();
        } else if self.palette_open {
            self.palette_open = false;
            cx.notify();
        } else if self.find_bar_open {
            self.find_bar_open = false;
            cx.notify();
        } else if self.pending_remove_ext_folder.is_some() {
            self.pending_remove_ext_folder = None;
            cx.notify();
        } else if self.ext_popup.is_some() {
            self.ext_popup = None;
            cx.notify();
        }
    }

    // --- UI Rendering Sections ---

    fn render_top_chrome(
        &mut self,
        palette: &ThemePalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_dark = palette.is_dark;
        let vp_w = f32::from(window.viewport_size().width);

        // --- Row 1: Tab Strip with Brand Icon, Tab Groups, Adaptive Tabs, + Tab, + Group, Private ---
        let brand_img = if is_dark {
            self.brand_icon_dark
                .clone()
                .or_else(|| self.brand_icon_light.clone())
        } else {
            self.brand_icon_light.clone()
        };

        let brand_orange = rgb_hex(0xF97316);
        let brand_badge = div()
            .id("brand_icon_badge")
            .w(px(30.0))
            .h(px(30.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(hsla_alpha(brand_orange, if is_dark { 0.16 } else { 0.12 }))
            .border_1()
            .border_color(brand_orange)
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |_, cx| simple_tooltip("RustBrowser (GPUI)", is_dark, cx))
            .child(if let Some(render_img) = brand_img {
                img(render_img)
                    .size(px(20.0))
                    .into_any_element()
            } else {
                div()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded_full()
                    .bg(palette.coral_primary)
                    .into_any_element()
            });

        // Sync drag highlight state if GPUI cleared the drag externally (e.g., focus loss).
        if self.active_tab_drag.is_some() && !cx.has_active_drag() {
            self.active_tab_drag = None;
        }
        let dragging_entry = self.active_tab_drag.map(|d| d.entry);
        let drop_target_group = self.active_tab_drag.and_then(|d| d.hover_target_group);
        let drop_target_tab = self.active_tab_drag.and_then(|d| d.hover_target_tab);

        // Build ordered strip entries: ungrouped tabs + 1 dropdown pill per Tab Group
        let strip_entries = self.tab_strip_entries();
        let active_entry_set: HashSet<TabStripEntry> = strip_entries.iter().copied().collect();
        self.anchors
            .borrow_mut()
            .strip_entry_bounds
            .retain(|k, _| active_entry_set.contains(k));

        let strip_max_w = (vp_w - 156.0).max(200.0);
        let group_btn_w = 30.0_f32;
        let group_widths: Vec<f32> = strip_entries
            .iter()
            .filter_map(|e| match e {
                TabStripEntry::Group(gid) => self
                    .tab_groups
                    .iter()
                    .find(|g| g.id == *gid)
                    .map(|g| (g.name.chars().count() as f32 * 7.2 + 84.0).clamp(106.0, 174.0)),
                _ => None,
            })
            .collect();
        let group_count = group_widths.len();
        let ungrouped_total = strip_entries.len().saturating_sub(group_count);
        let pinned_count = self
            .tabs
            .iter()
            .filter(|t| t.pinned && t.group_id.is_none())
            .count();
        let layout = compute_multi_row_tab_layout(
            strip_max_w,
            &group_widths,
            ungrouped_total,
            pinned_count,
            group_btn_w,
        );
        let tab_gap = layout.tab_gap;
        let pinned_w = layout.pinned_w;
        let normal_tab_w = layout.normal_tab_w;
        let add_btn_w = layout.add_btn_w;
        let compact_add_btn = add_btn_w < 50.0;

        let mut strip_children: Vec<AnyElement> = Vec::with_capacity(strip_entries.len() + 2);

        for entry in &strip_entries {
            match *entry {
                TabStripEntry::Group(gid) => {
                    let Some(group) = self.tab_groups.iter().find(|g| g.id == gid).cloned() else {
                        continue;
                    };
                    let member_count = self
                        .tabs
                        .iter()
                        .filter(|t| t.group_id == Some(gid))
                        .count();
                    let group_has_active = self
                        .tabs
                        .iter()
                        .any(|t| t.group_id == Some(gid) && t.id == self.active_tab_id);
                    let active_member_title = self
                        .tabs
                        .iter()
                        .find(|t| t.group_id == Some(gid) && t.id == self.active_tab_id)
                        .or_else(|| self.tabs.iter().find(|t| t.group_id == Some(gid)))
                        .map(|t| t.title.clone())
                        .unwrap_or_default();
                    let dropdown_open = self
                        .ext_popup
                        .as_ref()
                        .is_some_and(|p| p.folder_name == format!("__tab_group_{gid}__"));
                    let g_col = theme::parse_hex_color(&group.color_hex, palette.brand_pink);
                    let is_light_group = is_light_hex_color(&group.color_hex);
                    let is_white_on_light = !is_dark && is_light_group;
                    let pill_w =
                        (group.name.chars().count() as f32 * 7.2 + 84.0).clamp(106.0, 174.0);
                    let is_drop_target = drop_target_group == Some(gid);
                    let is_lit = group_has_active || dropdown_open || is_drop_target;
                    let bg_alpha = if is_drop_target {
                        if is_dark { 0.38 } else { 0.26 }
                    } else if group_has_active {
                        if is_dark { 0.26 } else { 0.18 }
                    } else if dropdown_open {
                        if is_dark { 0.18 } else { 0.12 }
                    } else if is_dark {
                        0.08
                    } else {
                        0.05
                    };
                    let hover_alpha = if is_dark { 0.18 } else { 0.11 };
                    let pill_bg = if is_white_on_light {
                        if is_drop_target || group_has_active {
                            palette.active_bg
                        } else {
                            gpui::white()
                        }
                    } else {
                        hsla_alpha(g_col, bg_alpha)
                    };
                    let pill_hover_bg = if is_white_on_light {
                        palette.hover_bg
                    } else {
                        hsla_alpha(g_col, hover_alpha)
                    };
                    let is_dragging_self = dragging_entry == Some(TabStripEntry::Group(gid));
                    let pill_border_col = if is_white_on_light {
                        if is_lit || is_dragging_self {
                            rgb_hex(0x334155)
                        } else {
                            rgb_hex(0xCBD5E1)
                        }
                    } else if is_lit || is_dragging_self {
                        g_col
                    } else {
                        hsla_alpha(g_col, 0.45)
                    };
                    let group_led_col = if group_has_active {
                        status_green()
                    } else {
                        hsla_alpha(palette.text_muted, if is_dark { 0.42 } else { 0.46 })
                    };
                    let anchors_ref = self.anchors.clone();
                    let weak_drag = cx.weak_entity();
                    let drag_payload = DraggedTabStripItem {
                        entry: TabStripEntry::Group(gid),
                        label: group.name.clone(),
                        accent_color: g_col,
                        width: pill_w,
                        is_pinned: false,
                        member_count: Some(member_count),
                        group_icon: Some(group.icon.clone()),
                        is_dark,
                        card_bg: palette.card_bg,
                        text_primary: palette.text_primary,
                    };
                    let tip = format!(
                        "{} ({} {}) — Click for dropdown • Drag to move • Drop tab here to add • {}",
                        group.name,
                        member_count,
                        if member_count == 1 { "tab" } else { "tabs" },
                        active_member_title
                    );
                    let chev_icon = if dropdown_open {
                        ToolbarIcon::ChevronUp
                    } else {
                        ToolbarIcon::ChevronDown
                    };
                    let chev_col = if is_lit && !is_white_on_light {
                        g_col
                    } else {
                        palette.text_secondary
                    };
                    let leading_group_icon: AnyElement = if is_white_on_light {
                        div()
                            .w(px(18.0))
                            .h(px(18.0))
                            .rounded(px(5.0))
                            .bg(rgb_hex(0x334155))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(theme::group_icon_svg(&group.icon, px(11.5), gpui::white()))
                            .into_any_element()
                    } else {
                        theme::group_icon_svg(&group.icon, px(13.5), g_col)
                            .flex_shrink_0()
                            .into_any_element()
                    };

                    let mut pill = div()
                        .id(SharedString::from(format!("tab_group_pill_{gid}")))
                        .relative()
                        .w(px(pill_w))
                        .h(px(30.0))
                        .flex_shrink_0()
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(pill_bg)
                        .border_color(pill_border_col)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pill_hover_bg))
                        .tooltip(move |_, cx| simple_tooltip(tip.clone(), is_dark, cx))
                        .on_drag(drag_payload, move |payload, _offset, window, cx| {
                            let start_pos = window.mouse_position();
                            if let Some(entity) = weak_drag.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.ext_popup = None;
                                    this.active_tab_drag = Some(ActiveTabDrag {
                                        entry: payload.entry,
                                        start_pos,
                                        did_reorder: false,
                                        hover_target_group: None,
                                        hover_target_tab: None,
                                    });
                                    cx.notify();
                                });
                            }
                            cx.new(|_| DraggedTabGhost {
                                item: payload.clone(),
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let anchor = this
                                .anchors
                                .borrow()
                                .group_pill_anchors
                                .get(&gid)
                                .copied();
                            this.pending_group_dropdown = Some((gid, anchor, false));
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| {
                                let anchor = this
                                    .anchors
                                    .borrow()
                                    .group_pill_anchors
                                    .get(&gid)
                                    .copied();
                                this.pending_group_dropdown = Some((gid, anchor, false));
                                cx.notify();
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds: Bounds<Pixels>, _, _| {
                                    let mut a = anchors_ref.borrow_mut();
                                    a.group_pill_anchors.insert(
                                        gid,
                                        point(bounds.left(), bounds.bottom() + px(4.0)),
                                    );
                                    a.strip_entry_bounds
                                        .insert(TabStripEntry::Group(gid), bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            div()
                                .w(px(if group_has_active { 7.0 } else { 5.5 }))
                                .h(px(if group_has_active { 7.0 } else { 5.5 }))
                                .rounded_full()
                                .bg(group_led_col)
                                .flex_shrink_0(),
                        )
                        .child(leading_group_icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .font_weight(if is_lit {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if is_lit {
                                    palette.text_primary
                                } else {
                                    palette.text_secondary
                                })
                                .truncate()
                                .child(group.name.clone()),
                        )
                        .child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(5.0))
                                .bg(if is_drop_target {
                                    if is_white_on_light {
                                        rgb_hex(0x334155)
                                    } else {
                                        g_col
                                    }
                                } else if is_white_on_light {
                                    palette.hover_bg
                                } else {
                                    hsla_alpha(g_col, if is_dark { 0.28 } else { 0.20 })
                                })
                                .text_size(px(10.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_drop_target {
                                    if is_light_group && !is_white_on_light {
                                        rgb_hex(0x181622)
                                    } else {
                                        gpui::white()
                                    }
                                } else if is_dark {
                                    gpui::white()
                                } else {
                                    palette.text_primary
                                })
                                .flex_shrink_0()
                                .child(if is_drop_target {
                                    "+1".to_string()
                                } else {
                                    member_count.to_string()
                                }),
                        )
                        .child(icon_svg(chev_icon, px(12.0), chev_col).flex_shrink_0());
                    pill = if is_drop_target || group_has_active {
                        pill.border_2()
                    } else {
                        pill.border_1()
                    };
                    if is_dragging_self {
                        pill = pill.opacity(0.35);
                    }
                    strip_children.push(pill.into_any_element());
                }
                TabStripEntry::Tab(tab_id) => {
                    let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
                        continue;
                    };
                    let is_active = tab.id == self.active_tab_id;
                    let tab_w = if tab.pinned { pinned_w } else { normal_tab_w };
                    let compact = tab_w < 84.0;
                    let is_pinned = tab.pinned;
                    let is_muted = tab.muted;
                    let title = tab.title.clone();
                    let url = tab.url.clone();

                    let bg = if is_active {
                        if is_dark {
                            palette.active_bg
                        } else {
                            palette.card_bg
                        }
                    } else {
                        palette.inactive_tab_bg
                    };
                    let border = if is_active {
                        palette.brand_pink
                    } else {
                        palette.border_subtle
                    };
                    let hover_bg = palette.hover_bg;
                    let led_color = tab_indicator_color(
                        is_active,
                        tab.incognito,
                        tab.loading,
                        tab.discarded,
                        tab.sleeping,
                        palette,
                    );

                    let is_dragging_self = dragging_entry == Some(TabStripEntry::Tab(tab_id));
                    let is_group_drop_target = drop_target_tab == Some(tab_id);
                    let anchors_ref = self.anchors.clone();
                    let weak_drag = cx.weak_entity();
                    let drag_payload = DraggedTabStripItem {
                        entry: TabStripEntry::Tab(tab_id),
                        label: title.clone(),
                        accent_color: if is_active {
                            palette.brand_pink
                        } else {
                            led_color
                        },
                        width: tab_w,
                        is_pinned,
                        member_count: None,
                        group_icon: None,
                        is_dark,
                        card_bg: palette.card_bg,
                        text_primary: palette.text_primary,
                    };

                    let tip_text = format!(
                        "{} • {} (Drag to move or drop onto tab/group to group • Right-click for menu)",
                        title,
                        friendly_host_title(&url)
                    );

                    let mut tab_div = div()
                        .id(SharedString::from(format!("tab_item_{tab_id}")))
                        .relative()
                        .w(px(tab_w))
                        .h(px(30.0))
                        .flex_shrink_0()
                        .px(px(if compact { 6.0 } else { 8.0 }))
                        .rounded(px(8.0))
                        .bg(if is_group_drop_target {
                            hsla_alpha(palette.coral_primary, if is_dark { 0.28 } else { 0.18 })
                        } else {
                            bg
                        })
                        .border_color(if is_dragging_self || is_group_drop_target {
                            palette.coral_primary
                        } else {
                            border
                        })
                        .flex()
                        .items_center()
                        .gap(px(if compact { 4.0 } else { 6.0 }))
                        .cursor_pointer()
                        .hover(move |s| {
                            if is_active || is_group_drop_target {
                                s
                            } else {
                                s.bg(hover_bg)
                            }
                        })
                        .tooltip(move |_, cx| simple_tooltip(tip_text.clone(), is_dark, cx))
                        .on_drag(drag_payload, move |payload, _offset, window, cx| {
                            let start_pos = window.mouse_position();
                            if let Some(entity) = weak_drag.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.ext_popup = None;
                                    this.active_tab_drag = Some(ActiveTabDrag {
                                        entry: payload.entry,
                                        start_pos,
                                        did_reorder: false,
                                        hover_target_group: None,
                                        hover_target_tab: None,
                                    });
                                    cx.notify();
                                });
                            }
                            cx.new(|_| DraggedTabGhost {
                                item: payload.clone(),
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.switch_to_tab(tab_id, cx);
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |this, _, _, cx| {
                                if !is_pinned {
                                    this.close_tab(tab_id, cx);
                                    cx.notify();
                                }
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                let anchor = point(ev.position.x, px(38.0));
                                this.pending_tab_ctx_menu = Some((tab_id, anchor));
                                cx.notify();
                            }),
                        )
                        .child(
                            canvas(
                                move |bounds: Bounds<Pixels>, _, _| {
                                    anchors_ref
                                        .borrow_mut()
                                        .strip_entry_bounds
                                        .insert(TabStripEntry::Tab(tab_id), bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            div()
                                .w(px(if compact {
                                    if is_active { 6.5 } else { 5.5 }
                                } else if is_active {
                                    7.5
                                } else {
                                    6.0
                                }))
                                .h(px(if compact {
                                    if is_active { 6.5 } else { 5.5 }
                                } else if is_active {
                                    7.5
                                } else {
                                    6.0
                                }))
                                .rounded_full()
                                .bg(led_color)
                                .flex_shrink_0(),
                        );

                    tab_div = if is_group_drop_target || is_active {
                        tab_div.border_2()
                    } else {
                        tab_div.border_1()
                    };
                    if is_dragging_self {
                        tab_div = tab_div.opacity(0.35);
                    }

                    if is_pinned && tab_w >= 58.0 {
                        tab_div = tab_div
                            .child(icon_svg(ToolbarIcon::Pin, px(11.0), palette.coral_primary).flex_shrink_0());
                    }

                    tab_div = tab_div.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(if tab_w < 72.0 { 11.0 } else { 12.0 }))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                palette.text_primary
                            } else {
                                palette.text_secondary
                            })
                            .truncate()
                            .child(title),
                    );

                    if is_muted && tab_w >= 68.0 {
                        tab_div = tab_div.child(
                            div()
                                .id(SharedString::from(format!("tab_mute_{tab_id}")))
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex_shrink_0()
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(hsla_alpha(warning_amber(), 0.2)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(t) =
                                        this.tabs.iter_mut().find(|t| t.id == tab_id)
                                    {
                                        t.muted = !t.muted;
                                        if let Some(wv) = &t.webview {
                                            wv.set_muted(t.muted);
                                        }
                                    }
                                    cx.notify();
                                }))
                                .child(icon_svg(ToolbarIcon::Mute, px(11.5), warning_amber())),
                        );
                    }

                    if is_group_drop_target {
                        tab_div = tab_div.child(
                            div()
                                .px(px(4.5))
                                .py(px(1.0))
                                .rounded(px(5.0))
                                .bg(palette.coral_primary)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(gpui::white())
                                .flex_shrink_0()
                                .child(if compact { "+" } else { "+Grp" }),
                        );
                    } else if !is_pinned && (!compact || is_active) {
                        let muted_col = palette.text_muted;
                        tab_div = tab_div.child(
                            div()
                                .id(SharedString::from(format!("tab_close_{tab_id}")))
                                .w(px(if compact { 16.0 } else { 18.0 }))
                                .h(px(if compact { 16.0 } else { 18.0 }))
                                .flex_shrink_0()
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(hsla_alpha(danger_red(), 0.22)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_tab(tab_id, cx);
                                    cx.notify();
                                }))
                                .child(icon_svg(ToolbarIcon::Close, px(10.5), muted_col)),
                        );
                    }

                    strip_children.push(tab_div.into_any_element());
                }
            }
        }

        // + Tab button
        strip_children.push(
            div()
                .id("new_tab_btn")
                .w(px(add_btn_w))
                .h(px(30.0))
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(palette.brand_pink)
                .border_1()
                .border_color(palette.coral_primary)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(3.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::white())
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .tooltip(move |_, cx| simple_tooltip("New Tab (Ctrl+T)", is_dark, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    let home = this.settings.home_url.clone();
                    this.open_tab(&home, false, true, cx);
                    cx.notify();
                }))
                .child(icon_svg(ToolbarIcon::Plus, px(13.0), gpui::white()))
                .children((!compact_add_btn).then(|| div().child("Tab")))
                .into_any_element(),
        );

        // 1-Click Create Tab Group button
        strip_children.push(
            div()
                .id("create_tab_group_btn")
                .w(px(group_btn_w))
                .h(px(30.0))
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(palette.card_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| {
                    s.bg(palette.hover_bg)
                        .border_color(palette.coral_primary)
                })
                .tooltip(move |_, cx| {
                    simple_tooltip("Create Tab Group from active tab", is_dark, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.tabs.is_empty() && this.active_tab().group_id.is_none() {
                        let active_id = this.active_tab_id;
                        let gid = this.create_tab_group_with_tab(active_id);
                        this.pending_group_dropdown = Some((gid, None, true));
                    } else {
                        let home = this.settings.home_url.clone();
                        this.open_tab(&home, false, true, cx);
                        let active_id = this.active_tab_id;
                        let gid = this.create_tab_group_with_tab(active_id);
                        this.pending_group_dropdown = Some((gid, None, true));
                    }
                    cx.notify();
                }))
                .child(icon_svg(
                    ToolbarIcon::TabGroup,
                    px(15.0),
                    palette.text_secondary,
                ))
                .into_any_element(),
        );

        let private_btn = div()
            .id("new_private_tab_btn")
            .h(px(30.0))
            .px(px(10.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .hover(|s| {
                s.bg(hsla_alpha(private_purple(), 0.16))
                    .border_color(private_purple())
            })
            .tooltip(move |_, cx| {
                simple_tooltip("Open Private / Incognito tab (Ctrl+Shift+N)", is_dark, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let home = this.settings.home_url.clone();
                this.open_tab(&home, true, true, cx);
                cx.notify();
            }))
            .child(icon_svg(
                ToolbarIcon::Private,
                px(14.5),
                palette.text_secondary,
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child("Private"),
            );

        let anchors_done = self.anchors.clone();
        let mut strip_wrap = div()
            .id("tab_strip_scroll")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(tab_gap))
            .gap_y(px(4.0))
            .on_drag_move::<DraggedTabStripItem>(cx.listener(Self::on_tab_strip_drag_move))
            .children(strip_children)
            .child(
                canvas(
                    move |_, _, _| {
                        anchors_done.borrow_mut().strip_bounds_stale = false;
                    },
                    |_, _, _, _| {},
                )
                .w(px(0.0))
                .h(px(0.0)),
            );
        if layout.estimated_rows > 4 {
            strip_wrap = strip_wrap
                .max_h(px(140.0))
                .overflow_y_scroll()
                .track_scroll(&self.tab_strip_scroll_handle);
        }
        if dragging_entry.is_some() {
            strip_wrap = strip_wrap.cursor(CursorStyle::ClosedHand);
        }

        let row1 = div()
            .w_full()
            .min_h(px(32.0))
            .flex()
            .items_start()
            .gap(px(6.0))
            .child(brand_badge)
            .child(strip_wrap)
            .child(private_btn);

        // --- Row 2: Navigation Bar, Flex-1 Pill Omnibox, Pinned Extensions, Extensions Stack, Shields, Theme, Tools ---
        let (can_back, can_fwd, is_loading, current_url, tab_blocked, zoom, is_incognito) =
            if !self.tabs.is_empty() {
                let tab = self.active_tab();
                let (cb, cf, zm) = match &tab.webview {
                    Some(wv) => (wv.can_go_back(), wv.can_go_forward(), wv.zoom_level),
                    None => (false, false, 1.0),
                };
                (
                    cb,
                    cf,
                    tab.loading,
                    tab.url.clone(),
                    tab.blocked_count,
                    zm,
                    tab.incognito,
                )
            } else {
                (false, false, false, NEWTAB_URL.to_string(), 0, 1.0, false)
            };

        let host = extract_host(&current_url);
        let host_rule = self.shields.get_site_rule(&host);
        let is_bookmarked = current_url != NEWTAB_URL && self.db.is_bookmarked(&current_url);
        let home_target = self.settings.home_url.clone();
        let omnibox_focused = self.omnibox_input.read(cx).is_focused(window);

        let nav_left = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(toolbar_icon_btn(
                "nav_back",
                ToolbarIcon::Back,
                "Back",
                palette,
                false,
                can_back,
                cx.listener(|this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.go_back();
                        }
                    }
                }),
            ))
            .child(toolbar_icon_btn(
                "nav_fwd",
                ToolbarIcon::Forward,
                "Forward",
                palette,
                false,
                can_fwd,
                cx.listener(|this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.go_forward();
                        }
                    }
                }),
            ))
            .child(toolbar_icon_btn(
                "nav_reload",
                if is_loading {
                    ToolbarIcon::Stop
                } else {
                    ToolbarIcon::Reload
                },
                if is_loading { "Stop" } else { "Reload (F5)" },
                palette,
                false,
                current_url != NEWTAB_URL,
                cx.listener(move |this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            if is_loading {
                                wv.stop();
                            } else {
                                wv.reload();
                            }
                        }
                    }
                }),
            ))
            .child(toolbar_icon_btn(
                "nav_home",
                ToolbarIcon::Home,
                format!("Home ({home_target})"),
                palette,
                false,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.navigate_active_tab(&home_target, cx);
                    cx.notify();
                }),
            ));

        // Security badge icon inside Omnibox
        let (sec_icon, sec_color) = if current_url == NEWTAB_URL {
            (ToolbarIcon::Canvas, palette.coral_primary)
        } else if current_url.starts_with("chrome-extension://")
            || current_url.starts_with("extension://")
        {
            (ToolbarIcon::Extensions, info_cyan())
        } else if current_url.starts_with("https://") {
            (ToolbarIcon::Lock, status_green())
        } else if current_url.starts_with("file://") {
            (ToolbarIcon::OpenFolder, info_cyan())
        } else {
            (ToolbarIcon::Globe, warning_amber())
        };

        let mut omnibox = div()
            .id("omnibox_pill")
            .flex_1()
            .min_w(px(180.0))
            .h(px(30.0))
            .px(px(11.0))
            .rounded(px(15.0))
            .bg(palette.input_bg)
            .border_1()
            .border_color(if omnibox_focused {
                palette.brand_pink
            } else {
                palette.border_subtle
            })
            .flex()
            .items_center()
            .gap(px(7.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    ensure_parent_hwnd_focus(this.parent_handle.hwnd_raw());
                    if !this.omnibox_input.read(cx).is_focused(window) {
                        this.omnibox_input
                            .update(cx, |ti, cx| ti.focus_and_select_all(window, cx));
                    }
                }),
            )
            .child(icon_svg(sec_icon, px(13.5), sec_color).flex_shrink_0());

        if is_incognito {
            omnibox = omnibox.child(
                div()
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(999.0))
                    .bg(hsla_alpha(private_purple(), 0.16))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(private_purple())
                    .flex_shrink_0()
                    .child("Private"),
            );
        }

        omnibox = omnibox
            .child(div().flex_1().min_w_0().child(self.omnibox_input.clone()))
            .child(
                div()
                    .id("omnibox_star_btn")
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex_shrink_0()
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover_bg))
                    .tooltip(move |_, cx| simple_tooltip("Bookmark page (Ctrl+D)", is_dark, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_bookmark_for_active_tab();
                        cx.notify();
                    }))
                    .child(icon_svg(
                        if is_bookmarked {
                            ToolbarIcon::StarFilled
                        } else {
                            ToolbarIcon::Star
                        },
                        px(14.0),
                        if is_bookmarked {
                            palette.coral_primary
                        } else {
                            palette.text_muted
                        },
                    )),
            );

        // Pinned WebExtension icons + Extensions Stack puzzle button
        let active_host_opt = if host.is_empty() {
            None
        } else {
            Some(host.as_str())
        };
        let enabled_user_exts: Vec<InstalledExtension> = self
            .installed_extensions
            .iter()
            .filter(|e| !e.is_builtin && !self.disabled_ext_folders.contains(&e.folder_name))
            .cloned()
            .collect();

        let ext_toolbar_items: Vec<(InstalledExtension, String)> = enabled_user_exts
            .iter()
            .filter(|e| self.is_extension_pinned(&e.folder_name))
            .filter_map(|e| {
                let url = e.popup_url(active_host_opt).or_else(|| e.options_url())?;
                Some((e.clone(), url))
            })
            .collect();

        let mut pinned_ext_buttons: Vec<AnyElement> = Vec::with_capacity(ext_toolbar_items.len());
        for (ext, launch_url) in ext_toolbar_items {
            let is_popup_target = ext.manifest.popup_path().is_some();
            let icon_img = self.ensure_ext_icon_image(&ext);
            let folder_name = ext.folder_name.clone();
            let folder_for_probe = folder_name.clone();
            let anchors_ref = self.anchors.clone();

            let is_open_popup = self
                .ext_popup
                .as_ref()
                .is_some_and(|p| p.folder_name == folder_name);
            let live_badge = self.ext_badges.get(&folder_name).cloned().or_else(|| {
                if ext.manifest.permissions.iter().any(|p| p == "proxy") {
                    Some(ExtensionBadgeState {
                        text: "OFF".to_string(),
                        color_rgb: (71, 85, 105),
                        state: "DISCONNECTED".to_string(),
                        detail: None,
                    })
                } else {
                    None
                }
            });
            let is_vpn_on = live_badge
                .as_ref()
                .is_some_and(|b| b.state == "CONNECTED");
            let is_vpn_warn = live_badge
                .as_ref()
                .is_some_and(|b| b.state == "BLOCKED" || b.state == "ERROR");
            let (bg, border) = if is_open_popup {
                (hsla_alpha(palette.brand_pink, 0.16), palette.brand_pink)
            } else if is_vpn_on {
                (hsla_alpha(status_green(), 0.16), status_green())
            } else if is_vpn_warn {
                (hsla_alpha(danger_red(), 0.16), danger_red())
            } else {
                (palette.card_bg, palette.border_subtle)
            };

            let tip = match &live_badge {
                Some(b) if b.state == "CONNECTED" => match &b.detail {
                    Some(d) => format!("{} — ON ({d})", ext.manifest.name),
                    None => format!("{} — ON", ext.manifest.name),
                },
                Some(b) if !b.text.is_empty() => {
                    format!("{} — {} — Click to toggle popup", ext.manifest.name, b.text)
                }
                _ => format!("{} — Click to toggle popup", ext.manifest.name),
            };

            let initials: String = ext
                .manifest
                .name
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect::<String>()
                .to_ascii_uppercase();

            let mut btn = div()
                .id(SharedString::from(format!("ext_pinned_{folder_name}")))
                .relative()
                .w(px(28.0))
                .h(px(28.0))
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(palette.hover_bg).border_color(palette.coral_primary))
                .tooltip(move |_, cx| simple_tooltip(tip.clone(), is_dark, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if is_popup_target {
                        let anchor = this
                            .anchors
                            .borrow()
                            .ext_toolbar_anchors
                            .get(&folder_name)
                            .copied();
                        this.pending_ext_popup =
                            Some((folder_name.clone(), launch_url.clone(), anchor));
                    } else {
                        this.open_extension_page(&launch_url, cx);
                    }
                    cx.notify();
                }))
                .child(
                    canvas(
                        move |bounds: Bounds<Pixels>, _, _| {
                            anchors_ref.borrow_mut().ext_toolbar_anchors.insert(
                                folder_for_probe.clone(),
                                point(bounds.right(), bounds.bottom() + px(4.0)),
                            );
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(if let Some(ri) = icon_img {
                    let disconnected = live_badge
                        .as_ref()
                        .is_some_and(|b| b.state == "DISCONNECTED");
                    let mut el = img(ri).size(px(18.0));
                    if disconnected {
                        el = el.opacity(0.72);
                    }
                    el.into_any_element()
                } else {
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.coral_primary)
                        .child(if initials.is_empty() {
                            "EX".to_string()
                        } else {
                            initials
                        })
                        .into_any_element()
                });

            if let Some(badge) = &live_badge {
                if !badge.text.is_empty() {
                    btn = btn.child(
                        div()
                            .absolute()
                            .right(px(-2.0))
                            .bottom(px(-2.0))
                            .px(px(3.0))
                            .py(px(0.5))
                            .rounded(px(4.0))
                            .bg(badge.to_hsla())
                            .border_1()
                            .border_color(palette.chrome_bg)
                            .text_size(px(7.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui::white())
                            .child(badge.text.clone()),
                    );
                }
            }

            pinned_ext_buttons.push(btn.into_any_element());
        }

        // Extensions Stack Button (puzzle piece)
        let stack_open = self
            .ext_popup
            .as_ref()
            .is_some_and(|p| p.folder_name == EXT_STACK_MENU_ID);
        let unpinned_exts: Vec<&InstalledExtension> = enabled_user_exts
            .iter()
            .filter(|e| !self.is_extension_pinned(&e.folder_name))
            .collect();
        let unpinned_vpn_on = unpinned_exts.iter().any(|e| {
            self.ext_badges
                .get(&e.folder_name)
                .is_some_and(|b| b.state == "CONNECTED")
        });
        let unpinned_vpn_warn = unpinned_exts.iter().any(|e| {
            self.ext_badges
                .get(&e.folder_name)
                .is_some_and(|b| b.state == "BLOCKED" || b.state == "ERROR")
        });
        let stack_tip = if enabled_user_exts.is_empty() {
            "Extensions — Click to open extension stack".to_string()
        } else {
            format!(
                "Extensions ({} installed) — Click to open extension stack",
                enabled_user_exts.len()
            )
        };
        let stack_anchors = self.anchors.clone();
        let mut stack_btn = div()
            .id("ext_stack_btn")
            .relative()
            .w(px(28.0))
            .h(px(28.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(if stack_open {
                hsla_alpha(palette.brand_pink, 0.16)
            } else {
                palette.card_bg
            })
            .border_1()
            .border_color(if stack_open {
                palette.brand_pink
            } else {
                palette.border_subtle
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(palette.hover_bg).border_color(palette.coral_primary))
            .tooltip(move |_, cx| simple_tooltip(stack_tip.clone(), is_dark, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                let anchor = this.anchors.borrow().ext_stack_anchor;
                this.pending_ext_stack_toggle = Some(anchor);
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| {
                        stack_anchors.borrow_mut().ext_stack_anchor =
                            Some(point(bounds.right(), bounds.bottom() + px(4.0)));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(icon_svg(
                ToolbarIcon::Extensions,
                px(15.0),
                if stack_open {
                    palette.coral_primary
                } else {
                    palette.text_secondary
                },
            ));

        if unpinned_vpn_on || unpinned_vpn_warn {
            stack_btn = stack_btn.child(
                div()
                    .absolute()
                    .right(px(-1.5))
                    .bottom(px(-1.5))
                    .w(px(8.5))
                    .h(px(8.5))
                    .rounded_full()
                    .bg(if unpinned_vpn_on {
                        status_green()
                    } else {
                        danger_red()
                    })
                    .border_1()
                    .border_color(palette.chrome_bg),
            );
        } else if !enabled_user_exts.is_empty() {
            let cnt = enabled_user_exts.len();
            let cnt_txt = if cnt > 9 {
                "9+".to_string()
            } else {
                cnt.to_string()
            };
            stack_btn = stack_btn.child(
                div()
                    .absolute()
                    .right(px(-2.0))
                    .bottom(px(-2.0))
                    .px(px(3.5))
                    .rounded(px(4.0))
                    .bg(if is_dark {
                        rgb_hex(0x4C3E72)
                    } else {
                        rgb_hex(0x475569)
                    })
                    .border_1()
                    .border_color(palette.chrome_bg)
                    .text_size(px(7.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(gpui::white())
                    .child(cnt_txt),
            );
        }

        // Shields Pill Counter
        let shields_label = if host_rule.shields_enabled {
            format!("{tab_blocked} | {}", self.shields.total_blocked_count())
        } else {
            "OFF".to_string()
        };
        let shields_btn = div()
            .id("shields_pill_btn")
            .h(px(28.0))
            .px(px(9.0))
            .flex_shrink_0()
            .rounded(px(14.0))
            .bg(if host_rule.shields_enabled {
                hsla_alpha(palette.brand_pink, 0.14)
            } else {
                palette.card_bg
            })
            .border_1()
            .border_color(if host_rule.shields_enabled {
                palette.brand_pink
            } else {
                palette.border_subtle
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .hover(|s| s.bg(palette.hover_bg))
            .tooltip(move |_, cx| {
                simple_tooltip("Open adblock-rust Shields panel", is_dark, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_panel(SideTool::Shields, Some(cx));
                cx.notify();
            }))
            .child(icon_svg(
                ToolbarIcon::Shield,
                px(13.5),
                if host_rule.shields_enabled {
                    palette.coral_primary
                } else {
                    palette.text_muted
                },
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if host_rule.shields_enabled {
                        palette.coral_primary
                    } else {
                        palette.text_muted
                    })
                    .child(shields_label),
            );

        // Theme Cycle Pill
        let theme_btn = div()
            .id("theme_cycle_btn")
            .h(px(28.0))
            .px(px(9.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .text_size(px(11.5))
            .text_color(palette.text_secondary)
            .cursor_pointer()
            .hover(|s| s.bg(palette.hover_bg).border_color(palette.coral_primary))
            .tooltip(move |_, cx| {
                simple_tooltip("Cycle theme: System / Light / Dark", is_dark, cx)
            })
            .on_click(cx.listener(|this, _, window, cx| {
                let next = this.settings.theme_mode.next();
                this.set_theme_mode(next, window, cx);
            }))
            .child(self.settings.theme_mode.short_badge());

        // Zoom Pill
        let zoom_btn = div()
            .id("zoom_reset_btn")
            .h(px(28.0))
            .px(px(8.0))
            .flex_shrink_0()
            .rounded(px(8.0))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .text_size(px(11.5))
            .text_color(palette.text_secondary)
            .cursor_pointer()
            .hover(|s| s.bg(palette.hover_bg))
            .tooltip(move |_, cx| simple_tooltip("Reset Zoom (Ctrl+0)", is_dark, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.adjust_zoom(None, cx);
            }))
            .child(format!("{}%", (zoom * 100.0).round() as i32));

        let nav_right = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .children(pinned_ext_buttons)
            .child(stack_btn)
            .child(shields_btn)
            .child(theme_btn)
            .child(toolbar_icon_btn(
                "tool_zapper",
                ToolbarIcon::Zap,
                "Element Picker / Zapper — click page element to block",
                palette,
                false,
                current_url != NEWTAB_URL,
                cx.listener(|this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.trigger_element_zapper();
                        }
                    }
                }),
            ))
            .child(zoom_btn)
            .child(toolbar_icon_btn(
                "tool_find",
                ToolbarIcon::Find,
                "Find in page (Ctrl+F)",
                palette,
                self.find_bar_open,
                true,
                cx.listener(|this, _, window, cx| {
                    this.find_bar_open = !this.find_bar_open;
                    if this.find_bar_open {
                        ensure_parent_hwnd_focus(this.parent_handle.hwnd_raw());
                        this.find_input
                            .update(cx, |ti, cx| ti.focus_and_select_all(window, cx));
                    }
                    cx.notify();
                }),
            ))
            .child(toolbar_icon_btn(
                "tool_open_file",
                ToolbarIcon::OpenFolder,
                "Open Local PDF / HTML (Ctrl+O)",
                palette,
                false,
                true,
                cx.listener(|this, _, _, cx| {
                    this.open_local_pdf_or_html(cx);
                    cx.notify();
                }),
            ))
            .child(toolbar_icon_btn(
                "tool_print",
                ToolbarIcon::Print,
                "Print (Ctrl+P)",
                palette,
                false,
                true,
                cx.listener(|this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.print();
                        }
                    }
                }),
            ))
            .child(toolbar_icon_btn(
                "tool_devtools",
                ToolbarIcon::DevTools,
                "Open DevTools (F12)",
                palette,
                false,
                true,
                cx.listener(|this, _, _, _| {
                    if !this.tabs.is_empty() {
                        if let Some(wv) = &this.active_tab().webview {
                            wv.open_devtools();
                        }
                    }
                }),
            ));

        let row2 = div()
            .w_full()
            .h(px(32.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(nav_left)
            .child(omnibox)
            .child(nav_right);

        let mut top = div()
            .w_full()
            .px(px(10.0))
            .py(px(6.0))
            .bg(palette.chrome_bg)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if this.ext_popup.is_none() {
                        ensure_parent_hwnd_focus(this.parent_handle.hwnd_raw());
                    }
                }),
            )
            .child(row1)
            .child(row2);

        // --- Row 3: Optional Bookmarks Bar ---
        if self.settings.show_bookmarks_bar {
            let mut bm_pills: Vec<AnyElement> = Vec::new();
            for bm in self
                .bookmarks
                .iter()
                .filter(|b| b.folder == "Bookmarks Bar")
            {
                let display_title = if bm.title.trim().is_empty() {
                    friendly_host_title(&bm.url)
                } else {
                    bm.title.clone()
                };
                let url = bm.url.clone();
                let tip_url = bm.url.clone();
                bm_pills.push(
                    div()
                        .id(SharedString::from(format!("bm_bar_{}", bm.id)))
                        .px(px(8.0))
                        .py(px(3.0))
                        .flex_shrink_0()
                        .rounded(px(6.0))
                        .bg(palette.bookmark_pill_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover_bg).text_color(palette.text_primary))
                        .tooltip(move |_, cx| simple_tooltip(tip_url.clone(), is_dark, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.navigate_active_tab(&url, cx);
                            cx.notify();
                        }))
                        .child(truncate_str(&display_title, 22))
                        .into_any_element(),
                );
            }
            top = top.child(
                div()
                    .w_full()
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .flex_shrink_0()
                            .child("Bookmarks:"),
                    )
                    .child(
                        div()
                            .id("bookmarks_bar_scroll")
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .children(bm_pills),
                    ),
            );
        }

        // --- Row 4: Conditional Find-in-Page Bar ---
        if self.find_bar_open {
            let find_entity = self.find_input.clone();
            let find_entity_prev = self.find_input.clone();
            top = top.child(
                div()
                    .w_full()
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.coral_primary)
                            .child("Find in Page:"),
                    )
                    .child(
                        div()
                            .w(px(240.0))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(palette.input_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .child(self.find_input.clone()),
                    )
                    .child(panel_secondary_btn(
                        "find_next_btn",
                        "Next",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            let q = find_entity.read(cx).text().to_string();
                            if !this.tabs.is_empty() {
                                if let Some(wv) = &this.active_tab().webview {
                                    wv.find_in_page(&q, false);
                                }
                            }
                        }),
                    ))
                    .child(panel_secondary_btn(
                        "find_prev_btn",
                        "Prev",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            let q = find_entity_prev.read(cx).text().to_string();
                            if !this.tabs.is_empty() {
                                if let Some(wv) = &this.active_tab().webview {
                                    wv.find_in_page(&q, true);
                                }
                            }
                        }),
                    ))
                    .child(panel_secondary_btn(
                        "find_close_btn",
                        "Close",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.find_bar_open = false;
                            cx.notify();
                        }),
                    )),
            );
        }

        top.into_any_element()
    }

    fn render_left_rail(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.left_rail_expanded;
        let on_canvas = !self.tabs.is_empty() && self.active_tab().url == NEWTAB_URL;
        let is_dark = palette.is_dark;

        let mut rail_items: Vec<AnyElement> = Vec::with_capacity(9);

        rail_items.push(nav_rail_btn(
            "rail_canvas",
            ToolbarIcon::Canvas,
            "Flow Canvas",
            expanded,
            on_canvas,
            palette,
            is_dark,
            cx.listener(|this, _, _, cx| {
                this.navigate_active_tab(NEWTAB_URL, cx);
                cx.notify();
            }),
        ));

        let tools = [
            (SideTool::Shields, ToolbarIcon::Shield, "rail_shields"),
            (SideTool::Bookmarks, ToolbarIcon::Bookmark, "rail_bookmarks"),
            (SideTool::History, ToolbarIcon::History, "rail_history"),
            (SideTool::Downloads, ToolbarIcon::Downloads, "rail_downloads"),
            (SideTool::Extensions, ToolbarIcon::Extensions, "rail_extensions"),
            (SideTool::Passwords, ToolbarIcon::Passwords, "rail_passwords"),
            (SideTool::Memory, ToolbarIcon::MemoryChip, "rail_memory"),
            (SideTool::Sync, ToolbarIcon::CloudSync, "rail_sync"),
            (SideTool::Settings, ToolbarIcon::Settings, "rail_settings"),
        ];

        let active_dl_count = self.live_downloads.len();
        let active_dl_progress: Option<f32> = if active_dl_count > 0 {
            let mut sum_recv = 0u64;
            let mut sum_tot = 0u64;
            let mut all_known = true;
            for d in self.live_downloads.values() {
                if let Some(tot) = d.total_bytes.filter(|&t| t > 0) {
                    sum_recv = sum_recv.saturating_add(d.bytes_received.min(tot));
                    sum_tot = sum_tot.saturating_add(tot);
                } else {
                    all_known = false;
                }
            }
            if all_known && sum_tot > 0 {
                Some((sum_recv as f64 / sum_tot as f64).clamp(0.0, 1.0) as f32)
            } else {
                None
            }
        } else {
            None
        };
        let active_dl_all_paused =
            active_dl_count > 0 && self.live_downloads.values().all(|d| d.paused);

        for (tool, icon, id) in tools {
            let active = self.active_panel == Some(tool);
            let mut item = nav_rail_btn(
                id,
                icon,
                tool.label(),
                expanded,
                active,
                palette,
                is_dark,
                cx.listener(move |this, _, _, cx| {
                    this.toggle_panel(tool, Some(cx));
                    cx.notify();
                }),
            );
            if tool == SideTool::Downloads && active_dl_count > 0 {
                let badge_col = if active_dl_all_paused {
                    warning_amber()
                } else {
                    palette.coral_primary
                };
                let bar_frac = active_dl_progress.unwrap_or(0.35).max(0.08);
                let badge_text = if let Some(p) = active_dl_progress {
                    if expanded {
                        format!("{:.0}%", p * 100.0)
                    } else {
                        format!("{active_dl_count}")
                    }
                } else {
                    format!("{active_dl_count}")
                };
                item = div()
                    .relative()
                    .w_full()
                    .child(item)
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .right(px(2.0))
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(999.0))
                            .bg(badge_col)
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui::white())
                            .child(badge_text),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(5.0))
                            .right(px(5.0))
                            .bottom(px(2.0))
                            .h(px(3.0))
                            .rounded(px(999.0))
                            .bg(palette.hover_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(bar_frac))
                                    .rounded(px(999.0))
                                    .bg(badge_col),
                            ),
                    )
                    .into_any_element();
            }
            rail_items.push(item);
        }

        div()
            .id("rustbrowser_left_rail")
            .w(px(if expanded { 164.0 } else { 50.0 }))
            .h_full()
            .flex_shrink_0()
            .px(px(6.0))
            .py(px(10.0))
            .bg(palette.chrome_bg)
            .border_r_1()
            .border_color(palette.border_subtle)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.left_rail_expanded != *hovered {
                    this.left_rail_expanded = *hovered;
                    cx.notify();
                }
            }))
            .children(rail_items)
            .into_any_element()
    }

    fn render_right_focus_panel(
        &mut self,
        palette: &ThemePalette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tool = self.active_panel?;

        let body = match tool {
            SideTool::Shields => self.ui_shields_panel(palette, cx),
            SideTool::Bookmarks => self.ui_bookmarks_panel(palette, cx),
            SideTool::History => self.ui_history_panel(palette, cx),
            SideTool::Downloads => self.ui_downloads_panel(palette, cx),
            SideTool::Extensions => self.ui_extensions_panel(palette, cx),
            SideTool::Passwords => self.ui_passwords_panel(palette, cx),
            SideTool::Memory => self.ui_memory_panel(palette, cx),
            SideTool::Sync => self.ui_drive_sync_panel(palette, cx),
            SideTool::Settings => self.ui_settings_panel(palette, window, cx),
        };

        Some(
            div()
                .w(px(376.0))
                .h_full()
                .flex_shrink_0()
                .bg(palette.chrome_bg)
                .border_l_1()
                .border_color(palette.border_subtle)
                .flex()
                .flex_col()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        ensure_parent_hwnd_focus(this.parent_handle.hwnd_raw());
                    }),
                )
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(11.0))
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child(tool.label()),
                        )
                        .child(panel_secondary_btn(
                            "close_right_panel_btn",
                            "Close",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.active_panel = None;
                                this.pending_remove_ext_folder = None;
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .id("right_panel_scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(body),
                )
                .into_any_element(),
        )
    }

    fn apply_site_rule_change(
        &mut self,
        host: &str,
        current_url: &str,
        mutator: impl FnOnce(&mut crate::storage::SiteShieldRule),
        cx: &mut Context<Self>,
    ) {
        if host.is_empty() {
            return;
        }
        let mut rule = self.shields.get_site_rule(host);
        let original = rule.clone();
        mutator(&mut rule);
        if rule != original {
            let _ = self.db.save_site_shield(&rule);
            self.shields.update_site_rule(rule.clone());
            if rule.shields_enabled != original.shields_enabled {
                let idx = self.active_tab_index();
                let toggled_bare = host.to_ascii_lowercase();
                let toggled_bare = toggled_bare.strip_prefix("www.").unwrap_or(&toggled_bare).to_string();
                for (i, t) in self.tabs.iter_mut().enumerate() {
                    if i == idx {
                        continue;
                    }
                    let th = extract_host(&t.url);
                    let tb = th.strip_prefix("www.").unwrap_or(&th);
                    if !tb.is_empty() && tb == toggled_bare && t.webview.is_some() {
                        if let Some(wv) = &mut t.webview {
                            wv.set_visible_cached(false);
                        }
                        t.webview = None;
                        t.discarded = true;
                    }
                }
                if let Some(wv) = &mut self.tabs[idx].webview {
                    wv.set_visible_cached(false);
                }
                self.tabs[idx].webview = None;
                self.navigate_active_tab(current_url, cx);
            } else if !self.tabs.is_empty() {
                if let Some(wv) = &self.active_tab().webview {
                    wv.set_scripts_enabled(!(rule.shields_enabled && rule.block_scripts));
                    wv.reload();
                }
            }
            cx.notify();
        }
    }

    fn ui_shields_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let current_url = if !self.tabs.is_empty() {
            self.active_tab().url.clone()
        } else {
            NEWTAB_URL.to_string()
        };
        let host = extract_host(&current_url);
        let display_host = if host.is_empty() {
            "Global Defaults".to_string()
        } else {
            host.clone()
        };
        let rule = self.shields.get_site_rule(&host);
        let host_blocked = self.shields.host_blocked_count(&host);

        let h1 = host.clone();
        let u1 = current_url.clone();
        let h2 = host.clone();
        let u2 = current_url.clone();
        let h3 = host.clone();
        let u3 = current_url.clone();
        let h4 = host.clone();
        let u4 = current_url.clone();
        let h5 = host.clone();
        let u5 = current_url.clone();
        let h6 = host.clone();
        let u6 = current_url.clone();

        let site_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(display_host),
                        )
                        .child(status_pill(
                            format!("{host_blocked} blocked"),
                            palette.brand_pink,
                            palette.coral_primary,
                        )),
                )
                .child(toggle_row(
                    "sh_enabled",
                    rule.shields_enabled,
                    "Shields active",
                    "Block ads, trackers, and malicious scripts",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(&h1, &u1, |r| r.shields_enabled = !r.shields_enabled, cx);
                    }),
                ))
                .child(toggle_row(
                    "sh_js",
                    rule.block_scripts,
                    "Block all JavaScript",
                    "Disables JS execution on this host",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(&h2, &u2, |r| r.block_scripts = !r.block_scripts, cx);
                    }),
                ))
                .child(toggle_row(
                    "sh_3p_js",
                    rule.block_third_party_scripts,
                    "Block 3rd-party scripts",
                    "Stops external ad & tracking scripts",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(
                            &h3,
                            &u3,
                            |r| r.block_third_party_scripts = !r.block_third_party_scripts,
                            cx,
                        );
                    }),
                ))
                .child(toggle_row(
                    "sh_3p_cookies",
                    rule.block_third_party_cookies,
                    "Block 3rd-party cookies",
                    "Strips cross-origin Cookie headers",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(
                            &h4,
                            &u4,
                            |r| r.block_third_party_cookies = !r.block_third_party_cookies,
                            cx,
                        );
                    }),
                ))
                .child(toggle_row(
                    "sh_https",
                    rule.https_upgrade,
                    "HTTPS-Only upgrade",
                    "Upgrades insecure http:// connections",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(&h5, &u5, |r| r.https_upgrade = !r.https_upgrade, cx);
                    }),
                ))
                .child(toggle_row(
                    "sh_fp",
                    rule.fingerprint_protection,
                    "Fingerprinting protection",
                    "Canvas noise, WebGL masking, GPC & DNT",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.apply_site_rule_change(
                            &h6,
                            &u6,
                            |r| r.fingerprint_protection = !r.fingerprint_protection,
                            cx,
                        );
                    }),
                ))
                .into_any_element(),
        );

        let sync_sub = self
            .settings
            .last_filter_update
            .as_deref()
            .map(|t| format!("Last remote sync: {t}"))
            .unwrap_or_else(|| "Using built-in EasyList + EasyPrivacy subset".to_string());
        let updating = self.filter_updating;
        let updater_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Filter List Updater"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(sync_sub),
                )
                .children(self.last_filter_report.clone().map(|msg| {
                    div()
                        .text_size(px(11.5))
                        .text_color(status_green())
                        .child(msg)
                }))
                .child(
                    div()
                        .pt(px(2.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(panel_secondary_btn(
                            "update_filters_btn",
                            if updating {
                                "Updating Filter Lists..."
                            } else {
                                "Update Remote Lists"
                            },
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                if !this.filter_updating {
                                    this.trigger_filter_update();
                                    cx.notify();
                                }
                            }),
                        ))
                        .children((current_url != NEWTAB_URL).then(|| {
                            panel_secondary_btn(
                                "shields_zapper_btn",
                                "Element Zapper",
                                palette,
                                cx.listener(|this, _, _, _| {
                                    if !this.tabs.is_empty() {
                                        if let Some(wv) = &this.active_tab().webview {
                                            wv.trigger_element_zapper();
                                        }
                                    }
                                }),
                            )
                        })),
                )
                .into_any_element(),
        );

        let cf_input = self.custom_filter_input.clone();
        let mut cf_rows: Vec<AnyElement> = Vec::new();
        for cf in &self.custom_filters {
            let cf_id = cf.id;
            let active = cf.enabled;
            let rule_txt = truncate_str(&cf.rule, 30);
            cf_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(checkbox_pill(
                        SharedString::from(format!("cf_chk_{cf_id}")),
                        active,
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            let _ = this.db.toggle_custom_filter(cf_id, !active);
                            this.custom_filters = this.db.list_custom_filters();
                            this.shields
                                .rebuild_with_custom_filters(this.custom_filters.clone());
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(palette.text_secondary)
                            .truncate()
                            .child(rule_txt),
                    )
                    .child(panel_icon_delete_btn(
                        SharedString::from(format!("cf_del_{cf_id}")),
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            let _ = this.db.delete_custom_filter(cf_id);
                            this.custom_filters = this.db.list_custom_filters();
                            this.shields
                                .rebuild_with_custom_filters(this.custom_filters.clone());
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            );
        }

        let custom_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Custom User Filters"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(palette.input_bg)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .child(self.custom_filter_input.clone()),
                        )
                        .child(panel_accent_btn(
                            "add_custom_filter_btn",
                            "Add",
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                let rule_str = cf_input.read(cx).text().trim().to_string();
                                if !rule_str.is_empty() {
                                    cf_input.update(cx, |ti, cx| ti.clear(cx));
                                    let _ = this.db.add_custom_filter(&rule_str);
                                    this.custom_filters = this.db.list_custom_filters();
                                    this.shields
                                        .rebuild_with_custom_filters(this.custom_filters.clone());
                                    cx.notify();
                                }
                            }),
                        )),
                )
                .children(cf_rows)
                .into_any_element(),
        );

        let is_dark = palette.is_dark;
        let log = self.shields.recent_blocked_log();
        let log_children: Vec<AnyElement> = if log.is_empty() {
            vec![
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child("No requests blocked yet in this session.")
                    .into_any_element(),
            ]
        } else {
            log.into_iter()
                .take(20)
                .enumerate()
                .map(|(i, entry)| {
                    let tip = format!("Host: {} — {}", entry.host, entry.reason);
                    div()
                        .id(SharedString::from(format!("blocked_log_{i}")))
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .truncate()
                        .tooltip(move |_, cx| simple_tooltip(tip.clone(), is_dark, cx))
                        .child(format!(
                            "[{}] ({}) {}",
                            entry.timestamp,
                            entry.resource_type,
                            truncate_str(&entry.blocked_url, 42)
                        ))
                        .into_any_element()
                })
                .collect()
        };

        let telemetry_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .pb(px(2.0))
                        .child("Live Blocked Telemetry"),
                )
                .children(log_children)
                .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(site_card)
            .child(updater_card)
            .child(custom_card)
            .child(telemetry_card)
            .into_any_element()
    }

    fn ui_bookmarks_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let on_web = !self.tabs.is_empty() && self.active_tab().url != NEWTAB_URL;
        let mut cards: Vec<AnyElement> = Vec::new();
        for bm in &self.bookmarks {
            let bm_id = bm.id;
            let bm_url = bm.url.clone();
            let title = bm.title.clone();
            let short_url = truncate_str(&bm.url, 36);
            cards.push(panel_card(
                palette,
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(short_url),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .child(panel_secondary_btn(
                                SharedString::from(format!("bm_open_{bm_id}")),
                                "Open",
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    this.navigate_active_tab(&bm_url, cx);
                                    cx.notify();
                                }),
                            ))
                            .child(panel_icon_delete_btn(
                                SharedString::from(format!("bm_del_{bm_id}")),
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    let _ = this.db.delete_bookmark(bm_id);
                                    this.bookmarks = this.db.list_bookmarks();
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element(),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(on_web.then(|| {
                panel_accent_btn(
                    "bm_current_page",
                    "Bookmark Current Page",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.toggle_bookmark_for_active_tab();
                        cx.notify();
                    }),
                )
            }))
            .children(cards)
            .into_any_element()
    }

    fn ui_history_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let mut cards: Vec<AnyElement> = Vec::new();
        for h in &self.history {
            let url = h.url.clone();
            let title = truncate_str(&h.title, 34);
            let sub = format!("{} • {} visits", truncate_str(&h.url, 30), h.visit_count);
            let hid = h.id;
            cards.push(panel_card(
                palette,
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(sub),
                            ),
                    )
                    .child(panel_secondary_btn(
                        SharedString::from(format!("hist_open_{hid}")),
                        "Open",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.navigate_active_tab(&url, cx);
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.input_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .child(self.history_filter_input.clone()),
                    )
                    .child(panel_secondary_btn(
                        "hist_clear_btn",
                        "Clear",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            let _ = this.db.clear_history();
                            this.history.clear();
                            cx.notify();
                        }),
                    )),
            )
            .children(cards)
            .into_any_element()
    }

    fn ui_downloads_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let mut cards: Vec<AnyElement> = Vec::new();
        if self.downloads.is_empty() {
            cards.push(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child("No downloads yet.")
                    .into_any_element(),
            );
        } else {
            for dl in &self.downloads {
                let live = self
                    .live_downloads
                    .values()
                    .find(|l| l.db_id == Some(dl.id))
                    .or_else(|| self.live_downloads.values().find(|l| l.path == dl.path))
                    .cloned();
                let err_text = self.download_errors.get(&dl.id).cloned();
                let final_size = self.download_final_sizes.get(&dl.id).copied();

                let (lbl, col): (String, Hsla) = if let Some(ref l) = live {
                    if l.paused {
                        ("Paused".to_string(), warning_amber())
                    } else if let Some(frac) = l.progress_fraction() {
                        (format!("{:.0}%", frac * 100.0), palette.coral_primary)
                    } else {
                        ("Active".to_string(), palette.coral_primary)
                    }
                } else {
                    match dl.status {
                        DownloadStatus::Completed => ("Done".to_string(), status_green()),
                        DownloadStatus::InProgress => ("Active".to_string(), palette.coral_primary),
                        DownloadStatus::Failed => {
                            if err_text
                                .as_deref()
                                .is_some_and(|e| e.eq_ignore_ascii_case("Cancelled"))
                            {
                                ("Cancelled".to_string(), warning_amber())
                            } else {
                                ("Failed".to_string(), danger_red())
                            }
                        }
                    }
                };

                let p_file = dl.path.clone();
                let p_folder = dl.path.clone();
                let dl_id = dl.id;

                let mut header_row = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(dl.filename.clone()),
                    );
                if let Some(streams) = live.as_ref().and_then(|l| l.accelerated_streams) {
                    header_row = header_row.child(status_pill(
                        format!("⚡ {streams}×"),
                        info_cyan(),
                        info_cyan(),
                    ));
                }
                header_row = header_row.child(status_pill(lbl, col, col));

                let mut card_body = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(header_row);

                if let Some(ref l) = live {
                    let bar_col = if l.paused {
                        warning_amber()
                    } else {
                        palette.coral_primary
                    };
                    let track = if let Some(frac) = l.progress_fraction() {
                        div()
                            .w_full()
                            .h(px(7.0))
                            .rounded(px(999.0))
                            .bg(palette.hover_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac.max(0.02)))
                                    .rounded(px(999.0))
                                    .bg(bar_col),
                            )
                    } else {
                        let phase = if l.paused {
                            0.18
                        } else {
                            ((l.started_at.elapsed().as_secs_f32() * 0.75) % 1.32) - 0.32
                        };
                        div()
                            .relative()
                            .w_full()
                            .h(px(7.0))
                            .rounded(px(999.0))
                            .bg(palette.hover_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(relative(phase))
                                    .w(relative(0.32))
                                    .rounded(px(999.0))
                                    .bg(bar_col),
                            )
                    };
                    card_body = card_body.child(track).child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .truncate()
                            .child(l.summary_line()),
                    );
                }

                let subtitle = if live.is_none() {
                    if dl.status == DownloadStatus::Completed {
                        if let Some(sz) = final_size {
                            format!("{} • {}", format_bytes(sz), truncate_str(&dl.path, 34))
                        } else {
                            truncate_str(&dl.path, 44)
                        }
                    } else if let Some(ref err) = err_text {
                        format!("{err} • {}", truncate_str(&dl.path, 32))
                    } else {
                        truncate_str(&dl.path, 44)
                    }
                } else {
                    truncate_str(&dl.path, 44)
                };

                card_body = card_body.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if live.is_none() && dl.status == DownloadStatus::Failed {
                            danger_red()
                        } else {
                            palette.text_muted
                        })
                        .truncate()
                        .child(subtitle),
                );

                let mut actions_row = div().flex().items_center().flex_wrap().gap(px(6.0));
                if let Some(ref l) = live {
                    let op_id = l.download_id;
                    if l.paused {
                        if l.can_resume {
                            actions_row = actions_row.child(panel_accent_btn(
                                SharedString::from(format!("dl_resume_{dl_id}_{op_id}")),
                                "Resume",
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    if resume_download_operation(op_id) {
                                        if let Some(state) = this.live_downloads.get_mut(&op_id) {
                                            state.paused = false;
                                            state.last_sample_at = Instant::now();
                                            state.last_sample_bytes = state.bytes_received;
                                        }
                                        cx.notify();
                                    }
                                }),
                            ));
                        }
                    } else {
                        actions_row = actions_row.child(panel_secondary_btn(
                            SharedString::from(format!("dl_pause_{dl_id}_{op_id}")),
                            "Pause",
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                if pause_download_operation(op_id) {
                                    if let Some(state) = this.live_downloads.get_mut(&op_id) {
                                        state.paused = true;
                                        state.speed_bps = 0.0;
                                    }
                                    cx.notify();
                                }
                            }),
                        ));
                    }
                    actions_row = actions_row
                        .child(panel_secondary_btn(
                            SharedString::from(format!("dl_cancel_{dl_id}_{op_id}")),
                            "Cancel",
                            palette,
                            cx.listener(move |_, _, _, cx| {
                                let _ = cancel_download_operation(op_id);
                                cx.notify();
                            }),
                        ))
                        .child(panel_secondary_btn(
                            SharedString::from(format!("dl_folder_{dl_id}")),
                            "Open Folder",
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                this.reveal_downloaded_file(&p_folder);
                                cx.notify();
                            }),
                        ));
                } else {
                    if dl.status == DownloadStatus::Completed {
                        actions_row = actions_row.child(panel_secondary_btn(
                            SharedString::from(format!("dl_open_{dl_id}")),
                            "Open File",
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                this.open_downloaded_file(&p_file);
                                cx.notify();
                            }),
                        ));
                    }
                    actions_row = actions_row.child(panel_secondary_btn(
                        SharedString::from(format!("dl_folder_{dl_id}")),
                        "Open Folder",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.reveal_downloaded_file(&p_folder);
                            cx.notify();
                        }),
                    ));
                }

                cards.push(panel_card(
                    palette,
                    card_body.child(actions_row).into_any_element(),
                ));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(panel_secondary_btn(
                "dl_clear_btn",
                "Clear Download History",
                palette,
                cx.listener(|this, _, _, cx| {
                    let _ = this.db.clear_downloads();
                    this.downloads.clear();
                    this.download_final_sizes.clear();
                    this.download_errors.clear();
                    cx.notify();
                }),
            ))
            .children(cards)
            .into_any_element()
    }

    fn ui_extensions_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let store_in = self.store_ext_input.clone();
        let installing = self.ext_installing;

        let installer_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("WebView2 Chrome / Edge MV3 Extensions"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child("Install from Chrome Web Store, Edge Add-ons, unpacked folders, or .crx / .zip."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(palette.input_bg)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .child(self.store_ext_input.clone()),
                        )
                        .child(panel_secondary_btn(
                            "ext_store_install_btn",
                            if installing { "Installing..." } else { "Install" },
                            palette,
                            cx.listener(move |this, _, _, cx| {
                                let spec = store_in.read(cx).text().trim().to_string();
                                if !this.ext_installing && !spec.is_empty() {
                                    this.start_store_extension_install(None, spec);
                                    cx.notify();
                                }
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(panel_accent_btn(
                            "ext_install_unpacked",
                            "+ Unpacked Folder",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                    match this.extensions.install_unpacked_folder(&folder) {
                                        Ok(ext) => {
                                            this.ext_icon_images.remove(&ext.folder_name);
                                            this.installed_extensions =
                                                this.extensions.scan_installed();
                                            let loaded_now = this.load_extension_into_profile(
                                                &ext.path,
                                                &ext.folder_name,
                                            );
                                            this.set_toast(if loaded_now {
                                                format!("Installed {} — activating...", ext.manifest.name)
                                            } else {
                                                format!(
                                                    "Installed {} — open a web tab to activate",
                                                    ext.manifest.name
                                                )
                                            });
                                        }
                                        Err(e) => this.set_toast(e),
                                    }
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(panel_secondary_btn(
                            "ext_install_crx",
                            "+ Install .crx / .zip",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                if let Some(file) = rfd::FileDialog::new()
                                    .add_filter("Chrome / Edge Extension", &["crx", "zip"])
                                    .pick_file()
                                {
                                    match this.extensions.install_crx_or_zip(&file) {
                                        Ok(ext) => {
                                            this.ext_icon_images.remove(&ext.folder_name);
                                            this.installed_extensions =
                                                this.extensions.scan_installed();
                                            let loaded_now = this.load_extension_into_profile(
                                                &ext.path,
                                                &ext.folder_name,
                                            );
                                            this.set_toast(if loaded_now {
                                                format!("Installed {} — activating...", ext.manifest.name)
                                            } else {
                                                format!(
                                                    "Installed {} — open a web tab to activate",
                                                    ext.manifest.name
                                                )
                                            });
                                        }
                                        Err(e) => this.set_toast(e),
                                    }
                                    cx.notify();
                                }
                            }),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(panel_secondary_btn(
                            "ext_open_cws",
                            "Chrome Web Store ↗",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.open_tab("https://chromewebstore.google.com", false, true, cx);
                                cx.notify();
                            }),
                        ))
                        .child(panel_secondary_btn(
                            "ext_open_edge",
                            "Edge Add-ons ↗",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.open_tab(
                                    "https://microsoftedge.microsoft.com/addons",
                                    false,
                                    true,
                                    cx,
                                );
                                cx.notify();
                            }),
                        )),
                )
                .into_any_element(),
        );

        let active_host = if !self.tabs.is_empty() {
            let h = extract_host(&self.active_tab().url);
            if h.is_empty() { None } else { Some(h) }
        } else {
            None
        };

        let mut ext_cards: Vec<AnyElement> = Vec::new();
        for ext in self.installed_extensions.clone() {
            let enabled = !self.disabled_ext_folders.contains(&ext.folder_name);
            let is_pinned = self.is_extension_pinned(&ext.folder_name);
            let is_confirming_remove =
                self.pending_remove_ext_folder.as_deref() == Some(ext.folder_name.as_str());
            let popup_url = ext.popup_url(active_host.as_deref());
            let options_url = ext.options_url();
            let folder_en = ext.folder_name.clone();
            let name_en = ext.manifest.name.clone();
            let folder_pin = ext.folder_name.clone();
            let folder_ask = ext.folder_name.clone();
            let ext_del = ext.clone();

            let mut card_col = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(ext.manifest.name.clone()),
                        )
                        .child(status_pill(
                            format!("v{} MV{}", ext.manifest.version, ext.manifest.manifest_version),
                            info_cyan(),
                            info_cyan(),
                        )),
                );

            if !ext.manifest.description.is_empty() {
                card_col = card_col.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child(ext.manifest.description.clone()),
                );
            }
            if let Some(id) = &ext.webview2_id {
                card_col = card_col.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(if enabled {
                            status_green()
                        } else {
                            palette.text_muted
                        })
                        .child(if enabled {
                            format!("Active in WebView2 • ID: {}", truncate_str(id, 12))
                        } else {
                            format!("Inactive (Disabled) • ID: {}", truncate_str(id, 12))
                        }),
                );
            }

            if enabled && (popup_url.is_some() || options_url.is_some()) {
                let mut action_row = div().flex().items_center().gap(px(6.0));
                if let Some(url) = popup_url {
                    let f_pop = ext.folder_name.clone();
                    action_row = action_row.child(panel_accent_btn(
                        SharedString::from(format!("ext_pop_{}", ext.folder_name)),
                        "Open Popup",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.pending_ext_popup = Some((f_pop.clone(), url.clone(), None));
                            cx.notify();
                        }),
                    ));
                }
                if let Some(url) = options_url {
                    action_row = action_row.child(panel_secondary_btn(
                        SharedString::from(format!("ext_opt_{}", ext.folder_name)),
                        "Options",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.open_extension_page(&url, cx);
                            cx.notify();
                        }),
                    ));
                }
                card_col = card_col.child(action_row);
            }

            let mut footer_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .id(SharedString::from(format!("ext_en_row_{}", ext.folder_name)))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = !enabled;
                            if next {
                                this.disabled_ext_folders.remove(&folder_en);
                            } else {
                                this.disabled_ext_folders.insert(folder_en.clone());
                            }
                            if !this.tabs.is_empty() {
                                if let Some(wv) = &this.active_tab().webview {
                                    let _ = this.extensions.set_enabled_in_webview(
                                        &wv.raw_webview(),
                                        &name_en,
                                        next,
                                        false,
                                    );
                                }
                            }
                            cx.notify();
                        }))
                        .child(checkbox_indicator(enabled, palette))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child("Enabled"),
                        ),
                );

            if !ext.is_builtin {
                let pin_btn = div()
                    .id(SharedString::from(format!("ext_pin_{}", ext.folder_name)))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(palette.hover_bg)
                    .border_1()
                    .border_color(if is_pinned {
                        palette.coral_primary
                    } else {
                        palette.border_subtle
                    })
                    .text_size(px(11.5))
                    .text_color(if is_pinned {
                        palette.coral_primary
                    } else {
                        palette.text_secondary
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.active_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_pin_extension(&folder_pin);
                        cx.notify();
                    }))
                    .child(if is_pinned { "Unpin" } else { "Pin" });

                let rem_btn = if is_confirming_remove {
                    panel_secondary_btn(
                        SharedString::from(format!("ext_cancel_top_{}", ext.folder_name)),
                        "Cancel",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.pending_remove_ext_folder = None;
                            cx.notify();
                        }),
                    )
                } else {
                    panel_secondary_btn(
                        SharedString::from(format!("ext_remove_{}", ext.folder_name)),
                        "Remove",
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.pending_remove_ext_folder = Some(folder_ask.clone());
                            cx.notify();
                        }),
                    )
                };

                footer_row = footer_row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(pin_btn)
                        .child(rem_btn),
                );
            }
            card_col = card_col.child(footer_row);

            if is_confirming_remove && !ext.is_builtin {
                card_col = card_col.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(9.0))
                        .bg(hsla_alpha(danger_red(), if palette.is_dark { 0.14 } else { 0.08 }))
                        .border_1()
                        .border_color(hsla_alpha(danger_red(), 0.72))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(danger_red())
                                .child(format!("Delete \"{}\"?", ext.manifest.name)),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_secondary)
                                .child("This removes the extension from WebView2 and deletes its local files."),
                        )
                        .child(
                            div()
                                .pt(px(2.0))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "ext_confirm_del_{}",
                                            ext.folder_name
                                        )))
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(danger_red())
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(gpui::white())
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.pending_remove_ext_folder = None;
                                            if this.ext_popup.as_ref().is_some_and(|p| {
                                                p.folder_name == ext_del.folder_name
                                            }) {
                                                this.ext_popup = None;
                                            }
                                            this.ext_icon_images.remove(&ext_del.folder_name);
                                            this.ext_badges.remove(&ext_del.folder_name);
                                            if this.is_extension_pinned(&ext_del.folder_name) {
                                                this.toggle_pin_extension(&ext_del.folder_name);
                                            }
                                            if !this.tabs.is_empty() {
                                                if let Some(wv) = &this.active_tab().webview {
                                                    let _ = this.extensions.set_enabled_in_webview(
                                                        &wv.raw_webview(),
                                                        &ext_del.manifest.name,
                                                        false,
                                                        true,
                                                    );
                                                }
                                            }
                                            let _ = this.extensions.remove_folder(&ext_del);
                                            this.installed_extensions =
                                                this.extensions.scan_installed();
                                            this.set_toast(format!(
                                                "Removed {}",
                                                ext_del.manifest.name
                                            ));
                                            cx.notify();
                                        }))
                                        .child("Confirm Delete"),
                                )
                                .child(panel_secondary_btn(
                                    SharedString::from(format!(
                                        "ext_cancel_box_{}",
                                        ext.folder_name
                                    )),
                                    "Cancel",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.pending_remove_ext_folder = None;
                                        cx.notify();
                                    }),
                                )),
                        ),
                );
            }

            ext_cards.push(panel_card(palette, card_col.into_any_element()));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(installer_card)
            .children(ext_cards)
            .into_any_element()
    }

    fn ui_passwords_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let current_host = if !self.tabs.is_empty() {
            extract_host(&self.active_tab().url)
        } else {
            String::new()
        };
        let has_webview = !self.tabs.is_empty() && self.active_tab().webview.is_some();

        let origin_in = self.new_pw_origin_input.clone();
        let user_in = self.new_pw_user_input.clone();
        let secret_in = self.new_pw_secret_input.clone();
        let label_in = self.new_pw_label_input.clone();

        let form_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Windows Credential Manager Vault"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Secrets are stored encrypted in Windows Credential Manager via keyring."),
                )
                .child(input_box(self.new_pw_origin_input.clone(), palette))
                .child(input_box(self.new_pw_user_input.clone(), palette))
                .child(input_box(self.new_pw_secret_input.clone(), palette))
                .child(input_box(self.new_pw_label_input.clone(), palette))
                .child(panel_accent_btn(
                    "pw_save_btn",
                    "Save to Vault",
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        let o = origin_in.read(cx).text().to_string();
                        let u = user_in.read(cx).text().to_string();
                        let s = secret_in.read(cx).text().to_string();
                        let l = label_in.read(cx).text().to_string();
                        match this.db.save_password(&o, &u, &s, &l) {
                            Ok(()) => {
                                secret_in.update(cx, |ti, cx| ti.clear(cx));
                                this.passwords = this.db.list_password_entries();
                                this.set_toast("Saved to Windows Credential Manager");
                            }
                            Err(e) => this.set_toast(e),
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );

        let mut pw_cards: Vec<AnyElement> = Vec::new();
        for pw in self.passwords.clone() {
            let matches_host = !current_host.is_empty()
                && (pw.origin.eq_ignore_ascii_case(&current_host)
                    || current_host.ends_with(&format!(".{}", pw.origin)));
            let revealed = self
                .revealed_pw
                .as_ref()
                .filter(|(id, _)| *id == pw.id)
                .map(|(_, s)| s.clone());
            let pw_fill = pw.clone();
            let pw_copy = pw.clone();
            let pw_rev = pw.clone();
            let pw_del = pw.clone();

            pw_cards.push(panel_card(
                palette,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(pw.label.clone()),
                            )
                            .children(matches_host.then(|| {
                                status_pill("Current Site", status_green(), status_green())
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child(format!("{} • {}", pw.origin, pw.username)),
                    )
                    .children(revealed.map(|sec| {
                        div()
                            .text_size(px(11.5))
                            .text_color(palette.coral_primary)
                            .child(format!("Secret: {sec}"))
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .children(has_webview.then(|| {
                                panel_secondary_btn(
                                    SharedString::from(format!("pw_fill_{}", pw.id)),
                                    "Auto-Fill",
                                    palette,
                                    cx.listener(move |this, _, _, cx| {
                                        match this
                                            .db
                                            .get_password_secret(&pw_fill.origin, &pw_fill.username)
                                        {
                                            Ok(secret) => {
                                                if let Some(wv) = &this.active_tab().webview {
                                                    wv.autofill_credentials(
                                                        &pw_fill.username,
                                                        &secret,
                                                    );
                                                    this.set_toast(format!(
                                                        "Auto-filled {}",
                                                        pw_fill.username
                                                    ));
                                                }
                                            }
                                            Err(e) => this.set_toast(e),
                                        }
                                        cx.notify();
                                    }),
                                )
                            }))
                            .child(panel_secondary_btn(
                                SharedString::from(format!("pw_copy_{}", pw.id)),
                                "Copy",
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    match this
                                        .db
                                        .get_password_secret(&pw_copy.origin, &pw_copy.username)
                                    {
                                        Ok(secret) => {
                                            cx.write_to_clipboard(ClipboardItem::new_string(secret));
                                            this.set_toast("Password copied to clipboard");
                                        }
                                        Err(e) => this.set_toast(e),
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_secondary_btn(
                                SharedString::from(format!("pw_rev_{}", pw.id)),
                                "Reveal",
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    match this
                                        .db
                                        .get_password_secret(&pw_rev.origin, &pw_rev.username)
                                    {
                                        Ok(secret) => this.revealed_pw = Some((pw_rev.id, secret)),
                                        Err(e) => this.set_toast(e),
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_icon_delete_btn(
                                SharedString::from(format!("pw_del_{}", pw.id)),
                                palette,
                                cx.listener(move |this, _, _, cx| {
                                    let _ = this.db.delete_password(
                                        pw_del.id,
                                        &pw_del.origin,
                                        &pw_del.username,
                                    );
                                    this.passwords = this.db.list_password_entries();
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element(),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(form_card)
            .children(pw_cards)
            .into_any_element()
    }

    fn ui_memory_panel(&mut self, palette: &ThemePalette, cx: &mut Context<Self>) -> AnyElement {
        let mins = self.settings.tab_sleep_minutes;
        let summary_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Engine & Memory Saver"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child(format!("Runtime: {} • UI: GPUI DirectX 11", self.runtime_version)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child("Auto-sleep idle tabs:"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(panel_secondary_btn(
                                    "mem_mins_dec",
                                    "−",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.settings.tab_sleep_minutes =
                                            this.settings.tab_sleep_minutes.saturating_sub(5);
                                        let _ = this.db.save_settings(&this.settings);
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    div()
                                        .min_w(px(52.0))
                                        .text_center()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child(if mins == 0 {
                                            "Off".to_string()
                                        } else {
                                            format!("{mins} min")
                                        }),
                                )
                                .child(panel_secondary_btn(
                                    "mem_mins_inc",
                                    "+",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.settings.tab_sleep_minutes =
                                            (this.settings.tab_sleep_minutes + 5).min(120);
                                        let _ = this.db.save_settings(&this.settings);
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .child(panel_secondary_btn(
                    "mem_sleep_all",
                    "Sleep All Background Tabs Now",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        let active_id = this.active_tab_id;
                        let ids: Vec<u64> = this
                            .tabs
                            .iter()
                            .filter(|t| t.id != active_id && t.webview.is_some())
                            .map(|t| t.id)
                            .collect();
                        for id in ids {
                            this.sleep_tab(id);
                        }
                        this.set_toast("Background tabs put into Low Memory mode");
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );

        let mut tab_cards: Vec<AnyElement> = Vec::new();
        for tab in &self.tabs {
            let tid = tab.id;
            let is_active = tid == self.active_tab_id;
            let has_wv = tab.webview.is_some();
            let sleeping = tab.sleeping;
            let (lbl, col) = if is_active {
                ("Active", status_green())
            } else if tab.discarded {
                ("Hibernated", palette.text_muted)
            } else if sleeping {
                ("Sleeping", warning_amber())
            } else if !has_wv {
                ("Canvas", info_cyan())
            } else {
                ("Warm", palette.coral_primary)
            };

            tab_cards.push(panel_card(
                palette,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(truncate_str(&tab.title, 24)),
                            )
                            .child(status_pill(lbl, col, col)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(truncate_str(&tab.url, 42)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .children((!is_active).then(|| {
                                panel_secondary_btn(
                                    SharedString::from(format!("mem_switch_{tid}")),
                                    "Switch",
                                    palette,
                                    cx.listener(move |this, _, _, cx| {
                                        this.switch_to_tab(tid, cx);
                                        cx.notify();
                                    }),
                                )
                            }))
                            .children((!is_active && has_wv && !sleeping).then(|| {
                                panel_secondary_btn(
                                    SharedString::from(format!("mem_sleep_{tid}")),
                                    "Sleep",
                                    palette,
                                    cx.listener(move |this, _, _, cx| {
                                        this.sleep_tab(tid);
                                        cx.notify();
                                    }),
                                )
                            }))
                            .children((!is_active && has_wv).then(|| {
                                panel_secondary_btn(
                                    SharedString::from(format!("mem_hib_{tid}")),
                                    "Hibernate (0 MB)",
                                    palette,
                                    cx.listener(move |this, _, _, cx| {
                                        this.discard_tab(tid);
                                        cx.notify();
                                    }),
                                )
                            })),
                    )
                    .into_any_element(),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(summary_card)
            .children(tab_cards)
            .into_any_element()
    }

    fn ui_settings_panel(
        &mut self,
        palette: &ThemePalette,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cur_mode = self.settings.theme_mode;
        let theme_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Appearance & Theme"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Switch between Light, Dark, or follow your Windows system theme."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .children([ThemeMode::System, ThemeMode::Light, ThemeMode::Dark].map(
                            |mode| {
                                let selected = cur_mode == mode;
                                selectable_pill(
                                    SharedString::from(format!("set_theme_{:?}", mode)),
                                    mode.short_badge(),
                                    selected,
                                    palette,
                                    cx.listener(move |this, _, window, cx| {
                                        this.set_theme_mode(mode, window, cx);
                                    }),
                                )
                            },
                        )),
                )
                .into_any_element(),
        );

        let restore = self.settings.restore_last_session;
        let startup_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("On Startup"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Choose what RustBrowser opens when you launch the browser."),
                )
                .child(radio_row(
                    "startup_home",
                    !restore,
                    "Open the Home Page",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.restore_last_session = false;
                        let _ = this.db.save_settings(&this.settings);
                        cx.notify();
                    }),
                ))
                .child(radio_row(
                    "startup_restore",
                    restore,
                    "Continue where you left off (reopen last open tabs)",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.restore_last_session = true;
                        let _ = this.db.save_settings(&this.settings);
                        this.persist_session_tabs();
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );

        let cur_eng = self.settings.search_engine;
        let home_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Home Page & Search"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child("Home & New Tab URL:"),
                )
                .child(input_box(self.home_url_input.clone(), palette))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(panel_secondary_btn(
                            "set_home_google",
                            "Default (google.co.id)",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.settings.home_url = DEFAULT_HOME_URL.to_string();
                                this.home_url_input
                                    .update(cx, |ti, cx| ti.set_text(DEFAULT_HOME_URL, cx));
                                let _ = this.db.save_settings(&this.settings);
                                cx.notify();
                            }),
                        ))
                        .child(panel_secondary_btn(
                            "set_home_canvas",
                            "Use Flow Canvas",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.settings.home_url = NEWTAB_URL.to_string();
                                this.home_url_input
                                    .update(cx, |ti, cx| ti.set_text(NEWTAB_URL, cx));
                                let _ = this.db.save_settings(&this.settings);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .pt(px(2.0))
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child("Default Search Engine:"),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(5.0))
                        .children(
                            [
                                SearchEngine::Google,
                                SearchEngine::DuckDuckGo,
                                SearchEngine::Brave,
                                SearchEngine::Startpage,
                            ]
                            .map(|eng| {
                                selectable_pill(
                                    SharedString::from(format!("set_eng_{:?}", eng)),
                                    eng.label(),
                                    cur_eng == eng,
                                    palette,
                                    cx.listener(move |this, _, _, cx| {
                                        this.settings.search_engine = eng;
                                        let _ = this.db.save_settings(&this.settings);
                                        cx.notify();
                                    }),
                                )
                            }),
                        ),
                )
                .child(toggle_row(
                    "set_https_only",
                    self.settings.https_only,
                    "HTTPS-Only upgrades",
                    "Default for newly visited domains",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.https_only = !this.settings.https_only;
                        let _ = this.db.save_settings(&this.settings);
                        this.shields.update_settings(this.settings.clone());
                        cx.notify();
                    }),
                ))
                .child(toggle_row(
                    "set_3p_cookies",
                    self.settings.block_third_party_cookies,
                    "Block 3rd-party cookies",
                    "Strips cross-site Cookie headers by default",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.block_third_party_cookies =
                            !this.settings.block_third_party_cookies;
                        let _ = this.db.save_settings(&this.settings);
                        this.shields.update_settings(this.settings.clone());
                        cx.notify();
                    }),
                ))
                .child(toggle_row(
                    "set_fp_guard",
                    self.settings.fingerprint_protection,
                    "Fingerprinting guard",
                    "Canvas noise, WebGL masking, GPC & DNT",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.fingerprint_protection =
                            !this.settings.fingerprint_protection;
                        let _ = this.db.save_settings(&this.settings);
                        this.shields.update_settings(this.settings.clone());
                        cx.notify();
                    }),
                ))
                .child(toggle_row(
                    "set_bm_bar",
                    self.settings.show_bookmarks_bar,
                    "Show bookmarks bar",
                    "Shortcut: Ctrl+Shift+B",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.show_bookmarks_bar = !this.settings.show_bookmarks_bar;
                        let _ = this.db.save_settings(&this.settings);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );

        let accel_enabled = self.settings.download_accelerator_enabled;
        let accel_conns = self.settings.download_accelerator_connections.clamp(2, 16);
        let accel_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child("Download Accelerator"),
                        )
                        .child(status_pill(
                            if accel_enabled {
                                format!("⚡ {accel_conns}× Streams")
                            } else {
                                "Off".to_string()
                            },
                            if accel_enabled {
                                info_cyan()
                            } else {
                                palette.text_muted
                            },
                            if accel_enabled {
                                info_cyan()
                            } else {
                                palette.text_muted
                            },
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Splits large downloads (>= 1 MB) across parallel HTTP Range connections for faster speeds."),
                )
                .child(toggle_row(
                    "set_dl_accel",
                    accel_enabled,
                    "Multi-connection accelerator",
                    "Automatically falls back to standard download if server blocks Range",
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.settings.download_accelerator_enabled =
                            !this.settings.download_accelerator_enabled;
                        let _ = this.db.save_settings(&this.settings);
                        this.webview_factory.update_download_accel(
                            this.settings.download_accelerator_enabled,
                            this.settings.download_accelerator_connections,
                        );
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .pt(px(2.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.text_secondary)
                                .child("Parallel streams:"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .children([4u8, 8u8, 12u8, 16u8].map(|n| {
                                    let lbl: &'static str = match n {
                                        4 => "4×",
                                        8 => "8×",
                                        12 => "12×",
                                        _ => "16×",
                                    };
                                    selectable_pill(
                                        SharedString::from(format!("set_dl_accel_n_{n}")),
                                        lbl,
                                        accel_conns == n,
                                        palette,
                                        cx.listener(move |this, _, _, cx| {
                                            this.settings.download_accelerator_connections = n;
                                            let _ = this.db.save_settings(&this.settings);
                                            this.webview_factory.update_download_accel(
                                                this.settings.download_accelerator_enabled,
                                                this.settings.download_accelerator_connections,
                                            );
                                            cx.notify();
                                        }),
                                    )
                                })),
                        ),
                )
                .into_any_element(),
        );

        let sync_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Profile Sync (Export / Import)"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Back up bookmarks, per-site Shields, custom filters, canvas nodes & settings to JSON."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(panel_accent_btn(
                            "sync_export_btn",
                            "Export Sync JSON",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_file_name("rustbrowser-profile-sync.json")
                                    .add_filter("JSON", &["json"])
                                    .save_file()
                                {
                                    let bundle = this.db.export_profile_bundle();
                                    if let Ok(json) = serde_json::to_string_pretty(&bundle) {
                                        let _ = std::fs::write(&path, json);
                                        this.set_toast("Exported profile sync bundle");
                                        cx.notify();
                                    }
                                }
                            }),
                        ))
                        .child(panel_secondary_btn(
                            "sync_import_btn",
                            "Import Sync JSON",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("JSON", &["json"])
                                    .pick_file()
                                {
                                    if let Ok(json) = std::fs::read_to_string(&path) {
                                        match this.db.import_profile_bundle(&json) {
                                            Ok(()) => {
                                                this.settings = this.db.load_settings();
                                                this.home_url_input.update(cx, |ti, cx| {
                                                    ti.set_text(this.settings.home_url.clone(), cx)
                                                });
                                                this.bookmarks = this.db.list_bookmarks();
                                                this.custom_filters = this.db.list_custom_filters();
                                                this.canvas_nodes = this.db.list_canvas_nodes();
                                                this.shields.update_settings(this.settings.clone());
                                                this.webview_factory.update_download_accel(
                                                    this.settings.download_accelerator_enabled,
                                                    this.settings.download_accelerator_connections,
                                                );
                                                this.shields.rebuild_with_custom_filters(
                                                    this.custom_filters.clone(),
                                                );
                                                this.applied_theme_state = None;
                                                this.set_toast("Imported profile sync bundle");
                                            }
                                            Err(e) => this.set_toast(e),
                                        }
                                        cx.notify();
                                    }
                                }
                            }),
                        )),
                )
                .child(
                    div()
                        .pt(px(2.0))
                        .child(panel_secondary_btn(
                            "settings_open_drive_sync_btn",
                            "Open Google Drive Tab Sync →",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.active_panel = Some(SideTool::Sync);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .child(format!("Data folder: {}", self.db.data_dir().display())),
                )
                .into_any_element(),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(theme_card)
            .child(startup_card)
            .child(home_card)
            .child(accel_card)
            .child(sync_card)
            .into_any_element()
    }

    fn ui_drive_sync_panel(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cfg = self.settings.google_drive_sync.clone();
        let cur_mode = cfg.mode;
        let is_busy = self.drive_sync_busy.is_some();
        let is_ready = self.is_drive_sync_ready();

        let open_records = self.collect_open_tab_records();
        let open_tab_count = open_records.len();
        let open_group_count: usize = open_records
            .iter()
            .filter_map(|r| r.group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .collect::<HashSet<_>>()
            .len();
        let private_tab_count = self.tabs.iter().filter(|t| t.incognito).count();

        let (status_dot_col, status_headline) = if let Some(busy_text) = &self.drive_sync_busy {
            (warning_amber(), busy_text.clone())
        } else if cur_mode == DriveSyncMode::CloudApi {
            if self.drive_has_tokens {
                let acct = cfg
                    .connected_email
                    .clone()
                    .unwrap_or_else(|| "Google Drive Connected".to_string());
                (status_green(), format!("Connected: {acct}"))
            } else {
                (palette.text_muted, "Not connected to Google Drive".to_string())
            }
        } else if !cfg.local_drive_dir.trim().is_empty() {
            (
                status_green(),
                format!("Folder ready: {}", truncate_str(cfg.local_drive_dir.trim(), 36)),
            )
        } else {
            (
                palette.text_muted,
                "Select your Google Drive Desktop folder".to_string(),
            )
        };

        let last_sync_line = match &cfg.last_synced_at {
            Some(ts) => format!(
                "Last manual sync: {} • {} {}, {} {}",
                format_sync_timestamp(ts),
                cfg.last_synced_tab_count,
                if cfg.last_synced_tab_count == 1 { "tab" } else { "tabs" },
                cfg.last_synced_group_count,
                if cfg.last_synced_group_count == 1 {
                    "group"
                } else {
                    "groups"
                },
            ),
            None => "No manual backup saved yet".to_string(),
        };

        // 1. Overview & Mode Switch Card
        let mut overview_body = div()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_primary)
                            .child("Manual Tab Backup to Drive"),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(999.0))
                            .bg(hsla_alpha(status_dot_col, 0.16))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(status_dot_col)
                            .child(if is_busy {
                                "Syncing..."
                            } else if is_ready {
                                "Ready"
                            } else {
                                "Setup"
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_secondary)
                    .child(if private_tab_count > 0 {
                        format!(
                            "Currently open: {open_tab_count} tabs • {open_group_count} groups ({private_tab_count} private excluded)"
                        )
                    } else {
                        format!("Currently open: {open_tab_count} tabs • {open_group_count} groups")
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded_full()
                            .bg(status_dot_col)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.0))
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(status_headline),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(palette.text_muted)
                    .child(last_sync_line),
            )
            .child(
                div()
                    .pt(px(2.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(selectable_pill(
                        "drive_mode_cloud_api",
                        DriveSyncMode::CloudApi.label(),
                        cur_mode == DriveSyncMode::CloudApi,
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.settings.google_drive_sync.mode = DriveSyncMode::CloudApi;
                            let _ = this.db.save_settings(&this.settings);
                            cx.notify();
                        }),
                    ))
                    .child(selectable_pill(
                        "drive_mode_desktop_folder",
                        DriveSyncMode::DesktopFolder.label(),
                        cur_mode == DriveSyncMode::DesktopFolder,
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.settings.google_drive_sync.mode = DriveSyncMode::DesktopFolder;
                            if this.settings.google_drive_sync.local_drive_dir.trim().is_empty() {
                                let fname =
                                    this.settings.google_drive_sync.effective_folder_name();
                                if let Some(detected) =
                                    drive_sync::detect_google_drive_desktop_dir(&fname)
                                {
                                    let s = detected.display().to_string();
                                    this.settings.google_drive_sync.local_drive_dir = s.clone();
                                    this.drive_local_dir_input
                                        .update(cx, |ti, cx| ti.set_text(s, cx));
                                }
                            }
                            let _ = this.db.save_settings(&this.settings);
                            cx.notify();
                        }),
                    )),
            );

        if let Some((is_err, msg)) = &self.drive_last_status {
            let banner_col = if *is_err {
                danger_red()
            } else {
                status_green()
            };
            overview_body = overview_body.child(
                div()
                    .p(px(7.0))
                    .rounded(px(7.0))
                    .bg(hsla_alpha(banner_col, 0.12))
                    .border_1()
                    .border_color(hsla_alpha(banner_col, 0.45))
                    .text_size(px(11.0))
                    .text_color(if *is_err {
                        danger_red()
                    } else {
                        palette.text_primary
                    })
                    .child(msg.clone()),
            );
        }

        let overview_card = panel_card(palette, overview_body.into_any_element());

        // 2. Manual Sync Actions Card
        let save_label = if is_busy {
            "Syncing...".to_string()
        } else {
            format!(
                "Save {open_tab_count} Opened {} to Google Drive",
                if open_tab_count == 1 { "Tab" } else { "Tabs" }
            )
        };
        let open_drive_label = match cur_mode {
            DriveSyncMode::CloudApi => "Open in Google Drive",
            DriveSyncMode::DesktopFolder => "Open Sync Folder",
        };
        let actions_card = panel_card(
            palette,
            div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child("Manual Actions"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("Saves tab order, titles, URLs, pinned tabs, and tab groups (names & colors) into rustbrowser-tabs-sync.json."),
                )
                .child(panel_accent_btn(
                    "drive_sync_save_now_btn",
                    save_label,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        this.start_manual_drive_save(cx);
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(panel_secondary_btn(
                            "drive_sync_restore_merge_btn",
                            "Restore (Merge)",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.start_manual_drive_restore(TabRestoreStrategy::Merge, cx);
                                cx.notify();
                            }),
                        ))
                        .child(panel_secondary_btn(
                            "drive_sync_restore_replace_btn",
                            "Restore (Replace)",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.start_manual_drive_restore(TabRestoreStrategy::Replace, cx);
                                cx.notify();
                            }),
                        )),
                )
                .child(panel_secondary_btn(
                    "drive_sync_open_target_btn",
                    open_drive_label,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        match this.settings.google_drive_sync.mode {
                            DriveSyncMode::CloudApi => {
                                let url = drive_sync::drive_web_url(&this.settings.google_drive_sync);
                                this.open_tab(&url, false, true, cx);
                            }
                            DriveSyncMode::DesktopFolder => {
                                let dir = this
                                    .drive_local_dir_input
                                    .read(cx)
                                    .text()
                                    .trim()
                                    .to_string();
                                if !dir.is_empty() {
                                    let _ = std::fs::create_dir_all(&dir);
                                    let _ = open::that(&dir);
                                } else {
                                    this.set_toast("Choose a Drive folder first");
                                }
                            }
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );

        // 3. Connection / Mode Configuration Card
        let config_card = match cur_mode {
            DriveSyncMode::CloudApi => {
                let secret_hint = if self.drive_has_secret {
                    "Client Secret (saved in Credential Manager — leave blank to keep):"
                } else {
                    "Client Secret (optional for Desktop OAuth, stored in Credential Manager):"
                };

                let mut auth_row = div().flex().flex_wrap().items_center().gap(px(6.0));
                if is_busy && self.drive_oauth_cancel.is_some() {
                    auth_row = auth_row.child(panel_secondary_btn(
                        "drive_cancel_oauth_btn",
                        "Cancel Sign-In",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.cancel_google_drive_connect();
                            cx.notify();
                        }),
                    ));
                } else {
                    auth_row = auth_row.child(panel_accent_btn(
                        "drive_connect_btn",
                        if self.drive_has_tokens {
                            "Reconnect Google Drive"
                        } else {
                            "Connect Google Drive"
                        },
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.start_google_drive_connect(cx);
                            cx.notify();
                        }),
                    ));
                    if self.drive_has_tokens {
                        auth_row = auth_row.child(panel_secondary_btn(
                            "drive_disconnect_btn",
                            "Disconnect",
                            palette,
                            cx.listener(|this, _, _, cx| {
                                this.disconnect_google_drive();
                                cx.notify();
                            }),
                        ));
                    }
                }

                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_primary)
                                    .child("Google Drive API Connection"),
                            )
                            .child(panel_secondary_btn(
                                "drive_toggle_guide_btn",
                                if self.drive_show_setup_guide {
                                    "Hide Guide"
                                } else {
                                    "Setup Guide"
                                },
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.drive_show_setup_guide = !this.drive_show_setup_guide;
                                    cx.notify();
                                }),
                            )),
                    );

                if self.drive_show_setup_guide {
                    body = body.child(
                        div()
                            .p(px(8.0))
                            .rounded(px(7.0))
                            .bg(palette.chrome_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .text_size(px(10.5))
                            .text_color(palette.text_secondary)
                            .child("1. Open Google Cloud Console & enable Google Drive API.")
                            .child("2. Create OAuth 2.0 Client ID → Application type: Desktop app.")
                            .child("3. Download JSON & click 'Import OAuth JSON' below (uses least-privilege drive.file scope).")
                            .child("4. Click 'Connect Google Drive' to sign in via browser."),
                    );
                }

                body = body
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(panel_secondary_btn(
                                "drive_import_oauth_json_btn",
                                "Import OAuth JSON",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.import_google_oauth_json(cx);
                                    cx.notify();
                                }),
                            ))
                            .child(panel_secondary_btn(
                                "drive_open_gcp_btn",
                                "Google Cloud Console",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.open_tab(
                                        drive_sync::GOOGLE_CLOUD_CREDENTIALS_URL,
                                        false,
                                        true,
                                        cx,
                                    );
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("OAuth Client ID:"),
                    )
                    .child(input_box(self.drive_client_id_input.clone(), palette))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child(secret_hint),
                    )
                    .child(input_box(self.drive_client_secret_input.clone(), palette))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("Google Drive Folder Name:"),
                    )
                    .child(input_box(self.drive_folder_input.clone(), palette))
                    .child(
                        div()
                            .pt(px(2.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(auth_row)
                            .child(panel_secondary_btn(
                                "drive_save_cfg_btn",
                                "Save Settings",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.save_drive_sync_inputs(cx);
                                    this.set_toast("Saved Google Drive sync settings");
                                    cx.notify();
                                }),
                            )),
                    );

                panel_card(palette, body.into_any_element())
            }
            DriveSyncMode::DesktopFolder => panel_card(
                palette,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_primary)
                            .child("Google Drive for Desktop Folder"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("No OAuth API setup needed — saves rustbrowser-tabs-sync.json directly into your mounted Google Drive folder."),
                    )
                    .child(input_box(self.drive_local_dir_input.clone(), palette))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(panel_secondary_btn(
                                "drive_autodetect_folder_btn",
                                "Auto-Detect Drive",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    let fname =
                                        this.settings.google_drive_sync.effective_folder_name();
                                    if let Some(dir) =
                                        drive_sync::detect_google_drive_desktop_dir(&fname)
                                    {
                                        let s = dir.display().to_string();
                                        this.settings.google_drive_sync.local_drive_dir = s.clone();
                                        this.drive_local_dir_input
                                            .update(cx, |ti, cx| ti.set_text(s.clone(), cx));
                                        let _ = this.db.save_settings(&this.settings);
                                        let msg = format!("Detected Google Drive folder: {s}");
                                        this.drive_last_status = Some((false, msg.clone()));
                                        this.set_toast(msg);
                                    } else {
                                        let msg = "Google Drive Desktop mount not found — click Browse Folder to choose manually.".to_string();
                                        this.drive_last_status = Some((true, msg.clone()));
                                        this.set_toast(msg);
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_secondary_btn(
                                "drive_browse_folder_btn",
                                "Browse Folder...",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(picked) = rfd::FileDialog::new().pick_folder() {
                                        let s = picked.display().to_string();
                                        this.settings.google_drive_sync.local_drive_dir = s.clone();
                                        this.drive_local_dir_input
                                            .update(cx, |ti, cx| ti.set_text(s.clone(), cx));
                                        let _ = this.db.save_settings(&this.settings);
                                        let msg = format!("Selected folder: {s}");
                                        this.drive_last_status = Some((false, msg.clone()));
                                        this.set_toast(msg);
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_secondary_btn(
                                "drive_save_folder_btn",
                                "Save Path",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.save_drive_sync_inputs(cx);
                                    this.set_toast("Saved Google Drive folder path");
                                    cx.notify();
                                }),
                            )),
                    )
                    .into_any_element(),
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(overview_card)
            .child(actions_card)
            .child(config_card)
            .into_any_element()
    }

    fn render_command_palette(
        &mut self,
        palette: &ThemePalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.palette_open {
            return None;
        }
        let q = self
            .palette_input
            .read(cx)
            .text()
            .trim()
            .to_ascii_lowercase();

        let commands = [
            ("New Home Tab (google.co.id)", "cmd:home_tab"),
            ("New Browser Window (Ctrl+N)", "cmd:new_window"),
            ("Open Flow Canvas Workspace", "cmd:canvas"),
            ("New Private / Incognito Tab", "cmd:private"),
            ("Theme: System (Auto)", "cmd:theme_system"),
            ("Theme: Light", "cmd:theme_light"),
            ("Theme: Dark", "cmd:theme_dark"),
            ("Open Shields & Adblock Panel", "cmd:shields"),
            ("Trigger Element Zapper", "cmd:zapper"),
            ("Update Remote Filter Lists", "cmd:update_filters"),
            ("Open WebExtensions Manager", "cmd:extensions"),
            ("Open Password Vault", "cmd:passwords"),
            ("Open Memory Saver", "cmd:memory"),
            ("Open Google Drive Tab Sync", "cmd:drive_sync_panel"),
            ("Sync Opened Tabs to Google Drive Now", "cmd:drive_sync_save"),
            ("Restore Tabs from Google Drive (Merge)", "cmd:drive_sync_restore"),
            ("Open Local PDF / HTML", "cmd:open_file"),
            ("Open DevTools", "cmd:devtools"),
        ];

        let mut rows: Vec<AnyElement> = Vec::new();
        for (idx, (label, code)) in commands.into_iter().enumerate() {
            if q.is_empty() || label.to_ascii_lowercase().contains(&q) {
                rows.push(palette_row(
                    SharedString::from(format!("pal_cmd_{idx}")),
                    format!("⚡  {label}"),
                    palette,
                    cx.listener(move |this, _, window, cx| {
                        this.palette_open = false;
                        match code {
                            "cmd:home_tab" => {
                                let home = this.settings.home_url.clone();
                                this.open_tab(&home, false, true, cx);
                            }
                            "cmd:new_window" => {
                                let shared_env = this.webview_factory.shared_env();
                                window.defer(cx, move |_window, cx| {
                                    open_browser_window(None, shared_env, true, cx);
                                });
                            }
                            "cmd:canvas" => this.open_tab(NEWTAB_URL, false, true, cx),
                            "cmd:private" => {
                                let home = this.settings.home_url.clone();
                                this.open_tab(&home, true, true, cx);
                            }
                            "cmd:theme_system" => this.set_theme_mode(ThemeMode::System, window, cx),
                            "cmd:theme_light" => this.set_theme_mode(ThemeMode::Light, window, cx),
                            "cmd:theme_dark" => this.set_theme_mode(ThemeMode::Dark, window, cx),
                            "cmd:shields" => this.active_panel = Some(SideTool::Shields),
                            "cmd:zapper" => {
                                if !this.tabs.is_empty() {
                                    if let Some(wv) = &this.active_tab().webview {
                                        wv.trigger_element_zapper();
                                    }
                                }
                            }
                            "cmd:update_filters" => this.trigger_filter_update(),
                            "cmd:extensions" => this.active_panel = Some(SideTool::Extensions),
                            "cmd:passwords" => this.active_panel = Some(SideTool::Passwords),
                            "cmd:memory" => this.active_panel = Some(SideTool::Memory),
                            "cmd:drive_sync_panel" => this.active_panel = Some(SideTool::Sync),
                            "cmd:drive_sync_save" => {
                                this.active_panel = Some(SideTool::Sync);
                                this.start_manual_drive_save(cx);
                            }
                            "cmd:drive_sync_restore" => {
                                this.active_panel = Some(SideTool::Sync);
                                this.start_manual_drive_restore(TabRestoreStrategy::Merge, cx);
                            }
                            "cmd:open_file" => this.open_local_pdf_or_html(cx),
                            "cmd:devtools" => {
                                if !this.tabs.is_empty() {
                                    if let Some(wv) = &this.active_tab().webview {
                                        wv.open_devtools();
                                    }
                                }
                            }
                            _ => {}
                        }
                        cx.notify();
                    }),
                ));
            }
        }

        for tab in &self.tabs {
            if q.is_empty()
                || tab.title.to_ascii_lowercase().contains(&q)
                || tab.url.to_ascii_lowercase().contains(&q)
            {
                let tid = tab.id;
                let text = format!("Tab: {} ({})", tab.title, truncate_str(&tab.url, 38));
                rows.push(palette_row(
                    SharedString::from(format!("pal_tab_{tid}")),
                    text,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.palette_open = false;
                        this.switch_to_tab(tid, cx);
                        cx.notify();
                    }),
                ));
            }
        }

        for bm in &self.bookmarks {
            if q.is_empty()
                || bm.title.to_ascii_lowercase().contains(&q)
                || bm.url.to_ascii_lowercase().contains(&q)
            {
                let bmid = bm.id;
                let url = bm.url.clone();
                let text = format!("★  {} ({})", bm.title, truncate_str(&bm.url, 36));
                rows.push(palette_row(
                    SharedString::from(format!("pal_bm_{bmid}")),
                    text,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.palette_open = false;
                        this.navigate_active_tab(&url, cx);
                        cx.notify();
                    }),
                ));
            }
        }

        Some(
            div()
                .id("cmd_palette_backdrop")
                .absolute()
                .inset_0()
                .bg(hsla_alpha(gpui::black(), 0.42))
                .flex()
                .justify_center()
                .pt(px(88.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.palette_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(560.0))
                        .h(px(390.0))
                        .rounded(px(14.0))
                        .bg(palette.popup_bg)
                        .border_1()
                        .border_color(palette.brand_pink)
                        .shadow_lg()
                        .p(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(hsla_alpha(palette.brand_pink, 0.16))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(palette.coral_primary)
                                        .child("⌘K"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .px(px(9.0))
                                        .py(px(5.0))
                                        .rounded(px(8.0))
                                        .bg(palette.input_bg)
                                        .border_1()
                                        .border_color(palette.border_subtle)
                                        .child(self.palette_input.clone()),
                                )
                                .child(panel_secondary_btn(
                                    "pal_esc_btn",
                                    "Esc",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.palette_open = false;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(div().h(px(1.0)).w_full().bg(palette.border_subtle))
                        .child(
                            div()
                                .id("cmd_palette_list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .children(rows),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for RustBrowserApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.sync_theme(window);
        self.sync_all_input_colors(&palette, cx);

        let top_chrome = self.render_top_chrome(&palette, window, cx);
        let left_rail = self.render_left_rail(&palette, cx);
        let right_panel = self.render_right_focus_panel(&palette, window, cx);
        let palette_modal = self.render_command_palette(&palette, cx);

        let is_newtab = self.tabs.is_empty() || self.active_tab().url == NEWTAB_URL;

        let center_content: AnyElement = if is_newtab || self.palette_open {
            self.hide_all_webviews();
            if is_newtab && !self.palette_open {
                let blocked_total = self.shields.total_blocked_count();
                let active_tabs_count = self.tabs.len();
                let sleeping_count = self.tabs.iter().filter(|t| t.sleeping).count();
                let discarded_count = self.tabs.iter().filter(|t| t.discarded).count();
                let ext_count = self.installed_extensions.len();
                canvas::render_workflow_canvas(
                    &palette,
                    &self.canvas_state,
                    &self.canvas_nodes,
                    blocked_total,
                    active_tabs_count,
                    sleeping_count,
                    discarded_count,
                    ext_count,
                    cx,
                )
            } else {
                div().size_full().bg(palette.canvas_bg).into_any_element()
            }
        } else {
            let weak_self = cx.weak_entity();
            let anchors_ref = self.anchors.clone();
            div()
                .size_full()
                .bg(palette.canvas_bg)
                .child(
                    canvas(
                        move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                            let scale = window.scale_factor();
                            let x = (f32::from(bounds.left()) * scale).round() as i32;
                            let y = (f32::from(bounds.top()) * scale).round() as i32;
                            let w = (f32::from(bounds.size.width) * scale).round().max(1.0) as i32;
                            let h = (f32::from(bounds.size.height) * scale).round().max(1.0) as i32;
                            anchors_ref.borrow_mut().last_central_phys = Some((x, y, w, h));
                            if let Some(entity) = weak_self.upgrade() {
                                entity.update(cx, |this, _| {
                                    this.apply_webview_bounds_physical(x, y, w, h);
                                });
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
                .into_any_element()
        };

        let live_download_bar = self
            .live_downloads
            .values()
            .max_by_key(|d| d.download_id)
            .cloned()
            .map(|primary| {
                let extra = self.live_downloads.len().saturating_sub(1);
                let bar_col = if primary.paused {
                    warning_amber()
                } else {
                    palette.coral_primary
                };
                let mini_track = if let Some(frac) = primary.progress_fraction() {
                    div()
                        .w(px(124.0))
                        .h(px(6.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(palette.hover_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(frac.max(0.03)))
                                .rounded(px(999.0))
                                .bg(bar_col),
                        )
                } else {
                    let phase = if primary.paused {
                        0.2
                    } else {
                        ((primary.started_at.elapsed().as_secs_f32() * 0.75) % 1.32) - 0.32
                    };
                    div()
                        .relative()
                        .w(px(124.0))
                        .h(px(6.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(palette.hover_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(phase))
                                .w(relative(0.32))
                                .rounded(px(999.0))
                                .bg(bar_col),
                        )
                };
                let label = if extra > 0 {
                    format!(
                        "{} (+{extra} more) — {}",
                        truncate_str(&primary.filename, 36),
                        primary.summary_line()
                    )
                } else {
                    format!(
                        "{} — {}",
                        truncate_str(&primary.filename, 42),
                        primary.summary_line()
                    )
                };
                div()
                    .id("live_download_status_bar")
                    .w_full()
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px(px(12.0))
                    .bg(palette.chrome_bg)
                    .border_t_1()
                    .border_color(palette.border_subtle)
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover_bg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this
                            .ext_popup
                            .as_ref()
                            .is_some_and(|p| p.folder_name == DOWNLOADS_FLYOUT_ID)
                        {
                            this.ext_popup = None;
                        }
                        this.active_panel = Some(SideTool::Downloads);
                        cx.notify();
                    }))
                    .child(icon_svg(ToolbarIcon::Downloads, px(13.5), bar_col).flex_shrink_0())
                    .children(primary.accelerated_streams.map(|streams| {
                        status_pill(format!("⚡ {streams}×"), info_cyan(), info_cyan())
                    }))
                    .child(mini_track)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.text_muted)
                            .flex_shrink_0()
                            .child("Downloads ▸"),
                    )
            });

        let toast_bar = if live_download_bar.is_some() {
            None
        } else {
            self.status_toast.as_ref().and_then(|(msg, at)| {
                (at.elapsed() < Duration::from_secs(4)).then(|| {
                    div()
                        .w_full()
                        .h(px(24.0))
                        .flex_shrink_0()
                        .px(px(12.0))
                        .bg(palette.chrome_bg)
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w(px(7.0))
                                .h(px(7.0))
                                .rounded_full()
                                .bg(palette.coral_primary),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.text_secondary)
                                .child(msg.clone()),
                        )
                })
            })
        };

        div()
            .key_context("RustBrowser")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(palette.canvas_bg)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .on_action(cx.listener(Self::on_new_tab))
            .on_action(cx.listener(Self::on_new_window))
            .on_action(cx.listener(Self::on_new_private_tab))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_reopen_closed_tab))
            .on_action(cx.listener(Self::on_focus_omnibox))
            .on_action(cx.listener(Self::on_toggle_bookmark))
            .on_action(cx.listener(Self::on_toggle_bookmarks_bar))
            .on_action(cx.listener(Self::on_toggle_history))
            .on_action(cx.listener(Self::on_toggle_downloads))
            .on_action(cx.listener(Self::on_toggle_find))
            .on_action(cx.listener(Self::on_toggle_palette))
            .on_action(cx.listener(Self::on_reload_tab))
            .on_action(cx.listener(Self::on_open_devtools))
            .on_action(cx.listener(Self::on_print_page))
            .on_action(cx.listener(Self::on_open_local_file))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_action(cx.listener(Self::on_move_tab_left))
            .on_action(cx.listener(Self::on_move_tab_right))
            .on_action(cx.listener(Self::on_dismiss_overlay))
            .capture_any_mouse_up(cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                this.finish_tab_drag(ev, cx);
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    this.finish_tab_drag(ev, cx);
                }),
            )
            .child(top_chrome)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(left_rail)
                    .child(div().flex_1().min_w_0().h_full().child(center_content))
                    .children(right_panel),
            )
            .children(live_download_bar)
            .children(toast_bar)
            .children(palette_modal)
    }
}

// --- Reusable GPUI Chrome Primitives ---

fn toolbar_icon_btn(
    id: &'static str,
    icon: ToolbarIcon,
    tooltip: impl Into<SharedString>,
    palette: &ThemePalette,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let tip = tooltip.into();
    let is_dark = palette.is_dark;
    let icon_col = if !enabled {
        hsla_alpha(palette.text_muted, 0.42)
    } else if active {
        palette.coral_primary
    } else {
        palette.text_secondary
    };
    let mut el = div()
        .id(id)
        .w(px(28.0))
        .h(px(28.0))
        .flex_shrink_0()
        .rounded(px(8.0))
        .bg(if active {
            hsla_alpha(palette.brand_pink, 0.16)
        } else {
            palette.card_bg
        })
        .border_1()
        .border_color(if active {
            palette.brand_pink
        } else {
            palette.border_subtle
        })
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |_, cx| simple_tooltip(tip.clone(), is_dark, cx))
        .child(icon_svg(icon, px(15.0), icon_col));

    if enabled {
        let hover_bg = palette.hover_bg;
        let coral = palette.coral_primary;
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).border_color(coral))
            .on_click(on_click);
    }
    el.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn nav_rail_btn(
    id: &'static str,
    icon: ToolbarIcon,
    label: &'static str,
    expanded: bool,
    active: bool,
    palette: &ThemePalette,
    is_dark: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let icon_col = if active {
        palette.coral_primary
    } else {
        palette.text_secondary
    };
    let mut el = div()
        .id(id)
        .w_full()
        .h(px(36.0))
        .px(px(if expanded { 10.0 } else { 0.0 }))
        .rounded(px(9.0))
        .bg(if active {
            hsla_alpha(palette.brand_pink, 0.15)
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if active {
            palette.brand_pink
        } else {
            gpui::transparent_black()
        })
        .flex()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .hover(|s| s.bg(palette.hover_bg))
        .on_click(on_click);

    if !expanded {
        el = el
            .justify_center()
            .tooltip(move |_, cx| simple_tooltip(label, is_dark, cx));
    }
    el = el.child(icon_svg(icon, px(17.0), icon_col).flex_shrink_0());
    if expanded {
        el = el.child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .truncate()
                .child(label),
        );
    }
    el.into_any_element()
}

fn panel_card(palette: &ThemePalette, content: AnyElement) -> AnyElement {
    div()
        .w_full()
        .p(px(11.0))
        .rounded(px(10.0))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .child(content)
        .into_any_element()
}

fn status_pill(label: impl Into<SharedString>, bg_col: Hsla, text_col: Hsla) -> AnyElement {
    div()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(999.0))
        .bg(hsla_alpha(bg_col, 0.16))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text_col)
        .flex_shrink_0()
        .child(label.into())
        .into_any_element()
}

fn panel_accent_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .px(px(11.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .bg(palette.brand_pink)
        .border_1()
        .border_color(palette.coral_primary)
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

fn panel_secondary_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .px(px(9.0))
        .py(px(4.5))
        .rounded(px(7.0))
        .bg(palette.hover_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .text_size(px(11.5))
        .text_color(palette.text_secondary)
        .cursor_pointer()
        .hover(|s| s.bg(palette.active_bg).text_color(palette.text_primary))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

fn panel_icon_delete_btn(
    id: impl Into<SharedString>,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(6.0))
        .bg(palette.hover_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.0))
        .text_color(palette.text_muted)
        .cursor_pointer()
        .hover(|s| {
            s.bg(hsla_alpha(danger_red(), 0.2))
                .border_color(danger_red())
                .text_color(danger_red())
        })
        .on_click(on_click)
        .child("×")
        .into_any_element()
}

fn toggle_row(
    id: &'static str,
    on: bool,
    title: &'static str,
    subtitle: &'static str,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let track_bg = if on {
        palette.brand_pink
    } else {
        palette.toggle_off_track
    };
    let mut track = div()
        .w(px(34.0))
        .h(px(19.0))
        .p(px(2.0))
        .rounded(px(999.0))
        .bg(track_bg)
        .flex()
        .items_center()
        .flex_shrink_0();
    track = if on {
        track.justify_end()
    } else {
        track.justify_start()
    };
    track = track.child(div().w(px(15.0)).h(px(15.0)).rounded_full().bg(gpui::white()));

    div()
        .id(id)
        .w_full()
        .py(px(3.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .child(subtitle),
                ),
        )
        .child(track)
        .into_any_element()
}

fn checkbox_indicator(checked: bool, palette: &ThemePalette) -> AnyElement {
    div()
        .w(px(16.0))
        .h(px(16.0))
        .rounded(px(4.5))
        .bg(if checked {
            palette.brand_pink
        } else {
            palette.input_bg
        })
        .border_1()
        .border_color(if checked {
            palette.brand_pink
        } else {
            palette.border_subtle
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::white())
        .child(if checked { "✓" } else { "" })
        .into_any_element()
}

fn checkbox_pill(
    id: impl Into<SharedString>,
    checked: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .cursor_pointer()
        .on_click(on_click)
        .child(checkbox_indicator(checked, palette))
        .into_any_element()
}

fn selectable_pill(
    id: impl Into<SharedString>,
    label: &'static str,
    selected: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .px(px(10.0))
        .py(px(4.5))
        .rounded(px(7.0))
        .bg(if selected {
            hsla_alpha(palette.brand_pink, 0.18)
        } else {
            palette.hover_bg
        })
        .border_1()
        .border_color(if selected {
            palette.brand_pink
        } else {
            palette.border_subtle
        })
        .text_size(px(11.5))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected {
            palette.coral_primary
        } else {
            palette.text_secondary
        })
        .cursor_pointer()
        .hover(|s| s.bg(palette.active_bg))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

fn radio_row(
    id: &'static str,
    selected: bool,
    label: &'static str,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .py(px(3.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .w(px(15.0))
                .h(px(15.0))
                .rounded_full()
                .border_1()
                .border_color(if selected {
                    palette.brand_pink
                } else {
                    palette.border_subtle
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .children(selected.then(|| {
                    div()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded_full()
                        .bg(palette.brand_pink)
                })),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(label),
        )
        .into_any_element()
}

fn input_box(input: Entity<TextInput>, palette: &ThemePalette) -> AnyElement {
    div()
        .w_full()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .bg(palette.input_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .child(input)
        .into_any_element()
}

fn palette_row(
    id: impl Into<SharedString>,
    label: String,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .w_full()
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .text_size(px(12.5))
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(|s| s.bg(palette.hover_bg))
        .on_click(on_click)
        .truncate()
        .child(label)
        .into_any_element()
}

// --- Image, URL, Tab Geometry & Floating Popup HTML Helpers ---

fn rgba_to_render_image(rgba: &[u8], width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let mut bgra = rgba.to_vec();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let img_buf = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        img_buf
    )])))
}

fn load_brand_icon_variants(
    png_bytes: &[u8],
) -> (Option<Arc<RenderImage>>, Option<Arc<RenderImage>>) {
    let Ok(dyn_img) = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
    else {
        return (None, None);
    };
    let rgba = dyn_img.to_rgba8();
    let src_w = rgba.width() as usize;
    let src_h = rgba.height() as usize;
    let light_full = make_light_brand_icon_rgba(rgba.as_raw());
    let dark_full = make_dark_brand_icon_rgba(rgba.as_raw());
    let (w, h, light_rgba, dark_rgba) = if src_w > 64 && src_h > 64 {
        (
            64u32,
            64u32,
            downsample_rgba_area(&light_full, src_w, src_h, 64, 64),
            downsample_rgba_area(&dark_full, src_w, src_h, 64, 64),
        )
    } else {
        (src_w as u32, src_h as u32, light_full, dark_full)
    };
    (
        rgba_to_render_image(&light_rgba, w, h),
        rgba_to_render_image(&dark_rgba, w, h),
    )
}

/// Converts raw Omnibox input into a normalized URL (`rust://newtab`, `http://...`,
/// `https://...`, `file:///...`) or search query URL.
pub fn resolve_omnibox_input(raw: &str, engine: SearchEngine) -> String {
    let input = raw.trim();
    if input.is_empty()
        || input.eq_ignore_ascii_case(NEWTAB_URL)
        || input.eq_ignore_ascii_case("flow://newtab")
    {
        return NEWTAB_URL.to_string();
    }
    if input.starts_with("http://")
        || input.starts_with("https://")
        || input.starts_with("file://")
        || input.starts_with("blob:")
        || input.starts_with("data:")
        || input.starts_with("chrome-extension://")
        || input.starts_with("extension://")
        || input.starts_with("about:")
    {
        return input.to_string();
    }

    let looks_like_win_path = (input.len() >= 3
        && input.as_bytes()[0].is_ascii_alphabetic()
        && input.as_bytes()[1] == b':'
        && (input.as_bytes()[2] == b'\\' || input.as_bytes()[2] == b'/'))
        || input.starts_with("\\\\");
    if looks_like_win_path {
        if let Ok(u) = Url::from_file_path(input) {
            return u.to_string();
        }
    }

    let has_whitespace = input.chars().any(char::is_whitespace);
    if !has_whitespace {
        let host_part = input.split('/').next().unwrap_or(input);
        let host_only = host_part.split(':').next().unwrap_or(host_part);
        if host_only.eq_ignore_ascii_case("localhost")
            || host_only.parse::<std::net::IpAddr>().is_ok()
            || (host_only.contains('.') && !host_only.starts_with('.') && !host_only.ends_with('.'))
        {
            return format!("http://{input}");
        }
    }

    engine.search_url(input)
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn extension_icon_data_uri(ext: &InstalledExtension) -> Option<String> {
    let rel = ext.manifest.best_icon_rel_path()?;
    let bytes = std::fs::read(ext.path.join(&rel)).ok()?;
    if bytes.is_empty() || bytes.len() > 512 * 1024 {
        return None;
    }
    let lower = rel.to_ascii_lowercase();
    let mime = if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        "image/png"
    };
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

fn build_extensions_stack_menu_html(
    exts: &[&InstalledExtension],
    disabled: &HashSet<String>,
    pinned: &[String],
    badges: &HashMap<String, ExtensionBadgeState>,
    is_dark: bool,
) -> String {
    let (bg, surface, hover, border, text, muted, accent, footer_bg, pin_idle) = if is_dark {
        (
            "#161124", "#1E1830", "#282040", "#31294B", "#F5F4F8", "#9B95B0", "#EA4B71", "#120D1E",
            "#8A82A6",
        )
    } else {
        (
            "#FFFFFF", "#F7F7FA", "#EAE8F3", "#DCDCE6", "#181622", "#6E6985", "#E03B65", "#F4F3F9",
            "#7C7694",
        )
    };

    let mut ordered: Vec<&InstalledExtension> = exts.to_vec();
    ordered.sort_by_key(|e| {
        (
            disabled.contains(&e.folder_name),
            !pinned.iter().any(|p| p == &e.folder_name),
            e.manifest.name.to_ascii_lowercase(),
        )
    });

    let mut rows_html = String::new();
    if ordered.is_empty() {
        rows_html.push_str(
            r#"<div class="empty">
                 <div class="empty-title">No extensions installed</div>
                 <div class="empty-sub">Install Chrome or Edge MV3 extensions from the manager below.</div>
               </div>"#,
        );
    } else {
        for ext in &ordered {
            let is_disabled = disabled.contains(&ext.folder_name);
            let is_pinned = pinned.iter().any(|p| p == &ext.folder_name);
            let folder_esc = html_escape(&ext.folder_name);
            let name_esc = html_escape(&ext.manifest.name);
            let icon_html = if let Some(uri) = extension_icon_data_uri(ext) {
                format!(r#"<img class="icon-img" src="{uri}" alt="" />"#)
            } else {
                let initials: String = ext
                    .manifest
                    .name
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .take(2)
                    .collect::<String>()
                    .to_ascii_uppercase();
                let init_esc = html_escape(if initials.is_empty() { "EX" } else { &initials });
                format!(r#"<div class="icon-fallback">{init_esc}</div>"#)
            };

            let live_badge = badges.get(&ext.folder_name);
            let badge_html = if is_disabled {
                r#"<span class="pill pill-muted">OFF</span>"#.to_string()
            } else if let Some(b) = live_badge {
                if !b.text.is_empty() {
                    let b_col = b.to_hex();
                    format!(
                        r#"<span class="pill" style="background:{b_col};color:#fff">{}</span>"#,
                        html_escape(&b.text)
                    )
                } else {
                    String::new()
                }
            } else {
                String::new()
            };

            let sub_text = if is_disabled {
                "Disabled".to_string()
            } else if let Some(detail) = live_badge.and_then(|b| b.detail.as_deref()) {
                detail.to_string()
            } else if ext.manifest.popup_path().is_some() {
                format!("v{} • Click to open popup", ext.manifest.version)
            } else if ext.manifest.options_path().is_some() {
                format!("v{} • Click to open options", ext.manifest.version)
            } else {
                format!("v{} • Active on pages", ext.manifest.version)
            };
            let sub_esc = html_escape(&sub_text);
            let row_cls = if is_disabled { "row disabled" } else { "row" };
            let pin_cls = if is_pinned { "pin-btn pinned" } else { "pin-btn" };
            let pin_title = if is_pinned {
                "Unpin from toolbar"
            } else {
                "Pin to toolbar"
            };

            rows_html.push_str(&format!(
                r#"<div class="{row_cls}">
                     <button class="launch-btn" type="button" data-folder="{folder_esc}">
                       <span class="icon-wrap">{icon_html}</span>
                       <span class="meta">
                         <span class="title-line"><span class="name">{name_esc}</span>{badge_html}</span>
                         <span class="sub">{sub_esc}</span>
                       </span>
                     </button>
                     <button class="{pin_cls}" type="button" data-folder="{folder_esc}" title="{pin_title}" aria-label="{pin_title}">
                       <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                         <path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 1 1 0 0 0 1-1V4a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v1a1 1 0 0 0 1 1 1 1 0 0 1 1 1z"/>
                       </svg>
                     </button>
                   </div>"#
            ));
        }
    }

    let count_label = if ordered.len() == 1 {
        "1 installed".to_string()
    } else {
        format!("{} installed", ordered.len())
    };

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  html, body {{
    width: 100%; height: 100%; overflow: hidden;
    background: {bg}; color: {text};
    font-family: 'Segoe UI', system-ui, -apple-system, sans-serif;
    font-size: 13px; user-select: none;
  }}
  .wrap {{ display: flex; flex-direction: column; height: 100%; }}
  .header {{
    display: flex; align-items: center; justify-content: space-between;
    padding: 11px 14px 9px; border-bottom: 1px solid {border}; flex-shrink: 0;
  }}
  .header-title {{ font-weight: 600; font-size: 13.5px; letter-spacing: 0.01em; }}
  .count-pill {{
    font-size: 11px; color: {muted}; background: {surface};
    border: 1px solid {border}; border-radius: 999px; padding: 2px 8px;
  }}
  .list {{
    flex: 1; overflow-y: auto; padding: 6px 8px;
    display: flex; flex-direction: column; gap: 4px;
  }}
  .row {{
    display: flex; align-items: center; gap: 4px;
    border-radius: 9px; padding: 3px 4px 3px 3px;
    transition: background 0.12s ease;
  }}
  .row:hover {{ background: {hover}; }}
  .row.disabled {{ opacity: 0.62; }}
  .launch-btn {{
    flex: 1; min-width: 0; display: flex; align-items: center; gap: 10px;
    background: transparent; border: none; color: inherit; cursor: pointer;
    text-align: left; padding: 4px 5px; border-radius: 7px; font: inherit;
  }}
  .icon-wrap {{
    width: 28px; height: 28px; border-radius: 7px; flex-shrink: 0;
    background: {surface}; border: 1px solid {border};
    display: flex; align-items: center; justify-content: center; overflow: hidden;
  }}
  .icon-img {{ width: 18px; height: 18px; object-fit: contain; }}
  .icon-fallback {{ font-size: 10.5px; font-weight: 700; color: {accent}; }}
  .meta {{ flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }}
  .title-line {{ display: flex; align-items: center; gap: 6px; min-width: 0; }}
  .name {{
    font-weight: 600; font-size: 12.5px; color: {text};
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .sub {{
    font-size: 11px; color: {muted};
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .pill {{
    flex-shrink: 0; font-size: 9.5px; font-weight: 700;
    padding: 1px 5px; border-radius: 4px; letter-spacing: 0.02em;
  }}
  .pill-muted {{ background: {surface}; color: {muted}; border: 1px solid {border}; }}
  .pin-btn {{
    width: 28px; height: 28px; flex-shrink: 0; border-radius: 7px;
    border: 1px solid transparent; background: transparent;
    color: {pin_idle}; cursor: pointer;
    display: flex; align-items: center; justify-content: center;
    transition: all 0.12s ease;
  }}
  .pin-btn:hover {{ background: {surface}; border-color: {border}; color: {text}; }}
  .pin-btn.pinned {{
    color: {accent}; background: rgba(234, 75, 113, 0.14);
    border-color: rgba(234, 75, 113, 0.45);
  }}
  .pin-btn.pinned svg {{ fill: rgba(234, 75, 113, 0.28); }}
  .empty {{
    flex: 1; display: flex; flex-direction: column;
    align-items: center; justify-content: center; text-align: center;
    padding: 18px 14px; gap: 4px;
  }}
  .empty-title {{ font-weight: 600; font-size: 12.5px; color: {text}; }}
  .empty-sub {{ font-size: 11px; color: {muted}; line-height: 1.4; }}
  .footer {{
    flex-shrink: 0; padding: 8px 10px; border-top: 1px solid {border};
    background: {footer_bg};
  }}
  .manage-btn {{
    width: 100%; display: flex; align-items: center; justify-content: center; gap: 7px;
    padding: 7px 10px; border-radius: 8px;
    background: {surface}; border: 1px solid {border};
    color: {text}; font: inherit; font-size: 12px; font-weight: 600;
    cursor: pointer; transition: all 0.12s ease;
  }}
  .manage-btn:hover {{ background: {hover}; border-color: {accent}; }}
</style>
</head>
<body>
  <div class="wrap">
    <div class="header">
      <span class="header-title">Extensions</span>
      <span class="count-pill">{count_label}</span>
    </div>
    <div class="list">{rows_html}</div>
    <div class="footer">
      <button id="manageBtn" class="manage-btn" type="button">
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
          <circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>
        </svg>
        Manage Extensions
      </button>
    </div>
  </div>
  <script>
    function postIpc(obj) {{
      if (window.ipc && window.ipc.postMessage) {{
        window.ipc.postMessage(JSON.stringify(obj));
      }}
    }}
    document.querySelectorAll('.launch-btn').forEach(function(btn) {{
      btn.addEventListener('click', function() {{
        var folder = btn.dataset.folder || '';
        if (folder) postIpc({{ type: 'ext_menu_launch', folder: folder }});
      }});
    }});
    document.querySelectorAll('.pin-btn').forEach(function(btn) {{
      btn.addEventListener('click', function(e) {{
        e.stopPropagation();
        var folder = btn.dataset.folder || '';
        if (!folder) return;
        var nowPinned = btn.classList.toggle('pinned');
        var tip = nowPinned ? 'Unpin from toolbar' : 'Pin to toolbar';
        btn.title = tip;
        btn.setAttribute('aria-label', tip);
        postIpc({{ type: 'ext_menu_pin', folder: folder }});
      }});
    }});
    var manageBtn = document.getElementById('manageBtn');
    if (manageBtn) {{
      manageBtn.addEventListener('click', function() {{
        postIpc({{ type: 'ext_menu_manage' }});
      }});
    }}
  </script>
</body>
</html>"#
    )
}

fn build_tab_group_dropdown_html(
    group: &TabGroup,
    tabs: &[&TabState],
    active_tab_id: u64,
    active_not_in_group: Option<&str>,
    autofocus_name: bool,
    is_dark: bool,
) -> String {
    let (bg, surface, hover, border, text, muted, footer_bg) = if is_dark {
        (
            "#161124", "#1E1830", "#282040", "#31294B", "#F5F4F8", "#9B95B0", "#120D1E",
        )
    } else {
        (
            "#FFFFFF", "#F7F7FA", "#EAE8F3", "#DCDCE6", "#181622", "#6E6985", "#F4F3F9",
        )
    };
    let g_col = html_escape(&group.color_hex);
    let is_light_col = is_light_hex_color(&group.color_hex);
    let light_on_light = !is_dark && is_light_col;
    let g_col_fg = if is_light_col { "#181622" } else { "#FFFFFF" };
    let g_col_ink = if light_on_light {
        "#334155"
    } else {
        g_col.as_str()
    };
    let g_col_btn_border = if light_on_light {
        "#CBD5E1"
    } else {
        g_col.as_str()
    };
    let g_col_badge_bg = if light_on_light { "#334155" } else { surface };
    let g_name = html_escape(&group.name);
    let gid = group.id;
    let cur_icon = theme::find_tab_group_icon(&group.icon);
    let cur_icon_svg = cur_icon.svg;
    let cur_icon_label = html_escape(cur_icon.label);

    let mut icon_options_html = String::new();
    for spec in theme::TAB_GROUP_ICONS {
        let active_cls = if spec.key == cur_icon.key {
            "icon-opt active"
        } else {
            "icon-opt"
        };
        let key_esc = html_escape(spec.key);
        let lbl_esc = html_escape(spec.label);
        let svg_raw = spec.svg;
        icon_options_html.push_str(&format!(
            r#"<button class="{active_cls}" type="button" data-icon="{key_esc}" data-label="{lbl_esc}" title="{lbl_esc}">
                 <span class="opt-svg">{svg_raw}</span>
                 <span class="opt-lbl">{lbl_esc}</span>
               </button>"#
        ));
    }

    let mut swatches_html = String::new();
    for c in TAB_GROUP_COLORS {
        let active_cls = if c.eq_ignore_ascii_case(&group.color_hex) {
            "swatch active"
        } else {
            "swatch"
        };
        swatches_html.push_str(&format!(
            r#"<button class="{active_cls}" type="button" data-color="{c}" style="background:{c}" title="{c}"></button>"#
        ));
    }

    let add_active_html = if let Some(at_title) = active_not_in_group {
        let label = html_escape(&truncate_str(at_title, 26));
        format!(
            r#"<div class="add-active-bar">
                 <button id="addActiveBtn" class="add-active-btn" type="button">+ Add current tab ({label})</button>
               </div>"#
        )
    } else {
        String::new()
    };

    let mut rows_html = String::new();
    for tab in tabs {
        let is_active = tab.id == active_tab_id;
        let row_cls = if is_active { "row active" } else { "row" };
        let led_col = tab_dropdown_led_color(
            is_active,
            tab.incognito,
            tab.loading,
            tab.discarded,
            tab.sleeping,
            is_dark,
        );
        let title_esc = html_escape(&tab.title);
        let host_esc = html_escape(&friendly_host_title(&tab.url));
        let tid = tab.id;
        rows_html.push_str(&format!(
            r#"<div class="{row_cls}" data-tab-row="{tid}" draggable="true">
                 <span class="drag-grip" title="Drag to reorder">⋮⋮</span>
                 <button class="tab-btn" type="button" data-tab="{tid}">
                   <span class="led" style="background:{led_col}"></span>
                   <span class="meta">
                     <span class="title">{title_esc}</span>
                     <span class="host">{host_esc}</span>
                   </span>
                 </button>
                 <button class="mini-btn ungroup-btn" type="button" data-tab="{tid}" title="Remove tab from group">↗</button>
                 <button class="mini-btn close-btn" type="button" data-tab="{tid}" title="Close tab">×</button>
               </div>"#
        ));
    }

    let count_text = if tabs.len() == 1 {
        "1 tab".to_string()
    } else {
        format!("{} tabs", tabs.len())
    };
    let focus_js = if autofocus_name { "true" } else { "false" };
    let is_dark_js = if is_dark { "true" } else { "false" };
    let scheme = if is_dark { "dark" } else { "light" };

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  :root {{
    --gcol: {g_col};
    --gcol-fg: {g_col_fg};
    --gcol-ink: {g_col_ink};
    --gcol-btn-border: {g_col_btn_border};
    --gcol-badge-bg: {g_col_badge_bg};
    color-scheme: {scheme};
  }}
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  html, body {{
    width: 100%; height: 100%; overflow: hidden;
    background: {bg}; color: {text};
    font-family: 'Segoe UI', system-ui, -apple-system, sans-serif;
    font-size: 13px; user-select: none;
  }}
  .wrap {{ display: flex; flex-direction: column; height: 100%; }}
  .header {{
    padding: 10px 12px 9px; border-bottom: 1px solid {border};
    display: flex; flex-direction: column; gap: 8px; flex-shrink: 0; position: relative;
  }}
  .name-row {{ display: flex; align-items: center; gap: 7px; }}
  .gico-btn {{
    width: 26px; height: 26px; flex-shrink: 0; border-radius: 7px;
    background: var(--gcol-badge-bg); border: 1px solid {border}; color: var(--gcol);
    display: flex; align-items: center; justify-content: center; cursor: pointer; padding: 0;
  }}
  .gico-btn:hover {{ filter: brightness(1.08); border-color: var(--gcol-ink); }}
  .gico-btn svg {{ width: 15px; height: 15px; display: block; }}
  .name-input {{
    flex: 1; min-width: 0; background: {surface}; color: {text};
    border: 1px solid {border}; border-radius: 7px;
    padding: 4px 8px; font: inherit; font-weight: 600; font-size: 12.5px; outline: none;
  }}
  .name-input:focus {{ border-color: var(--gcol-ink); }}
  .count-pill {{
    font-size: 10.5px; color: {muted}; background: {surface};
    border: 1px solid {border}; border-radius: 999px; padding: 2px 7px; flex-shrink: 0;
  }}
  .style-row {{ display: flex; align-items: center; gap: 8px; }}
  .icon-picker-wrap {{ position: relative; flex-shrink: 0; }}
  .icon-select-btn {{
    display: inline-flex; align-items: center; gap: 6px;
    padding: 4px 8px; border-radius: 7px; border: 1px solid {border};
    background: {surface}; color: {text}; font: inherit; font-size: 11.5px; font-weight: 600;
    cursor: pointer; min-width: 108px;
  }}
  .icon-select-btn:hover, .icon-select-btn.open {{ background: {hover}; border-color: var(--gcol-ink); }}
  .sel-svg {{ display: inline-flex; color: var(--gcol-ink); flex-shrink: 0; }}
  .sel-svg svg {{ width: 13px; height: 13px; display: block; }}
  .sel-lbl {{ flex: 1; text-align: left; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
  .sel-caret {{ font-size: 10px; color: {muted}; margin-left: 2px; }}
  .icon-menu {{
    position: fixed; z-index: 998; display: none;
    left: 12px; right: 12px; top: 82px; max-height: 196px; overflow-y: auto;
    padding: 6px; border-radius: 10px;
    background: {bg}; border: 1px solid {border};
    box-shadow: 0 12px 30px rgba(0, 0, 0, 0.45);
    grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 4px;
  }}
  .icon-menu.open {{ display: grid; }}
  .icon-menu::-webkit-scrollbar {{ width: 6px; }}
  .icon-menu::-webkit-scrollbar-track {{ background: transparent; }}
  .icon-menu::-webkit-scrollbar-thumb {{ background: {border}; border-radius: 999px; }}
  .icon-opt {{
    display: flex; align-items: center; gap: 6px; padding: 6px 7px; border-radius: 7px;
    border: 1px solid transparent; background: {surface}; color: {text};
    font: inherit; font-size: 11px; cursor: pointer; text-align: left; min-width: 0;
  }}
  .icon-opt:hover {{ background: {hover}; border-color: {border}; }}
  .icon-opt.active {{ border-color: var(--gcol-ink); background: {hover}; font-weight: 600; }}
  .opt-svg {{ display: inline-flex; color: var(--gcol-ink); flex-shrink: 0; }}
  .opt-svg svg {{ width: 14px; height: 14px; display: block; }}
  .opt-lbl {{ white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
  .swatches {{ display: flex; align-items: center; gap: 4px; flex: 1; justify-content: flex-end; }}
  .swatch {{
    width: 14px; height: 14px; border-radius: 50%;
    border: 1.5px solid rgba(148, 163, 184, 0.45);
    cursor: pointer; transition: transform 0.1s ease; flex-shrink: 0;
  }}
  .swatch:hover {{ transform: scale(1.14); }}
  .swatch.active {{ border-color: transparent; outline: 2px solid {text}; outline-offset: 1.5px; }}
  .add-active-bar {{ padding: 6px 8px 2px; flex-shrink: 0; }}
  .add-active-btn {{
    width: 100%; text-align: left; padding: 6px 9px; border-radius: 7px;
    background: {surface}; border: 1px dashed {border}; color: {text};
    font: inherit; font-size: 11.5px; cursor: pointer;
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .add-active-btn:hover {{ background: {hover}; border-color: var(--gcol-ink); }}
  .list {{
    flex: 1; overflow-y: auto; padding: 6px 8px;
    display: flex; flex-direction: column; gap: 3px;
  }}
  .list::-webkit-scrollbar {{ width: 6px; }}
  .list::-webkit-scrollbar-track {{ background: transparent; }}
  .list::-webkit-scrollbar-thumb {{ background: {border}; border-radius: 999px; }}
  .row {{
    display: flex; align-items: center; gap: 3px;
    border-radius: 8px; padding: 2px 4px 2px 3px;
    border: 1px solid transparent; transition: background 0.1s ease;
  }}
  .row:hover {{ background: {hover}; }}
  .row.active {{ background: {surface}; border-color: var(--gcol-ink); }}
  .row.active .led {{ box-shadow: 0 0 0 2px rgba(41, 204, 122, 0.25); }}
  .row.ctx-active {{ background: {hover}; border-color: var(--gcol-ink); }}
  .row.dragging {{ opacity: 0.4; }}
  .row.drop-before {{ box-shadow: inset 0 2px 0 0 var(--gcol-ink); }}
  .row.drop-after {{ box-shadow: inset 0 -2px 0 0 var(--gcol-ink); }}
  .drag-grip {{
    font-size: 11px; color: {muted}; cursor: grab; padding: 0 2px 0 3px;
    opacity: 0.55; flex-shrink: 0; letter-spacing: -1px;
  }}
  .row:hover .drag-grip {{ opacity: 0.95; }}
  .tab-btn {{
    flex: 1; min-width: 0; display: flex; align-items: center; gap: 8px;
    background: transparent; border: none; color: inherit; cursor: pointer;
    text-align: left; padding: 4px 5px; font: inherit;
  }}
  .led {{ width: 7px; height: 7px; border-radius: 50%; flex-shrink: 0; }}
  .meta {{ flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }}
  .title {{
    font-size: 12px; font-weight: 600; color: {text};
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .host {{
    font-size: 10.5px; color: {muted};
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .mini-btn {{
    width: 24px; height: 24px; flex-shrink: 0; border-radius: 6px;
    border: none; background: transparent; color: {muted};
    cursor: pointer; font-size: 13px; line-height: 1;
    display: flex; align-items: center; justify-content: center;
  }}
  .mini-btn:hover {{ background: {surface}; color: {text}; }}
  .close-btn:hover {{ background: rgba(239, 68, 68, 0.18); color: #EF4444; }}
  .footer {{
    flex-shrink: 0; padding: 8px 10px; border-top: 1px solid {border};
    background: {footer_bg}; display: flex; flex-direction: column; gap: 6px;
  }}
  .footer-btns {{ display: flex; align-items: center; gap: 6px; }}
  .fbtn {{
    flex: 1; padding: 6px 8px; border-radius: 7px;
    border: 1px solid {border}; background: {surface}; color: {text};
    font: inherit; font-size: 11.5px; font-weight: 600; cursor: pointer;
  }}
  .fbtn:hover {{ background: {hover}; }}
  .fbtn.primary {{ background: var(--gcol); border-color: var(--gcol-btn-border); color: var(--gcol-fg); }}
  .fbtn.primary:hover {{ filter: brightness(0.95); }}
  .fbtn.warn {{ background: #F59E0B; border-color: #F59E0B; color: #111827; }}
  .fbtn.danger {{ color: #EF4444; }}
  .fbtn.danger-solid {{ background: #EF4444; border-color: #EF4444; color: #FFFFFF; }}
  .confirm-bar {{
    display: none; flex-direction: column; gap: 6px;
    padding: 8px 9px; border-radius: 8px;
    background: {surface}; border: 1px solid {border};
  }}
  .confirm-bar.open {{ display: flex; }}
  .confirm-bar.mode-ungroup {{ border-color: #F59E0B; }}
  .confirm-bar.mode-close {{ border-color: #EF4444; }}
  .confirm-msg {{ font-size: 11.5px; font-weight: 600; color: {text}; }}
  .confirm-actions {{ display: flex; gap: 6px; }}
  .row-ctx {{
    position: fixed; z-index: 999; display: none; flex-direction: column; gap: 2px;
    min-width: 168px; padding: 5px; border-radius: 9px;
    background: {bg}; border: 1px solid {border};
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.42);
  }}
  .row-ctx.open {{ display: flex; }}
  .ctx-item {{
    width: 100%; display: flex; align-items: center; gap: 8px;
    padding: 6px 9px; border-radius: 6px; border: none;
    background: transparent; color: {text}; font: inherit; font-size: 12px;
    text-align: left; cursor: pointer;
  }}
  .ctx-item:hover {{ background: {hover}; }}
  .ctx-item.danger:hover {{ background: rgba(239, 68, 68, 0.16); color: #EF4444; }}
  .ctx-sep {{ height: 1px; background: {border}; margin: 3px 2px; }}
</style>
</head>
<body>
  <div class="wrap">
    <div class="header">
      <div class="name-row">
        <button id="iconBadgeBtn" class="gico-btn" type="button" title="Choose group icon">{cur_icon_svg}</button>
        <input id="groupName" class="name-input" type="text" maxlength="28" value="{g_name}" placeholder="Group name..." />
        <span id="countPill" class="count-pill">{count_text}</span>
      </div>
      <div class="style-row">
        <div class="icon-picker-wrap">
          <button id="iconSelectBtn" class="icon-select-btn" type="button" aria-haspopup="listbox" aria-expanded="false" title="Choose group icon">
            <span id="iconSelectSvg" class="sel-svg">{cur_icon_svg}</span>
            <span id="iconSelectLabel" class="sel-lbl">{cur_icon_label}</span>
            <span class="sel-caret">▾</span>
          </button>
        </div>
        <div class="swatches">{swatches_html}</div>
      </div>
    </div>
    <div id="iconMenu" class="icon-menu" role="listbox">{icon_options_html}</div>
    {add_active_html}
    <div class="list" id="tabList">{rows_html}</div>
    <div class="footer">
      <div id="confirmBar" class="confirm-bar" role="alertdialog">
        <div id="confirmMsg" class="confirm-msg"></div>
        <div class="confirm-actions">
          <button id="confirmCancelBtn" class="fbtn" type="button">Cancel</button>
          <button id="confirmProceedBtn" class="fbtn" type="button">Confirm</button>
        </div>
      </div>
      <div id="footerBtns" class="footer-btns">
        <button id="newTabBtn" class="fbtn primary" type="button">+ New Tab</button>
        <button id="ungroupBtn" class="fbtn" type="button">Ungroup</button>
        <button id="closeAllBtn" class="fbtn danger" type="button">Close All</button>
      </div>
    </div>
  </div>
  <div id="rowCtxMenu" class="row-ctx" role="menu">
    <button class="ctx-item" type="button" data-row-action="ungroup">↗ Ungroup tab</button>
    <button class="ctx-item" type="button" data-row-action="select">→ Switch to tab</button>
    <div class="ctx-sep"></div>
    <button class="ctx-item danger" type="button" data-row-action="close">× Close tab</button>
  </div>
  <script>
    var GID = {gid};
    function postIpc(obj) {{
      if (window.ipc && window.ipc.postMessage) {{
        window.ipc.postMessage(JSON.stringify(obj));
      }}
    }}
    var nameInput = document.getElementById('groupName');
    var renameTimer = null;
    function sendRename() {{
      var v = (nameInput.value || '').trim();
      if (v) postIpc({{ type: 'tab_group_rename', group_id: GID, name: v }});
    }}
    if (nameInput) {{
      nameInput.addEventListener('input', function() {{
        clearTimeout(renameTimer);
        renameTimer = setTimeout(sendRename, 220);
      }});
      nameInput.addEventListener('change', sendRename);
      nameInput.addEventListener('keydown', function(e) {{
        if (e.key === 'Enter') {{ sendRename(); nameInput.blur(); }}
      }});
      if ({focus_js}) {{
        setTimeout(function() {{ nameInput.focus(); nameInput.select(); }}, 30);
      }}
    }}
    // Icon dropdown picker (Hi.Icons-style Bold 24x24 icon catalog)
    var iconMenu = document.getElementById('iconMenu');
    var iconSelectBtn = document.getElementById('iconSelectBtn');
    var iconBadgeBtn = document.getElementById('iconBadgeBtn');
    var iconSelectSvg = document.getElementById('iconSelectSvg');
    var iconSelectLabel = document.getElementById('iconSelectLabel');
    function closeIconMenu() {{
      if (iconMenu) iconMenu.classList.remove('open');
      if (iconSelectBtn) {{
        iconSelectBtn.classList.remove('open');
        iconSelectBtn.setAttribute('aria-expanded', 'false');
      }}
    }}
    function toggleIconMenu(e) {{
      if (e) e.stopPropagation();
      if (!iconMenu) return;
      var willOpen = !iconMenu.classList.contains('open');
      hideRowCtxMenu();
      if (willOpen) {{
        iconMenu.classList.add('open');
        if (iconSelectBtn) {{
          iconSelectBtn.classList.add('open');
          iconSelectBtn.setAttribute('aria-expanded', 'true');
        }}
      }} else {{
        closeIconMenu();
      }}
    }}
    if (iconSelectBtn) iconSelectBtn.addEventListener('click', toggleIconMenu);
    if (iconBadgeBtn) iconBadgeBtn.addEventListener('click', toggleIconMenu);
    if (iconMenu) {{
      iconMenu.querySelectorAll('.icon-opt').forEach(function(opt) {{
        opt.addEventListener('click', function(e) {{
          e.stopPropagation();
          var key = opt.dataset.icon || 'folder';
          var lbl = opt.dataset.label || 'Folder';
          var svgEl = opt.querySelector('.opt-svg');
          var svgHtml = svgEl ? svgEl.innerHTML : '';
          if (iconBadgeBtn && svgHtml) iconBadgeBtn.innerHTML = svgHtml;
          if (iconSelectSvg && svgHtml) iconSelectSvg.innerHTML = svgHtml;
          if (iconSelectLabel) iconSelectLabel.textContent = lbl;
          iconMenu.querySelectorAll('.icon-opt').forEach(function(o) {{ o.classList.remove('active'); }});
          opt.classList.add('active');
          closeIconMenu();
          postIpc({{ type: 'tab_group_set_icon', group_id: GID, icon: key }});
        }});
      }});
    }}
    var IS_DARK = {is_dark_js};
    function isLightHex(hex) {{
      var h = (hex || '').replace('#', '');
      if (h.length !== 6) return false;
      var v = parseInt(h, 16);
      if (isNaN(v)) return false;
      var r = (v >> 16) & 255, g = (v >> 8) & 255, b = v & 255;
      return (0.299 * r + 0.587 * g + 0.114 * b) >= 180;
    }}
    function applyGroupColorVars(col) {{
      var light = isLightHex(col);
      var lightOnLight = !IS_DARK && light;
      var root = document.documentElement.style;
      root.setProperty('--gcol', col);
      root.setProperty('--gcol-fg', light ? '#181622' : '#FFFFFF');
      root.setProperty('--gcol-ink', lightOnLight ? '#334155' : col);
      root.setProperty('--gcol-btn-border', lightOnLight ? '#CBD5E1' : col);
      root.setProperty('--gcol-badge-bg', lightOnLight ? '#334155' : '{surface}');
    }}
    document.querySelectorAll('.swatch').forEach(function(sw) {{
      sw.addEventListener('click', function() {{
        var col = sw.dataset.color || '#EA4B71';
        applyGroupColorVars(col);
        document.querySelectorAll('.swatch').forEach(function(s) {{ s.classList.remove('active'); }});
        sw.classList.add('active');
        postIpc({{ type: 'tab_group_recolor', group_id: GID, color: col }});
      }});
    }});
    function currentTabCount() {{
      return document.querySelectorAll('#tabList .row').length;
    }}
    function updateCount() {{
      var n = currentTabCount();
      var cp = document.getElementById('countPill');
      if (cp) cp.textContent = n === 1 ? '1 tab' : n + ' tabs';
    }}
    function removeRowAndUngroup(tid) {{
      var row = document.querySelector('#tabList .row[data-tab-row="' + tid + '"]');
      if (row) row.remove();
      closeConfirmBar();
      updateCount();
      postIpc({{ type: 'tab_group_ungroup_tab', tab_id: tid }});
    }}
    function removeRowAndClose(tid) {{
      var row = document.querySelector('#tabList .row[data-tab-row="' + tid + '"]');
      if (row) row.remove();
      closeConfirmBar();
      updateCount();
      postIpc({{ type: 'tab_group_close_tab', tab_id: tid }});
    }}
    document.querySelectorAll('.tab-btn').forEach(function(btn) {{
      btn.addEventListener('click', function() {{
        var tid = parseInt(btn.dataset.tab || '0', 10);
        if (tid) postIpc({{ type: 'tab_group_select', tab_id: tid }});
      }});
    }});
    document.querySelectorAll('.ungroup-btn').forEach(function(btn) {{
      btn.addEventListener('click', function(e) {{
        e.stopPropagation();
        var tid = parseInt(btn.dataset.tab || '0', 10);
        if (tid) removeRowAndUngroup(tid);
      }});
    }});
    document.querySelectorAll('.close-btn').forEach(function(btn) {{
      btn.addEventListener('click', function(e) {{
        e.stopPropagation();
        var tid = parseInt(btn.dataset.tab || '0', 10);
        if (tid) removeRowAndClose(tid);
      }});
    }});

    // Right-click context menu on each row inside the group dropdown
    var rowCtxMenu = document.getElementById('rowCtxMenu');
    var ctxTabId = 0;
    function hideRowCtxMenu() {{
      if (rowCtxMenu) rowCtxMenu.classList.remove('open');
      ctxTabId = 0;
      document.querySelectorAll('#tabList .row.ctx-active').forEach(function(r) {{
        r.classList.remove('ctx-active');
      }});
    }}
    document.addEventListener('contextmenu', function(e) {{
      var row = e.target && e.target.closest ? e.target.closest('#tabList .row') : null;
      if (!row || !rowCtxMenu) {{
        if (!e.target || e.target.tagName !== 'INPUT') e.preventDefault();
        hideRowCtxMenu();
        return;
      }}
      e.preventDefault();
      e.stopPropagation();
      hideRowCtxMenu();
      ctxTabId = parseInt(row.dataset.tabRow || '0', 10);
      if (!ctxTabId) return;
      row.classList.add('ctx-active');
      rowCtxMenu.classList.add('open');
      var mw = rowCtxMenu.offsetWidth || 170;
      var mh = rowCtxMenu.offsetHeight || 110;
      var x = Math.min(Math.max(6, e.clientX), Math.max(6, window.innerWidth - mw - 6));
      var y = Math.min(Math.max(6, e.clientY), Math.max(6, window.innerHeight - mh - 6));
      rowCtxMenu.style.left = x + 'px';
      rowCtxMenu.style.top = y + 'px';
    }});
    if (rowCtxMenu) {{
      rowCtxMenu.querySelectorAll('.ctx-item').forEach(function(item) {{
        item.addEventListener('click', function(e) {{
          e.stopPropagation();
          var act = item.dataset.rowAction || '';
          var tid = ctxTabId;
          hideRowCtxMenu();
          if (!tid) return;
          if (act === 'ungroup') removeRowAndUngroup(tid);
          else if (act === 'select') postIpc({{ type: 'tab_group_select', tab_id: tid }});
          else if (act === 'close') removeRowAndClose(tid);
        }});
      }});
    }}
    document.addEventListener('click', function(e) {{
      if (rowCtxMenu && rowCtxMenu.classList.contains('open') && !rowCtxMenu.contains(e.target)) {{
        hideRowCtxMenu();
      }}
      if (
        iconMenu && iconMenu.classList.contains('open') &&
        !iconMenu.contains(e.target) &&
        (!iconSelectBtn || !iconSelectBtn.contains(e.target)) &&
        (!iconBadgeBtn || !iconBadgeBtn.contains(e.target))
      ) {{
        closeIconMenu();
      }}
    }});

    var addActive = document.getElementById('addActiveBtn');
    if (addActive) {{
      addActive.addEventListener('click', function() {{
        postIpc({{ type: 'tab_group_add_active', group_id: GID }});
      }});
    }}
    var newTabBtn = document.getElementById('newTabBtn');
    if (newTabBtn) {{
      newTabBtn.addEventListener('click', function() {{
        postIpc({{ type: 'tab_group_new_tab', group_id: GID }});
      }});
    }}

    // Explicit confirmation flow for both Ungroup and Close All
    var confirmBar = document.getElementById('confirmBar');
    var confirmMsg = document.getElementById('confirmMsg');
    var confirmCancelBtn = document.getElementById('confirmCancelBtn');
    var confirmProceedBtn = document.getElementById('confirmProceedBtn');
    var footerBtns = document.getElementById('footerBtns');
    var pendingConfirmAction = null;

    function closeConfirmBar() {{
      pendingConfirmAction = null;
      if (confirmBar) confirmBar.classList.remove('open', 'mode-ungroup', 'mode-close');
      if (footerBtns) footerBtns.style.display = 'flex';
    }}
    function openConfirmBar(action) {{
      hideRowCtxMenu();
      pendingConfirmAction = action;
      var n = currentTabCount();
      var tabWord = n === 1 ? 'tab' : 'tabs';
      if (confirmBar) {{
        confirmBar.classList.remove('mode-ungroup', 'mode-close');
        confirmBar.classList.add('open', action === 'ungroup' ? 'mode-ungroup' : 'mode-close');
      }}
      if (footerBtns) footerBtns.style.display = 'none';
      if (confirmMsg) {{
        confirmMsg.textContent = action === 'ungroup'
          ? 'Ungroup all ' + n + ' ' + tabWord + ' from this group?'
          : 'Close all ' + n + ' ' + tabWord + ' in this group?';
      }}
      if (confirmProceedBtn) {{
        confirmProceedBtn.className = action === 'ungroup' ? 'fbtn warn' : 'fbtn danger-solid';
        confirmProceedBtn.textContent = action === 'ungroup' ? 'Confirm Ungroup' : 'Confirm Close All';
      }}
    }}
    var ungroupBtn = document.getElementById('ungroupBtn');
    if (ungroupBtn) {{
      ungroupBtn.addEventListener('click', function() {{
        openConfirmBar('ungroup');
      }});
    }}
    var closeAllBtn = document.getElementById('closeAllBtn');
    if (closeAllBtn) {{
      closeAllBtn.addEventListener('click', function() {{
        openConfirmBar('close');
      }});
    }}
    if (confirmCancelBtn) {{
      confirmCancelBtn.addEventListener('click', closeConfirmBar);
    }}
    if (confirmProceedBtn) {{
      confirmProceedBtn.addEventListener('click', function() {{
        var act = pendingConfirmAction;
        closeConfirmBar();
        if (act === 'ungroup') postIpc({{ type: 'tab_group_ungroup_all', group_id: GID }});
        else if (act === 'close') postIpc({{ type: 'tab_group_close_all', group_id: GID }});
      }});
    }}
    document.addEventListener('keydown', function(e) {{
      if (e.key === 'Escape') {{
        if (iconMenu && iconMenu.classList.contains('open')) {{
          e.preventDefault();
          e.stopPropagation();
          closeIconMenu();
        }} else if (rowCtxMenu && rowCtxMenu.classList.contains('open')) {{
          e.preventDefault();
          e.stopPropagation();
          hideRowCtxMenu();
        }} else if (pendingConfirmAction) {{
          e.preventDefault();
          e.stopPropagation();
          closeConfirmBar();
        }}
      }}
    }}, true);
    var tabList = document.getElementById('tabList');
    if (tabList) {{
      tabList.addEventListener('scroll', hideRowCtxMenu);
    }}
    var draggedRow = null;
    function clearDropIndicators() {{
      document.querySelectorAll('#tabList .row').forEach(function(r) {{
        r.classList.remove('drop-before', 'drop-after');
      }});
    }}
    if (tabList) {{
      tabList.addEventListener('dragstart', function(e) {{
        hideRowCtxMenu();
        var row = e.target.closest('.row');
        if (!row) return;
        draggedRow = row;
        row.classList.add('dragging');
        if (e.dataTransfer) {{
          e.dataTransfer.effectAllowed = 'move';
          e.dataTransfer.setData('text/plain', row.dataset.tabRow || '');
        }}
      }});
      tabList.addEventListener('dragover', function(e) {{
        if (!draggedRow) return;
        e.preventDefault();
        var row = e.target.closest('.row');
        clearDropIndicators();
        if (!row || row === draggedRow) return;
        var rect = row.getBoundingClientRect();
        var after = e.clientY > rect.top + rect.height / 2;
        row.classList.add(after ? 'drop-after' : 'drop-before');
      }});
      tabList.addEventListener('dragleave', function(e) {{
        if (!tabList.contains(e.relatedTarget)) clearDropIndicators();
      }});
      tabList.addEventListener('drop', function(e) {{
        if (!draggedRow) return;
        e.preventDefault();
        var target = e.target.closest('.row');
        clearDropIndicators();
        if (target && target !== draggedRow) {{
          var rect = target.getBoundingClientRect();
          var after = e.clientY > rect.top + rect.height / 2;
          if (after) {{
            tabList.insertBefore(draggedRow, target.nextSibling);
          }} else {{
            tabList.insertBefore(draggedRow, target);
          }}
          var rows = Array.prototype.slice.call(tabList.querySelectorAll('.row'));
          var newIdx = rows.indexOf(draggedRow);
          var tid = parseInt(draggedRow.dataset.tabRow || '0', 10);
          if (tid && newIdx >= 0) {{
            postIpc({{ type: 'tab_group_reorder_tab', group_id: GID, tab_id: tid, target_index: newIdx }});
          }}
        }}
      }});
      tabList.addEventListener('dragend', function() {{
        if (draggedRow) draggedRow.classList.remove('dragging');
        draggedRow = null;
        clearDropIndicators();
      }});
    }}
  </script>
</body>
</html>"#
    )
}

fn build_tab_context_menu_html(
    tab: &TabState,
    groups: &[(TabGroup, usize)],
    can_move_left: bool,
    can_move_right: bool,
    is_dark: bool,
) -> String {
    let (bg, hover, border, text, muted, accent) = if is_dark {
        ("#161124", "#282040", "#31294B", "#F5F4F8", "#9B95B0", "#EA4B71")
    } else {
        ("#FFFFFF", "#EAE8F3", "#DCDCE6", "#181622", "#6E6985", "#E03B65")
    };
    let tid = tab.id;
    let pin_lbl = if tab.pinned { "Unpin Tab" } else { "Pin Tab" };
    let mute_lbl = if tab.muted { "Unmute Tab" } else { "Mute Tab" };
    let left_dis = if can_move_left { "" } else { "disabled" };
    let right_dis = if can_move_right { "" } else { "disabled" };

    let mut groups_section = String::new();
    if !groups.is_empty() {
        groups_section.push_str(r#"<div class="sec">Add to existing group</div>"#);
        for (g, count) in groups {
            let gname = html_escape(&g.name);
            let gcol = html_escape(&g.color_hex);
            let gsvg = theme::find_tab_group_icon(&g.icon).svg;
            let gid = g.id;
            let ico_style = if !is_dark && is_light_hex_color(&g.color_hex) {
                format!(
                    "color:{gcol};background:#334155;border-radius:4px;padding:2px;width:18px;height:18px;align-items:center;justify-content:center"
                )
            } else {
                format!("color:{gcol}")
            };
            groups_section.push_str(&format!(
                r#"<button class="item" type="button" data-action="add_to_group" data-group="{gid}">
                     <span class="gico" style="{ico_style}">{gsvg}</span>
                     <span class="lbl">{gname}</span>
                     <span class="cnt">{count}</span>
                   </button>"#
            ));
        }
    }

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  html, body {{
    width: 100%; height: 100%; overflow-y: auto;
    background: {bg}; color: {text};
    font-family: 'Segoe UI', system-ui, -apple-system, sans-serif;
    font-size: 12.5px; user-select: none;
  }}
  .menu {{ padding: 6px; display: flex; flex-direction: column; gap: 2px; }}
  .sec {{
    font-size: 10.5px; color: {muted}; font-weight: 600;
    padding: 5px 8px 2px; text-transform: uppercase; letter-spacing: 0.04em;
  }}
  .sep {{ height: 1px; background: {border}; margin: 4px 2px; }}
  .item {{
    width: 100%; display: flex; align-items: center; gap: 8px;
    padding: 7px 9px; border-radius: 7px; border: none;
    background: transparent; color: {text}; font: inherit;
    text-align: left; cursor: pointer;
  }}
  .item:hover:not(:disabled) {{ background: {hover}; }}
  .item:disabled {{ opacity: 0.38; cursor: default; }}
  .item.accent {{ color: {accent}; font-weight: 600; }}
  .item.danger:hover {{ background: rgba(239, 68, 68, 0.16); color: #EF4444; }}
  .move-row {{ display: flex; gap: 4px; }}
  .move-btn {{
    flex: 1; justify-content: center; padding: 6px 6px; font-size: 11.5px;
    border: 1px solid {border};
  }}
  .gico {{ width: 14px; height: 14px; display: inline-flex; align-items: center; justify-content: center; flex-shrink: 0; }}
  .gico svg {{ width: 13px; height: 13px; display: block; }}
  .lbl {{ flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
  .cnt {{ font-size: 11px; color: {muted}; }}
</style>
</head>
<body>
  <div class="menu">
    <button class="item accent" type="button" data-action="new_group"><span class="lbl">+ Add Tab to New Group</span></button>
    {groups_section}
    <div class="sep"></div>
    <div class="move-row">
      <button class="item move-btn" type="button" data-action="move_left" {left_dis}>← Move Left</button>
      <button class="item move-btn" type="button" data-action="move_right" {right_dis}>Move Right →</button>
    </div>
    <button class="item" type="button" data-action="pin"><span class="lbl">{pin_lbl}</span></button>
    <button class="item" type="button" data-action="mute"><span class="lbl">{mute_lbl}</span></button>
    <button class="item" type="button" data-action="duplicate"><span class="lbl">Duplicate Tab</span></button>
    <div class="sep"></div>
    <button class="item danger" type="button" data-action="close"><span class="lbl">Close Tab</span></button>
  </div>
  <script>
    var TID = {tid};
    document.querySelectorAll('.item').forEach(function(btn) {{
      btn.addEventListener('click', function() {{
        if (btn.disabled) return;
        var action = btn.dataset.action || '';
        var gid = btn.dataset.group ? parseInt(btn.dataset.group, 10) : null;
        if (action && window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage(JSON.stringify({{ type: 'tab_ctx_action', tab_id: TID, action: action, group_id: gid }}));
        }}
      }});
    }});
  </script>
</body>
</html>"#
    )
}

fn build_downloads_flyout_html(items_json: &str, is_dark: bool) -> String {
    let theme_cls = if is_dark { "dark" } else { "light" };
    let scheme = if is_dark { "dark" } else { "light" };
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  :root {{ color-scheme: {scheme}; }}
  body.dark {{
    --bg: #161124;
    --surface: #1E1830;
    --hover: #282040;
    --border: #31294B;
    --text: #F5F4F8;
    --muted: #9B95B0;
    --accent: #EA4B71;
    --accent-soft: rgba(234, 75, 113, 0.16);
    --green: #29CC7A;
    --green-soft: rgba(41, 204, 122, 0.16);
    --amber: #F59E0B;
    --amber-soft: rgba(245, 158, 11, 0.16);
    --cyan: #38BDF8;
    --cyan-soft: rgba(56, 189, 248, 0.16);
    --red: #EF4444;
    --red-soft: rgba(239, 68, 68, 0.16);
  }}
  body.light {{
    --bg: #FFFFFF;
    --surface: #F7F7FA;
    --hover: #EAE8F3;
    --border: #DCDCE6;
    --text: #181622;
    --muted: #6E6985;
    --accent: #EA4B71;
    --accent-soft: rgba(234, 75, 113, 0.12);
    --green: #16A34A;
    --green-soft: rgba(22, 163, 74, 0.12);
    --amber: #D97706;
    --amber-soft: rgba(217, 119, 6, 0.12);
    --cyan: #0284C7;
    --cyan-soft: rgba(2, 132, 199, 0.12);
    --red: #DC2626;
    --red-soft: rgba(220, 38, 38, 0.12);
  }}
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  html, body {{
    width: 100%; height: 100%; overflow: hidden;
    background: var(--bg); color: var(--text);
    font-family: 'Segoe UI', system-ui, -apple-system, sans-serif;
    font-size: 13px; user-select: none;
  }}
  .wrap {{ display: flex; flex-direction: column; height: 100%; }}
  .hdr {{
    display: flex; align-items: center; justify-content: space-between;
    padding: 11px 12px 10px 14px; border-bottom: 1px solid var(--border); flex-shrink: 0;
  }}
  .hdr-title {{ font-size: 14px; font-weight: 700; color: var(--text); letter-spacing: -0.01em; }}
  .hdr-actions {{ display: flex; align-items: center; gap: 4px; }}
  .icon-btn {{
    width: 28px; height: 28px; border-radius: 7px; border: 1px solid transparent;
    background: transparent; color: var(--muted); cursor: pointer;
    display: inline-flex; align-items: center; justify-content: center;
  }}
  .icon-btn:hover {{ background: var(--hover); border-color: var(--border); color: var(--text); }}
  .icon-btn svg {{ width: 15px; height: 15px; display: block; }}
  .list {{
    flex: 1; overflow-y: auto; padding: 10px 10px 12px;
    display: flex; flex-direction: column; gap: 8px;
  }}
  .list::-webkit-scrollbar {{ width: 6px; }}
  .list::-webkit-scrollbar-track {{ background: transparent; }}
  .list::-webkit-scrollbar-thumb {{ background: var(--border); border-radius: 999px; }}
  .empty {{ padding: 26px 12px; text-align: center; color: var(--muted); font-size: 12px; }}
  .card {{
    background: var(--surface); border: 1px solid var(--border); border-radius: 10px;
    padding: 10px 11px; display: flex; flex-direction: column; gap: 6px;
  }}
  .card-top {{ display: flex; align-items: center; gap: 8px; }}
  .file-ico {{
    width: 26px; height: 26px; border-radius: 7px; flex-shrink: 0;
    background: var(--hover); color: var(--accent);
    display: flex; align-items: center; justify-content: center;
  }}
  .file-ico.done {{ color: var(--green); }}
  .file-ico.paused, .file-ico.cancelled {{ color: var(--amber); }}
  .file-ico.failed {{ color: var(--red); }}
  .file-ico svg {{ width: 14px; height: 14px; display: block; }}
  .fname {{
    flex: 1; min-width: 0; font-size: 12.5px; font-weight: 600; color: var(--text);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .pill {{
    flex-shrink: 0; padding: 2px 8px; border-radius: 999px;
    font-size: 10.5px; font-weight: 600;
    background: var(--accent-soft); color: var(--accent);
  }}
  .pill.done {{ background: var(--green-soft); color: var(--green); }}
  .pill.paused, .pill.cancelled {{ background: var(--amber-soft); color: var(--amber); }}
  .pill.accel {{ background: var(--cyan-soft); color: var(--cyan); }}
  .pill.failed {{ background: var(--red-soft); color: var(--red); }}
  .track {{
    width: 100%; height: 6px; border-radius: 999px; background: var(--hover);
    overflow: hidden; position: relative;
  }}
  .fill {{
    height: 100%; border-radius: 999px; background: var(--accent);
    transition: width 0.14s linear;
  }}
  .fill.paused {{ background: var(--amber); }}
  .fill.indet {{
    position: absolute; top: 0; bottom: 0; width: 34%;
    animation: slide 1.2s ease-in-out infinite;
  }}
  @keyframes slide {{
    0% {{ left: -34%; }}
    100% {{ left: 100%; }}
  }}
  .detail {{
    font-size: 11px; color: var(--muted);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }}
  .detail.err {{ color: var(--red); }}
  .btns {{ display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }}
  .btn {{
    padding: 4px 9px; border-radius: 7px; border: 1px solid var(--border);
    background: var(--hover); color: var(--text); font: inherit; font-size: 11px;
    font-weight: 500; cursor: pointer;
  }}
  .btn:hover {{ filter: brightness(1.08); border-color: var(--accent); }}
  .btn.primary {{ background: var(--accent); border-color: var(--accent); color: #FFFFFF; font-weight: 600; }}
  .btn.danger:hover {{ background: var(--red-soft); border-color: var(--red); color: var(--red); }}
</style>
</head>
<body class="{theme_cls}">
  <div class="wrap">
    <div class="hdr">
      <div class="hdr-title">Downloads</div>
      <div class="hdr-actions">
        <button id="openDirBtn" class="icon-btn" type="button" title="Open Downloads folder">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/></svg>
        </button>
        <button id="allDlBtn" class="icon-btn" type="button" title="Open Downloads panel">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="8" y1="6" x2="21" y2="6"/><line x1="8" y1="12" x2="21" y2="12"/><line x1="8" y1="18" x2="21" y2="18"/><line x1="3" y1="6" x2="3.01" y2="6"/><line x1="3" y1="12" x2="3.01" y2="12"/><line x1="3" y1="18" x2="3.01" y2="18"/></svg>
        </button>
        <button id="closeBtn" class="icon-btn" type="button" title="Close">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M18 6L6 18"/><path d="M6 6l12 12"/></svg>
        </button>
      </div>
    </div>
    <div id="list" class="list"></div>
  </div>
  <script>
    function postIpc(obj) {{
      if (window.ipc && window.ipc.postMessage) {{
        window.ipc.postMessage(JSON.stringify(obj));
      }}
    }}
    function esc(s) {{
      return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
    }}
    var FILE_SVG = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M5 20h14"/></svg>';
    function renderItems(items) {{
      var list = document.getElementById('list');
      if (!list) return;
      if (!items || !items.length) {{
        list.innerHTML = '<div class="empty">No recent downloads.</div>';
        return;
      }}
      var html = '';
      for (var i = 0; i < items.length; i++) {{
        var it = items[i];
        var st = it.status || 'done';
        var showBar = (st === 'active' || st === 'paused');
        var barHtml = '';
        if (showBar) {{
          if (it.indeterminate) {{
            barHtml = '<div class="track"><div class="fill indet' + (st === 'paused' ? ' paused' : '') + '"></div></div>';
          }} else {{
            var w = Math.max(2, Math.min(100, Number(it.progress || 0)));
            barHtml = '<div class="track"><div class="fill' + (st === 'paused' ? ' paused' : '') + '" style="width:' + w.toFixed(1) + '%"></div></div>';
          }}
        }}
        var btns = '';
        if (st === 'active' && it.op_id) {{
          btns += '<button class="btn" type="button" data-act="pause" data-op="' + it.op_id + '">Pause</button>';
          btns += '<button class="btn danger" type="button" data-act="cancel" data-op="' + it.op_id + '">Cancel</button>';
        }} else if (st === 'paused' && it.op_id) {{
          if (it.can_resume) {{
            btns += '<button class="btn primary" type="button" data-act="resume" data-op="' + it.op_id + '">Resume</button>';
          }}
          btns += '<button class="btn danger" type="button" data-act="cancel" data-op="' + it.op_id + '">Cancel</button>';
        }} else if (st === 'done') {{
          btns += '<button class="btn primary" type="button" data-act="open_file" data-path="' + esc(it.path) + '">Open File</button>';
        }}
        btns += '<button class="btn" type="button" data-act="open_folder" data-path="' + esc(it.path) + '">Open Folder</button>';
        var accelPill = it.accel_streams
          ? '<span class="pill accel" title="Multi-connection download accelerator">⚡ ' + esc(it.accel_streams) + '×</span>'
          : '';
        html += '<div class="card">'
          + '<div class="card-top">'
          +   '<span class="file-ico ' + esc(st) + '">' + FILE_SVG + '</span>'
          +   '<span class="fname" title="' + esc(it.filename) + '">' + esc(it.filename) + '</span>'
          +   accelPill
          +   '<span class="pill ' + esc(st) + '">' + esc(it.badge) + '</span>'
          + '</div>'
          + barHtml
          + '<div class="detail' + (st === 'failed' ? ' err' : '') + '" title="' + esc(it.path) + '">' + esc(it.detail) + '</div>'
          + '<div class="btns">' + btns + '</div>'
          + '</div>';
      }}
      list.innerHTML = html;
      list.querySelectorAll('button[data-act]').forEach(function(b) {{
        b.addEventListener('click', function(e) {{
          e.stopPropagation();
          var act = b.dataset.act || '';
          var op = b.dataset.op ? parseInt(b.dataset.op, 10) : null;
          var p = b.dataset.path || null;
          postIpc({{ type: 'dl_flyout_action', action: act, download_id: op, path: p }});
        }});
      }});
    }}
    window.__updateDownloads = function(items) {{ renderItems(items); }};
    window.__setTheme = function(isDark) {{
      document.body.className = isDark ? 'dark' : 'light';
      document.documentElement.style.colorScheme = isDark ? 'dark' : 'light';
    }};
    document.getElementById('openDirBtn').addEventListener('click', function() {{
      postIpc({{ type: 'dl_flyout_action', action: 'open_downloads_dir' }});
    }});
    document.getElementById('allDlBtn').addEventListener('click', function() {{
      postIpc({{ type: 'dl_flyout_action', action: 'open_all' }});
    }});
    document.getElementById('closeBtn').addEventListener('click', function() {{
      postIpc({{ type: 'close_ext_popup' }});
    }});
    renderItems({items_json});
  </script>
</body>
</html>"#
    )
}

fn make_light_brand_icon_rgba(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let (_r, g, _b, a) = (px[0], px[1], px[2], px[3]);
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        // Rich burnt-orange frame (#D9480F) + vibrant orange emblem (#F97316) for crisp Light Mode contrast
        let t = ((g as f32 - 96.0) / 56.0).clamp(0.0, 1.0);
        let nr = (217.0 * (1.0 - t) + 249.0 * t).round() as u8;
        let ng = (72.0 * (1.0 - t) + 115.0 * t).round() as u8;
        let nb = (15.0 * (1.0 - t) + 22.0 * t).round() as u8;
        out.extend_from_slice(&[nr, ng, nb, a]);
    }
    out
}

fn downsample_rgba_area(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; dst_w * dst_h * 4];
    for dy in 0..dst_h {
        let y0 = dy * src_h / dst_h;
        let y1 = ((dy + 1) * src_h / dst_h).max(y0 + 1).min(src_h);
        for dx in 0..dst_w {
            let x0 = dx * src_w / dst_w;
            let x1 = ((dx + 1) * src_w / dst_w).max(x0 + 1).min(src_w);
            let mut sum_a = 0u64;
            let mut sum_r = 0u64;
            let mut sum_g = 0u64;
            let mut sum_b = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row = sy * src_w;
                for sx in x0..x1 {
                    let idx = (row + sx) * 4;
                    let a = src[idx + 3] as u64;
                    sum_a += a;
                    sum_r += src[idx] as u64 * a;
                    sum_g += src[idx + 1] as u64 * a;
                    sum_b += src[idx + 2] as u64 * a;
                    count += 1;
                }
            }
            let oidx = (dy * dst_w + dx) * 4;
            if count > 0 && sum_a > 0 {
                out[oidx] = ((sum_r + sum_a / 2) / sum_a).min(255) as u8;
                out[oidx + 1] = ((sum_g + sum_a / 2) / sum_a).min(255) as u8;
                out[oidx + 2] = ((sum_b + sum_a / 2) / sum_a).min(255) as u8;
                out[oidx + 3] = ((sum_a + count / 2) / count).min(255) as u8;
            }
        }
    }
    out
}

fn make_dark_brand_icon_rgba(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let (_r, g, _b, a) = (px[0], px[1], px[2], px[3]);
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        // Bright vibrant orange frame (#FB923C) + warm luminous amber-orange emblem (#FDBA74) for Dark Mode contrast
        let t = ((g as f32 - 96.0) / 56.0).clamp(0.0, 1.0);
        let nr = (251.0 * (1.0 - t) + 253.0 * t).round() as u8;
        let ng = (146.0 * (1.0 - t) + 186.0 * t).round() as u8;
        let nb = (60.0 * (1.0 - t) + 116.0 * t).round() as u8;
        out.extend_from_slice(&[nr, ng, nb, a]);
    }
    out
}

/// Selects the tab to activate after closing the active tab at `removed_pos`:
/// prefers the tab immediately to the left (`removed_pos - 1`) if any exists,
/// otherwise falls back to the tab that was immediately to the right (now at index `0`).
fn compute_next_active_tab_index_after_close(
    removed_pos: usize,
    remaining_len: usize,
) -> Option<usize> {
    if remaining_len == 0 {
        return None;
    }
    if removed_pos > 0 {
        Some((removed_pos - 1).min(remaining_len - 1))
    } else {
        Some(0)
    }
}

fn compute_new_tab_insert_index(tabs: &[(u64, bool)], active_tab_id: u64) -> usize {
    let Some(active_idx) = tabs.iter().position(|(id, _)| *id == active_tab_id) else {
        return tabs.len();
    };
    let pinned_count = tabs.iter().filter(|(_, pinned)| *pinned).count();
    (active_idx + 1).max(pinned_count).min(tabs.len())
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TabStripLayoutMetrics {
    tab_gap: f32,
    pinned_w: f32,
    normal_tab_w: f32,
    add_btn_w: f32,
    is_multi_row: bool,
    estimated_rows: usize,
}

/// Computes adaptive single-row widths when everything fits comfortably (`normal_tab_w >= 112px`),
/// and automatically switches to clean multi-row wrapping (2+ rows) once horizontal space runs out.
fn compute_multi_row_tab_layout(
    strip_max_w: f32,
    group_widths: &[f32],
    ungrouped_total: usize,
    pinned_count: usize,
    group_btn_w: f32,
) -> TabStripLayoutMetrics {
    const MIN_COMFORTABLE_TAB_W: f32 = 112.0;
    const MAX_TAB_W: f32 = 180.0;
    let tab_gap = 5.0_f32;
    let pinned_w = 72.0_f32;
    let add_btn_w = 60.0_f32;
    let unpinned_count = ungrouped_total.saturating_sub(pinned_count);

    let group_total_w: f32 = group_widths.iter().sum::<f32>() + (group_widths.len() as f32) * tab_gap;
    let fixed_w = group_total_w
        + (pinned_count as f32) * (pinned_w + tab_gap)
        + add_btn_w
        + tab_gap
        + group_btn_w;

    if unpinned_count == 0 {
        if fixed_w <= strip_max_w + 1.0 {
            return TabStripLayoutMetrics {
                tab_gap,
                pinned_w,
                normal_tab_w: MAX_TAB_W,
                add_btn_w,
                is_multi_row: false,
                estimated_rows: 1,
            };
        }
    } else {
        let avail_unpinned = strip_max_w - fixed_w;
        let single_row_tab_w = (avail_unpinned / unpinned_count as f32) - tab_gap;
        if single_row_tab_w >= MIN_COMFORTABLE_TAB_W {
            return TabStripLayoutMetrics {
                tab_gap,
                pinned_w,
                normal_tab_w: single_row_tab_w.clamp(MIN_COMFORTABLE_TAB_W, MAX_TAB_W),
                add_btn_w,
                is_multi_row: false,
                estimated_rows: 1,
            };
        }
    }

    // Out of horizontal space -> wrap cleanly into 2 or more rows with uniform readable tab widths.
    let cols = ((strip_max_w + tab_gap) / 146.0).floor().max(2.0);
    let multi_tab_w = ((strip_max_w - (cols - 1.0) * tab_gap) / cols).clamp(MIN_COMFORTABLE_TAB_W, 172.0);

    let mut rows = 1usize;
    let mut row_x = 0.0_f32;
    let mut push_item = |w: f32| {
        if row_x > 0.0 && row_x + tab_gap + w > strip_max_w + 1.0 {
            rows += 1;
            row_x = w;
        } else if row_x > 0.0 {
            row_x += tab_gap + w;
        } else {
            row_x = w;
        }
    };
    for &gw in group_widths {
        push_item(gw);
    }
    for _ in 0..pinned_count {
        push_item(pinned_w);
    }
    for _ in 0..unpinned_count {
        push_item(multi_tab_w);
    }
    push_item(add_btn_w);
    push_item(group_btn_w);

    TabStripLayoutMetrics {
        tab_gap,
        pinned_w,
        normal_tab_w: multi_tab_w,
        add_btn_w,
        is_multi_row: true,
        estimated_rows: rows.max(2),
    }
}

#[cfg(test)]
fn compute_tab_strip_widths(
    strip_max_w: f32,
    total_tabs: usize,
    pinned_count: usize,
) -> (f32, f32, f32, f32) {
    let tab_gap = if total_tabs > 16 {
        3.0_f32
    } else if total_tabs > 8 {
        4.0_f32
    } else {
        6.0_f32
    };
    let pinned_w = if total_tabs > 14 { 48.0_f32 } else { 76.0_f32 };
    let unpinned_count = total_tabs.saturating_sub(pinned_count);

    let full_add_w = 60.0_f32;
    let used_full = (pinned_count as f32) * (pinned_w + tab_gap) + full_add_w + tab_gap;
    let raw_full = if unpinned_count > 0 {
        ((strip_max_w - used_full) / unpinned_count as f32) - tab_gap
    } else {
        180.0_f32
    };
    let add_btn_w = if raw_full < 80.0 { 32.0_f32 } else { full_add_w };

    let used_by_fixed = (pinned_count as f32) * (pinned_w + tab_gap) + add_btn_w + tab_gap;
    let avail_unpinned = (strip_max_w - used_by_fixed).max(48.0);
    let normal_tab_w = if unpinned_count > 0 {
        ((avail_unpinned / unpinned_count as f32) - tab_gap).clamp(48.0, 180.0)
    } else {
        180.0_f32
    };

    (tab_gap, pinned_w, normal_tab_w, add_btn_w)
}

fn find_drop_into_group_target(
    dragged: TabStripEntry,
    cursor_x: f32,
    cursor_y: f32,
    group_rects: &[(u64, f32, f32, f32, f32)],
) -> Option<u64> {
    if !matches!(dragged, TabStripEntry::Tab(_)) {
        return None;
    }
    for &(gid, left, right, top, bottom) in group_rects {
        let w = (right - left).max(0.0);
        if w < 1.0 {
            continue;
        }
        let inset = (w * 0.20).min(24.0);
        let inner_left = left + inset;
        let inner_right = right - inset;
        if cursor_x >= inner_left
            && cursor_x <= inner_right
            && cursor_y >= top - 2.0
            && cursor_y <= bottom + 2.0
        {
            return Some(gid);
        }
    }
    None
}

fn find_drop_onto_tab_target(
    dragged: TabStripEntry,
    dragged_is_pinned: bool,
    cursor_x: f32,
    cursor_y: f32,
    single_tab_rects: &[(u64, bool, f32, f32, f32, f32)],
) -> Option<u64> {
    let TabStripEntry::Tab(dragged_id) = dragged else {
        return None;
    };
    if dragged_is_pinned {
        return None;
    }
    for &(tid, is_pinned, left, right, top, bottom) in single_tab_rects {
        if tid == dragged_id || is_pinned {
            continue;
        }
        let w = (right - left).max(0.0);
        if w < 1.0 {
            continue;
        }
        let inset = (w * 0.25).clamp(10.0, 26.0);
        let inner_left = left + inset;
        let inner_right = right - inset;
        if inner_left <= inner_right
            && cursor_x >= inner_left
            && cursor_x <= inner_right
            && cursor_y >= top - 2.0
            && cursor_y <= bottom + 2.0
        {
            return Some(tid);
        }
    }
    None
}

/// 2D multi-row-aware drag target resolver: preserves zero-oscillation 1D hysteresis within
/// the dragged tab's current row and smoothly moves tabs onto the row above or below when
/// the cursor crosses row boundaries.
#[allow(clippy::too_many_arguments)]
fn compute_drag_target_index_2d(
    cur_idx: usize,
    zone_start: usize,
    zone_end: usize,
    cursor_x: f32,
    cursor_y: f32,
    entry_rects: &[Option<(f32, f32, f32, f32)>],
    right_thresholds: &[Option<f32>],
    left_thresholds: &[Option<f32>],
) -> Option<usize> {
    if zone_start >= zone_end || cur_idx < zone_start || cur_idx >= zone_end {
        return None;
    }
    let Some(Some((_, _, cur_top, cur_bottom))) = entry_rects.get(cur_idx) else {
        return compute_drag_target_index_with_thresholds(
            cur_idx,
            zone_start,
            zone_end,
            cursor_x,
            right_thresholds,
            left_thresholds,
        );
    };
    let cur_mid_y = (cur_top + cur_bottom) * 0.5;

    // Cursor is still on the dragged entry's current row -> apply 1D threshold hysteresis strictly on that row.
    if (cursor_y - cur_mid_y).abs() <= 17.0 {
        let mut row_right: Vec<Option<f32>> = vec![None; entry_rects.len()];
        let mut row_left: Vec<Option<f32>> = vec![None; entry_rects.len()];
        for j in zone_start..zone_end {
            if let Some(Some((_, _, t, b))) = entry_rects.get(j) {
                let mid_y = (t + b) * 0.5;
                if (mid_y - cur_mid_y).abs() <= 12.0 {
                    row_right[j] = right_thresholds.get(j).copied().flatten();
                    row_left[j] = left_thresholds.get(j).copied().flatten();
                }
            }
        }
        return compute_drag_target_index_with_thresholds(
            cur_idx, zone_start, zone_end, cursor_x, &row_right, &row_left,
        );
    }

    // Cursor moved onto another row -> locate the closest distinct row within vertical reach.
    let mut best_row_y: Option<f32> = None;
    let mut best_dy = f32::MAX;
    for j in zone_start..zone_end {
        if let Some(Some((_, _, t, b))) = entry_rects.get(j) {
            let mid_y = (t + b) * 0.5;
            if (mid_y - cur_mid_y).abs() <= 12.0 {
                continue;
            }
            let dy = (cursor_y - mid_y).abs();
            if dy < best_dy && dy <= 28.0 {
                best_dy = dy;
                best_row_y = Some(mid_y);
            }
        }
    }
    let target_row_y = best_row_y?;

    let mut row_indices: Vec<(usize, f32, f32)> = Vec::new();
    for j in zone_start..zone_end {
        if let Some(Some((l, r, t, b))) = entry_rects.get(j) {
            let mid_y = (t + b) * 0.5;
            if (mid_y - target_row_y).abs() <= 12.0 {
                row_indices.push((j, *l, *r));
            }
        }
    }
    if row_indices.is_empty() {
        return None;
    }

    if target_row_y > cur_mid_y {
        // Dragging down to a lower row: pick the rightmost item whose left edge we reached, else first item on that row.
        let chosen = row_indices
            .iter()
            .rev()
            .find(|&&(_, l, _)| cursor_x >= l)
            .map(|&(j, _, _)| j)
            .unwrap_or(row_indices[0].0);
        (chosen != cur_idx).then_some(chosen)
    } else {
        // Dragging up to a higher row: pick the leftmost item whose right edge we are left of, else last item on that row.
        let chosen = row_indices
            .iter()
            .find(|&&(_, _, r)| cursor_x <= r)
            .map(|&(j, _, _)| j)
            .unwrap_or(row_indices[row_indices.len() - 1].0);
        (chosen != cur_idx).then_some(chosen)
    }
}

#[cfg(test)]
fn compute_drag_target_index(
    cur_idx: usize,
    zone_start: usize,
    zone_end: usize,
    cursor_x: f32,
    entry_centers: &[Option<f32>],
) -> Option<usize> {
    compute_drag_target_index_with_thresholds(
        cur_idx,
        zone_start,
        zone_end,
        cursor_x,
        entry_centers,
        entry_centers,
    )
}

fn compute_drag_target_index_with_thresholds(
    cur_idx: usize,
    zone_start: usize,
    zone_end: usize,
    cursor_x: f32,
    right_thresholds: &[Option<f32>],
    left_thresholds: &[Option<f32>],
) -> Option<usize> {
    if zone_start >= zone_end || cur_idx < zone_start || cur_idx >= zone_end {
        return None;
    }
    // Check entries to the right: take the rightmost entry whose right-pass threshold the cursor passed.
    let mut rightmost: Option<usize> = None;
    for j in (cur_idx + 1)..zone_end {
        if let Some(Some(thresh)) = right_thresholds.get(j) {
            if cursor_x > *thresh {
                rightmost = Some(j);
            }
        }
    }
    if rightmost.is_some() {
        return rightmost;
    }

    // Check entries to the left: take the leftmost entry whose left-pass threshold the cursor passed.
    for j in zone_start..cur_idx {
        if let Some(Some(thresh)) = left_thresholds.get(j) {
            if cursor_x < *thresh {
                return Some(j);
            }
        }
    }
    None
}

fn reorder_tab_strip_entries(
    entries: &[TabStripEntry],
    entry: TabStripEntry,
    target_idx: usize,
    pinned_count: usize,
    is_pinned: bool,
) -> Option<Vec<TabStripEntry>> {
    let cur_idx = entries.iter().position(|&e| e == entry)?;
    let (zone_start, zone_end) = if is_pinned {
        (0, pinned_count.min(entries.len()))
    } else {
        (pinned_count.min(entries.len()), entries.len())
    };
    if zone_start >= zone_end || cur_idx < zone_start || cur_idx >= zone_end {
        return None;
    }
    let clamped = target_idx.clamp(zone_start, zone_end - 1);
    if clamped == cur_idx {
        return None;
    }
    let mut out = entries.to_vec();
    let item = out.remove(cur_idx);
    out.insert(clamped, item);
    Some(out)
}

fn reorder_tabs_to_match_strip<T>(
    tabs: &mut Vec<T>,
    new_entries: &[TabStripEntry],
    get_id: impl Fn(&T) -> u64,
    get_group: impl Fn(&T) -> Option<u64>,
) {
    let mut remaining: Vec<Option<T>> = tabs.drain(..).map(Some).collect();
    let mut rebuilt: Vec<T> = Vec::with_capacity(remaining.len());
    for entry in new_entries {
        match *entry {
            TabStripEntry::Tab(id) => {
                if let Some(slot) = remaining
                    .iter_mut()
                    .find(|s| s.as_ref().is_some_and(|t| get_id(t) == id))
                {
                    if let Some(t) = slot.take() {
                        rebuilt.push(t);
                    }
                }
            }
            TabStripEntry::Group(gid) => {
                for slot in &mut remaining {
                    if slot.as_ref().is_some_and(|t| get_group(t) == Some(gid)) {
                        if let Some(t) = slot.take() {
                            rebuilt.push(t);
                        }
                    }
                }
            }
        }
    }
    for slot in remaining {
        if let Some(t) = slot {
            rebuilt.push(t);
        }
    }
    *tabs = rebuilt;
}

fn reorder_group_member_in_vec<T>(
    tabs: &mut Vec<T>,
    group_id: u64,
    tab_id: u64,
    target_group_idx: usize,
    get_id: impl Fn(&T) -> u64,
    get_group: impl Fn(&T) -> Option<u64>,
) -> bool {
    let member_positions: Vec<usize> = tabs
        .iter()
        .enumerate()
        .filter_map(|(i, t)| (get_group(t) == Some(group_id)).then_some(i))
        .collect();
    if member_positions.len() < 2 {
        return false;
    }
    let Some(from_idx) = member_positions
        .iter()
        .position(|&pos| get_id(&tabs[pos]) == tab_id)
    else {
        return false;
    };
    let to_idx = target_group_idx.min(member_positions.len() - 1);
    if from_idx == to_idx {
        return false;
    }

    let mut slots: Vec<Option<T>> = tabs.drain(..).map(Some).collect();
    let mut members: Vec<T> = member_positions
        .iter()
        .filter_map(|&pos| slots[pos].take())
        .collect();
    let moved = members.remove(from_idx);
    members.insert(to_idx, moved);
    for (pos, tab) in member_positions.into_iter().zip(members.into_iter()) {
        slots[pos] = Some(tab);
    }
    *tabs = slots.into_iter().flatten().collect();
    true
}

fn friendly_host_title(url: &str) -> String {
    let host = extract_host(url);
    if host.is_empty() {
        url.to_string()
    } else {
        host.strip_prefix("www.").unwrap_or(&host).to_string()
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn format_sync_timestamp(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| rfc3339.to_string())
}

fn sync_win32_client_size_if_desynced(hwnd_raw: isize, window: &Window) {
    if hwnd_raw == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, IsIconic, IsZoomed, PostMessageW, SIZE_MAXIMIZED, SIZE_RESTORED,
            WM_SIZE,
        };
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        if IsIconic(hwnd).as_bool() {
            return;
        }
        let mut cr = RECT::default();
        if GetClientRect(hwnd, &mut cr).is_ok() {
            let cw = (cr.right - cr.left).max(0);
            let ch = (cr.bottom - cr.top).max(0);
            if cw < 100 || ch < 100 {
                return;
            }
            let vp = window.viewport_size();
            let scale = window.scale_factor();
            let vp_w = (f32::from(vp.width) * scale).round() as i32;
            let vp_h = (f32::from(vp.height) * scale).round() as i32;
            if (cw - vp_w).abs() > 2 || (ch - vp_h).abs() > 2 {
                let wparam = WPARAM(if IsZoomed(hwnd).as_bool() {
                    SIZE_MAXIMIZED as usize
                } else {
                    SIZE_RESTORED as usize
                });
                let lparam = LPARAM((((ch as u32) << 16) | ((cw as u32) & 0xFFFF)) as isize);
                let _ = PostMessageW(Some(hwnd), WM_SIZE, wparam, lparam);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd_raw, window);
    }
}

fn ensure_parent_hwnd_focus(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        if GetFocus() != hwnd {
            let _ = SetFocus(Some(hwnd));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = hwnd_raw;
    }
}

fn apply_win32_titlebar_theme(hwnd_raw: isize, is_dark: bool) {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let dark: i32 = i32::from(is_dark);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn apply_win32_window_icon(hwnd_raw: isize, png_bytes: &[u8]) {
    if hwnd_raw == 0 || png_bytes.is_empty() {
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateIconFromResourceEx, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, SendMessageW,
            WM_SETICON,
        };
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        if let Ok(big) =
            CreateIconFromResourceEx(png_bytes, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR)
        {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if let Ok(small) =
            CreateIconFromResourceEx(png_bytes, true, 0x0003_0000, 16, 16, LR_DEFAULTCOLOR)
        {
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd_raw, png_bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omnibox_resolves_urls_localhost_files_and_search_queries() {
        assert_eq!(
            resolve_omnibox_input("rust://newtab", SearchEngine::DuckDuckGo),
            "rust://newtab"
        );
        assert_eq!(
            resolve_omnibox_input("flow://newtab", SearchEngine::DuckDuckGo),
            "rust://newtab"
        );
        assert_eq!(
            resolve_omnibox_input("n8n.io/workflows", SearchEngine::DuckDuckGo),
            "http://n8n.io/workflows"
        );
        assert_eq!(
            resolve_omnibox_input("localhost:5678", SearchEngine::DuckDuckGo),
            "http://localhost:5678"
        );
        assert_eq!(
            resolve_omnibox_input("https://rust-lang.org", SearchEngine::Brave),
            "https://rust-lang.org"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview2 adblock", SearchEngine::DuckDuckGo),
            "https://duckduckgo.com/?q=rust+webview2+adblock"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview2", SearchEngine::Brave),
            "https://search.brave.com/search?q=rust+webview2"
        );
        assert_eq!(
            resolve_omnibox_input("rust webview2", SearchEngine::Google),
            "https://www.google.co.id/search?q=rust+webview2"
        );
        assert_eq!(
            resolve_omnibox_input(
                "chrome-extension://cfcahcanehfinkjggjfhbdbahckcgkon/popup.html",
                SearchEngine::Google
            ),
            "chrome-extension://cfcahcanehfinkjggjfhbdbahckcgkon/popup.html"
        );
        assert_eq!(
            resolve_omnibox_input("blob:https://example.com/uuid-1", SearchEngine::Google),
            "blob:https://example.com/uuid-1"
        );
        assert_eq!(
            resolve_omnibox_input("data:text/plain;base64,SGVsbG8=", SearchEngine::Google),
            "data:text/plain;base64,SGVsbG8="
        );
    }

    #[test]
    fn multi_row_tab_layout_wraps_into_multiple_rows_when_out_of_space() {
        // 4 normal tabs on a 1200px strip stay cleanly in 1 single row
        let single = compute_multi_row_tab_layout(1200.0, &[], 4, 0, 30.0);
        assert!(!single.is_multi_row);
        assert_eq!(single.estimated_rows, 1);
        assert_eq!(single.normal_tab_w, 180.0);

        // 5 groups + 8 single tabs on a 1380px strip run out of single-row space -> wrap into 2+ rows
        let groups = [110.0, 125.0, 118.0, 130.0, 145.0];
        let wrapped = compute_multi_row_tab_layout(1380.0, &groups, 8, 0, 30.0);
        assert!(wrapped.is_multi_row);
        assert!(wrapped.estimated_rows >= 2);
        assert!(
            wrapped.normal_tab_w >= 112.0,
            "multi-row tabs should stay readable (>=112px), got {}",
            wrapped.normal_tab_w
        );

        // 24 tabs wrap into 3+ rows cleanly
        let many = compute_multi_row_tab_layout(1200.0, &[], 24, 0, 30.0);
        assert!(many.is_multi_row);
        assert!(many.estimated_rows >= 3);
    }

    #[test]
    fn drag_target_index_2d_handles_same_row_and_cross_row_moves() {
        // Row 1 (y=6..36): indices 0, 1, 2
        // Row 2 (y=40..70): indices 3, 4
        let rects = [
            Some((0.0, 120.0, 6.0, 36.0)),
            Some((125.0, 245.0, 6.0, 36.0)),
            Some((250.0, 370.0, 6.0, 36.0)),
            Some((0.0, 120.0, 40.0, 70.0)),
            Some((125.0, 245.0, 40.0, 70.0)),
        ];
        let centers = [
            Some(60.0),
            Some(185.0),
            Some(310.0),
            Some(60.0),
            Some(185.0),
        ];

        // Moving index 0 horizontally on Row 1 past index 1's center moves to index 1 (NOT row 2)
        assert_eq!(
            compute_drag_target_index_2d(0, 0, 5, 200.0, 20.0, &rects, &centers, &centers),
            Some(1)
        );
        // Dragging index 0 down onto Row 2 over index 4 moves straight to index 4
        assert_eq!(
            compute_drag_target_index_2d(0, 0, 5, 180.0, 55.0, &rects, &centers, &centers),
            Some(4)
        );
        // Dragging index 4 up onto Row 1 over index 1 moves to index 1
        assert_eq!(
            compute_drag_target_index_2d(4, 0, 5, 180.0, 20.0, &rects, &centers, &centers),
            Some(1)
        );
    }

    #[test]
    fn tab_strip_shrinks_gracefully_for_many_open_tabs() {
        let strip_w = 1200.0;
        let (_, _, w4, add4) = compute_tab_strip_widths(strip_w, 4, 0);
        let (_, _, w12, _) = compute_tab_strip_widths(strip_w, 12, 0);
        let (gap20, _, w20, add20) = compute_tab_strip_widths(strip_w, 20, 0);
        assert_eq!(w4, 180.0);
        assert_eq!(add4, 60.0);
        assert!(w12 < w4 && w12 > 70.0, "12 tabs should shrink smoothly: {w12}");
        assert!(w20 >= 48.0 && w20 < w12, "20 tabs should fit cleanly: {w20}");
        assert_eq!(add20, 32.0, "add button compacts to '+' when tabs are narrow");
        let total_20 = 20.0 * (w20 + gap20) + add20;
        assert!(
            total_20 <= strip_w + 1.0,
            "20 tabs + '+' should fit inside strip_w without clipping ({total_20} > {strip_w})"
        );
    }

    #[test]
    fn orange_brand_icon_variants_render_two_tone_orange_for_light_and_dark() {
        // Burnt-orange frame pixel (#EA580C) + tangerine emblem pixel (#FF9F1C) + transparent pixel
        let input = [234, 88, 12, 255, 255, 159, 28, 255, 0, 0, 0, 0];
        let dark_out = make_dark_brand_icon_rgba(&input);
        assert!(dark_out[0] > dark_out[1] && dark_out[1] > dark_out[2] && dark_out[3] == 255);
        assert!(dark_out[4] > dark_out[5] && dark_out[5] > dark_out[6] && dark_out[7] == 255);
        assert!(dark_out[5] > dark_out[1], "emblem should be brighter than frame in dark mode");
        assert_eq!(&dark_out[8..12], &[0, 0, 0, 0]);

        let light_out = make_light_brand_icon_rgba(&input);
        assert!(light_out[0] > light_out[1] && light_out[1] > light_out[2] && light_out[3] == 255);
        assert!(light_out[4] > light_out[5] && light_out[5] > light_out[6] && light_out[7] == 255);
        assert!(light_out[5] > light_out[1], "emblem should be brighter than frame in light mode");
        assert_eq!(&light_out[8..12], &[0, 0, 0, 0]);

        let ds = downsample_rgba_area(
            &[234, 88, 12, 255, 234, 88, 12, 255, 234, 88, 12, 255, 234, 88, 12, 255],
            2,
            2,
            1,
            1,
        );
        assert_eq!(ds, vec![234, 88, 12, 255]);
    }

    #[test]
    fn extensions_stack_menu_html_escapes_and_encodes_base64() {
        assert_eq!(encode_base64(b"Rust"), "UnVzdA==");
        assert_eq!(encode_base64(b"a"), "YQ==");
        assert_eq!(encode_base64(b"ab"), "YWI=");
        assert_eq!(
            html_escape(r#"A & <B> "C" 'D'"#),
            "A &amp; &lt;B&gt; &quot;C&quot; &#39;D&#39;"
        );

        let html = build_extensions_stack_menu_html(
            &[],
            &HashSet::new(),
            &[],
            &HashMap::new(),
            true,
        );
        assert!(html.contains("No extensions installed"));
        assert!(html.contains("Manage Extensions"));
        assert!(html.contains("ext_menu_manage"));
    }

    #[test]
    fn new_tab_inserts_immediately_right_of_active_tab() {
        assert_eq!(
            compute_new_tab_insert_index(&[(1, false), (2, false), (3, false), (4, false)], 2),
            2
        );
        assert_eq!(
            compute_new_tab_insert_index(&[(1, false), (2, false), (3, false)], 1),
            1
        );
        assert_eq!(
            compute_new_tab_insert_index(&[(1, false), (2, false), (3, false)], 3),
            3
        );
        assert_eq!(
            compute_new_tab_insert_index(&[(1, true), (2, true), (3, false), (4, false)], 1),
            2
        );
        assert_eq!(
            compute_new_tab_insert_index(&[(1, false), (2, false)], 0),
            2
        );
    }

    #[test]
    fn tab_group_dropdown_and_context_menu_html_render_safely() {
        let group = TabGroup {
            id: 7,
            name: r#"Work & <Dev>"#.to_string(),
            color_hex: "#3B82F6".to_string(),
            icon: "code".to_string(),
        };
        let tab = TabState {
            id: 42,
            title: "Rust <Docs>".to_string(),
            url: "https://doc.rust-lang.org/std/".to_string(),
            loading: false,
            pinned: false,
            group_id: Some(7),
            muted: false,
            incognito: false,
            sleeping: false,
            discarded: false,
            last_active_at: Instant::now(),
            opened_at: Instant::now(),
            created_as_popup: false,
            opener_tab_id: None,
            committed_document: true,
            blocked_count: 0,
            webview: None,
        };
        let html = build_tab_group_dropdown_html(
            &group,
            &[&tab],
            42,
            Some("YouTube"),
            true,
            true,
        );
        assert!(html.contains("Work &amp; &lt;Dev&gt;"));
        assert!(html.contains("Rust &lt;Docs&gt;"));
        assert!(html.contains("tab_group_select"));
        assert!(html.contains("tab_group_rename"));
        assert!(html.contains("tab_group_recolor"));
        assert!(html.contains("tab_group_set_icon"));
        assert!(html.contains("id=\"iconSelectBtn\""));
        assert!(html.contains("id=\"iconMenu\""));
        assert!(html.contains("tab_group_add_active"));
        assert!(html.contains("tab_group_reorder_tab"));
        assert!(html.contains("id=\"confirmBar\""));
        assert!(html.contains("Confirm Ungroup"));
        assert!(html.contains("Confirm Close All"));
        assert!(html.contains("id=\"rowCtxMenu\""));
        assert!(html.contains("data-row-action=\"ungroup\""));
        assert!(html.contains("tab_group_ungroup_tab"));
        assert!(html.contains("addEventListener('contextmenu'"));

        let ctx_html = build_tab_context_menu_html(&tab, &[(group, 1)], true, false, false);
        assert!(ctx_html.contains("+ Add Tab to New Group"));
        assert!(ctx_html.contains("Work &amp; &lt;Dev&gt;"));
        assert!(ctx_html.contains("class=\"gico\""));
        assert!(ctx_html.contains("tab_ctx_action"));
        assert!(ctx_html.contains("move_left"));
        assert!(ctx_html.contains("move_right"));
    }

    #[test]
    fn drag_target_index_tracks_midpoints_without_oscillation() {
        // [A(0..70, c=35), B(74..234, c=154), C(238..308, c=273)]
        let centers = [Some(35.0), Some(154.0), Some(273.0)];
        // Cursor hasn't crossed B's midpoint yet -> no move
        assert_eq!(compute_drag_target_index(0, 0, 3, 150.0, &centers), None);
        // Cursor crosses B's midpoint -> moves to slot 1
        assert_eq!(compute_drag_target_index(0, 0, 3, 155.0, &centers), Some(1));
        // After swap: [B(0..160, c=80), A(164..234, c=199), C(238..308, c=273)]
        // At exact same cursor_x = 155.0, must NOT oscillate back left!
        let centers_after = [Some(80.0), Some(199.0), Some(273.0)];
        assert_eq!(
            compute_drag_target_index(1, 0, 3, 155.0, &centers_after),
            None
        );
        // Fast drag straight past C's midpoint jumps directly to slot 2
        assert_eq!(compute_drag_target_index(0, 0, 3, 280.0, &centers), Some(2));
        // Dragging left from slot 2 past A's midpoint jumps to slot 0
        assert_eq!(compute_drag_target_index(2, 0, 3, 20.0, &centers), Some(0));
    }

    #[test]
    fn drag_single_tab_detects_group_drop_zone_and_clean_passthrough() {
        // Group 7 pill occupies x=[100..220] (w=120, inset=24 => inner=[124..196]), y=[6..36]
        let groups = [(7u64, 100.0, 220.0, 6.0, 36.0)];

        // Single tab hovering in the middle of the group pill targets Group 7
        assert_eq!(
            find_drop_into_group_target(TabStripEntry::Tab(42), 160.0, 20.0, &groups),
            Some(7)
        );
        // Outer 20% left/right edges act as pass-through margins so user can still reorder past the group
        assert_eq!(
            find_drop_into_group_target(TabStripEntry::Tab(42), 110.0, 20.0, &groups),
            None
        );
        assert_eq!(
            find_drop_into_group_target(TabStripEntry::Tab(42), 210.0, 20.0, &groups),
            None
        );
        // Far below the tab strip does not target the group
        assert_eq!(
            find_drop_into_group_target(TabStripEntry::Tab(42), 160.0, 120.0, &groups),
            None
        );
        // Dragging a Group pill over another Group pill never drops into it (reorders instead)
        assert_eq!(
            find_drop_into_group_target(TabStripEntry::Group(3), 160.0, 20.0, &groups),
            None
        );

        // Moving single tab [Tab(0..90), Group(100..220)] past the group right threshold (196) swaps cleanly
        let r_thresh = [Some(45.0), Some(196.0)];
        let l_thresh = [Some(45.0), Some(124.0)];
        assert_eq!(
            compute_drag_target_index_with_thresholds(0, 0, 2, 195.0, &r_thresh, &l_thresh),
            None
        );
        assert_eq!(
            compute_drag_target_index_with_thresholds(0, 0, 2, 198.0, &r_thresh, &l_thresh),
            Some(1)
        );
        // After swap: [Group(0..120), Tab(130..220)]; cursor at 198 neither re-enters group nor oscillates
        let r_after = [Some(96.0), Some(175.0)];
        let l_after = [Some(24.0), Some(175.0)];
        assert_eq!(
            compute_drag_target_index_with_thresholds(1, 0, 2, 198.0, &r_after, &l_after),
            None
        );
    }

    #[test]
    fn drag_single_tab_onto_single_tab_detects_center_and_passthrough() {
        // Pinned tab 5 at [0..36], unpinned Tab 10 at [40..140], unpinned Tab 20 at [144..244] (w=100, inset=25 => inner=[169..219])
        let single_tabs = [
            (5u64, true, 0.0, 36.0, 6.0, 36.0),
            (10u64, false, 40.0, 140.0, 6.0, 36.0),
            (20u64, false, 144.0, 244.0, 6.0, 36.0),
        ];

        // Center of Tab 20 targets Tab 20 to create a new group
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 194.0, 20.0, &single_tabs),
            Some(20)
        );
        // Never targets self
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 90.0, 20.0, &single_tabs),
            None
        );
        // Never targets a pinned tab
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 18.0, 20.0, &single_tabs),
            None
        );
        // Pinned tab drags never create groups
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(5), true, 194.0, 20.0, &single_tabs),
            None
        );
        // Group pill drags never merge into single tabs
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Group(7), false, 194.0, 20.0, &single_tabs),
            None
        );
        // Outer 25% edges of Tab 20 act as pass-through margins so user can still reorder past Tab 20
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 158.0, 20.0, &single_tabs),
            None
        );
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 230.0, 20.0, &single_tabs),
            None
        );
        // Far below the tab strip does not target Tab 20
        assert_eq!(
            find_drop_onto_tab_target(TabStripEntry::Tab(10), false, 194.0, 110.0, &single_tabs),
            None
        );

        // Pass-through thresholds: [Tab 10 (0..100), Tab 20 (104..204)] => right=179, left=129
        let r_thresh = [Some(50.0), Some(179.0)];
        let l_thresh = [Some(50.0), Some(129.0)];
        assert_eq!(
            compute_drag_target_index_with_thresholds(0, 0, 2, 178.0, &r_thresh, &l_thresh),
            None
        );
        assert_eq!(
            compute_drag_target_index_with_thresholds(0, 0, 2, 181.0, &r_thresh, &l_thresh),
            Some(1)
        );
        // After swap: [Tab 20 (0..100), Tab 10 (104..204)]; cursor at 181 neither oscillates nor re-enters Tab 20
        let r_after = [Some(75.0), Some(154.0)];
        let l_after = [Some(25.0), Some(154.0)];
        assert_eq!(
            compute_drag_target_index_with_thresholds(1, 0, 2, 181.0, &r_after, &l_after),
            None
        );
    }

    #[test]
    fn reorder_tab_strip_respects_pinned_and_unpinned_zones() {
        let entries = vec![
            TabStripEntry::Tab(1), // pinned
            TabStripEntry::Tab(2), // pinned
            TabStripEntry::Tab(3), // unpinned
            TabStripEntry::Group(10),
            TabStripEntry::Tab(4), // unpinned
        ];
        // Pinned tab 1 can swap with pinned tab 2, but clamps before unpinned zone
        assert_eq!(
            reorder_tab_strip_entries(&entries, TabStripEntry::Tab(1), 4, 2, true),
            Some(vec![
                TabStripEntry::Tab(2),
                TabStripEntry::Tab(1),
                TabStripEntry::Tab(3),
                TabStripEntry::Group(10),
                TabStripEntry::Tab(4),
            ])
        );
        // Unpinned tab 4 dragged to index 0 clamps to index 2 (start of unpinned zone)
        assert_eq!(
            reorder_tab_strip_entries(&entries, TabStripEntry::Tab(4), 0, 2, false),
            Some(vec![
                TabStripEntry::Tab(1),
                TabStripEntry::Tab(2),
                TabStripEntry::Tab(4),
                TabStripEntry::Tab(3),
                TabStripEntry::Group(10),
            ])
        );
        // Moving Tab Group 10 right to the end
        assert_eq!(
            reorder_tab_strip_entries(&entries, TabStripEntry::Group(10), 4, 2, false),
            Some(vec![
                TabStripEntry::Tab(1),
                TabStripEntry::Tab(2),
                TabStripEntry::Tab(3),
                TabStripEntry::Tab(4),
                TabStripEntry::Group(10),
            ])
        );
    }

    #[test]
    fn reorder_tabs_moves_single_tabs_and_tab_groups_contiguously() {
        // (tab_id, group_id)
        let mut tabs = vec![
            (1u64, None),
            (2u64, Some(10u64)),
            (3u64, Some(10u64)),
            (4u64, None),
            (5u64, None),
        ];
        let new_entries = vec![
            TabStripEntry::Tab(5),
            TabStripEntry::Tab(1),
            TabStripEntry::Tab(4),
            TabStripEntry::Group(10),
        ];
        reorder_tabs_to_match_strip(&mut tabs, &new_entries, |t| t.0, |t| t.1);
        assert_eq!(
            tabs,
            vec![
                (5, None),
                (1, None),
                (4, None),
                (2, Some(10)),
                (3, Some(10)),
            ]
        );
    }

    #[test]
    fn reorder_group_member_updates_order_within_group_only() {
        let mut tabs = vec![
            (1u64, None),
            (2u64, Some(10u64)),
            (3u64, Some(10u64)),
            (4u64, Some(10u64)),
            (5u64, None),
        ];
        assert!(reorder_group_member_in_vec(
            &mut tabs,
            10,
            4,
            0,
            |t| t.0,
            |t| t.1
        ));
        assert_eq!(
            tabs,
            vec![
                (1, None),
                (4, Some(10)),
                (2, Some(10)),
                (3, Some(10)),
                (5, None),
            ]
        );
        // No-op when target equals current index
        assert!(!reorder_group_member_in_vec(
            &mut tabs,
            10,
            4,
            0,
            |t| t.0,
            |t| t.1
        ));
    }

    #[test]
    fn download_progress_formatting_and_summary() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
        assert_eq!(format_speed(2.0 * 1024.0 * 1024.0), "2.0 MB/s");
        assert_eq!(format_eta(10_000, 2_000.0).as_deref(), Some("5s left"));
        assert_eq!(format_eta(130_000, 1_000.0).as_deref(), Some("2m 10s left"));
        assert_eq!(format_eta(100, 0.0), None);

        let now = Instant::now();
        let mut live = LiveDownloadState {
            download_id: 1,
            db_id: Some(9),
            tab_id: 2,
            filename: "archive.zip".to_string(),
            path: "C:\\Downloads\\archive.zip".to_string(),
            bytes_received: 5 * 1024 * 1024,
            total_bytes: Some(10 * 1024 * 1024),
            started_at: now,
            last_sample_at: now,
            last_sample_bytes: 0,
            speed_bps: 1024.0 * 1024.0,
            paused: false,
            can_resume: true,
            accelerated_streams: Some(8),
        };
        assert!((live.progress_fraction().unwrap() - 0.5).abs() < 1e-4);
        let summary = live.summary_line();
        assert!(summary.contains("5.0 MB / 10.0 MB (50%)"));
        assert!(summary.contains("1.0 MB/s"));
        assert!(summary.contains("5s left"));

        live.paused = true;
        assert!(live.summary_line().starts_with("Paused • 5.0 MB / 10.0 MB (50%)"));

        live.paused = false;
        live.total_bytes = None;
        assert!(live.progress_fraction().is_none());
        assert!(live.summary_line().contains("5.0 MB downloaded"));
    }

    #[test]
    fn tab_group_white_color_included_with_contrast() {
        assert!(TAB_GROUP_COLORS.contains(&"#FFFFFF"));
        assert!(is_light_hex_color("#FFFFFF"));
        assert!(!is_light_hex_color("#3B82F6"));
        assert!(!is_light_hex_color("#64748B"));

        let group = TabGroup {
            id: 7,
            name: "Media".to_string(),
            color_hex: "#FFFFFF".to_string(),
            icon: "camera".to_string(),
        };
        let dark_html = build_tab_group_dropdown_html(&group, &[], 0, None, false, true);
        assert!(dark_html.contains("data-color=\"#FFFFFF\""));
        assert!(dark_html.contains("--gcol-fg: #181622;"));
        assert!(dark_html.contains("--gcol-ink: #FFFFFF;"));

        let light_html = build_tab_group_dropdown_html(&group, &[], 0, None, false, false);
        assert!(light_html.contains("--gcol-fg: #181622;"));
        assert!(light_html.contains("--gcol-ink: #334155;"));
        assert!(light_html.contains("--gcol-badge-bg: #334155;"));
    }

    #[test]
    fn downloads_flyout_html_matches_browser_dark_and_light_themes() {
        let sample = r#"[{"id":1,"filename":"WacOS-Rust (1).zip","path":"C:\\Downloads\\WacOS-Rust (1).zip","status":"active","badge":"41%","detail":"2.4 MB / 6.0 MB (41%)","progress":41.0,"indeterminate":false,"op_id":1,"can_resume":true,"accel_streams":8}]"#;
        let dark = build_downloads_flyout_html(sample, true);
        assert!(dark.contains(r#"<body class="dark">"#));
        assert!(dark.contains("--bg: #161124;"));
        assert!(dark.contains("--accent: #EA4B71;"));
        assert!(dark.contains("pill accel"));
        assert!(dark.contains("window.__updateDownloads"));
        assert!(dark.contains("window.__setTheme"));
        assert!(dark.contains("dl_flyout_action"));

        let light = build_downloads_flyout_html(sample, false);
        assert!(light.contains(r#"<body class="light">"#));
        assert!(light.contains("--bg: #FFFFFF;"));
        assert!(light.contains("--surface: #F7F7FA;"));
    }

    #[test]
    fn tab_active_and_inactive_indicators_are_distinct() {
        let dark = ThemePalette::for_dark(true);
        let light = ThemePalette::for_dark(false);
        for pal in [&dark, &light] {
            let active_col = tab_indicator_color(true, false, false, false, false, pal);
            let inactive_col = tab_indicator_color(false, false, false, false, false, pal);
            assert_eq!(active_col, status_green());
            assert_ne!(
                active_col, inactive_col,
                "active and inactive tab LEDs must be visually distinct"
            );
            assert_eq!(
                tab_indicator_color(false, false, false, false, true, pal),
                warning_amber()
            );
            assert_eq!(
                tab_indicator_color(true, false, true, false, false, pal),
                pal.coral_primary
            );
        }
        assert_eq!(
            tab_dropdown_led_color(true, false, false, false, false, true),
            "#29CC7A"
        );
        assert_ne!(
            tab_dropdown_led_color(false, false, false, false, false, true),
            "#29CC7A"
        );
        assert_ne!(
            tab_dropdown_led_color(false, false, false, false, false, false),
            "#29CC7A"
        );
    }

    #[test]
    fn close_tab_activates_left_neighbor_else_right() {
        // [A, B, C] closing middle tab B (pos 1) -> remaining [A, C], picks index 0 (A, left)
        assert_eq!(compute_next_active_tab_index_after_close(1, 2), Some(0));
        // [A, B, C] closing last tab C (pos 2) -> remaining [A, B], picks index 1 (B, left)
        assert_eq!(compute_next_active_tab_index_after_close(2, 2), Some(1));
        // [A, B, C] closing first tab A (pos 0) -> remaining [B, C], no left -> picks index 0 (B, right)
        assert_eq!(compute_next_active_tab_index_after_close(0, 2), Some(0));
        // [A] closing sole tab -> None
        assert_eq!(compute_next_active_tab_index_after_close(0, 0), None);
    }

    #[test]
    fn browser_shortcut_keystrokes_parse_cleanly() {
        for spec in [
            "ctrl-t",
            "ctrl-n",
            "ctrl-shift-n",
            "ctrl-w",
            "ctrl-shift-t",
            "ctrl-l",
            "ctrl-d",
            "ctrl-shift-b",
            "ctrl-h",
            "ctrl-j",
            "ctrl-f",
            "ctrl-k",
            "ctrl-r",
            "f5",
            "f12",
            "ctrl-p",
            "ctrl-o",
            "ctrl-=",
            "ctrl-+",
            "ctrl--",
            "ctrl-0",
            "ctrl-shift-pageup",
            "ctrl-shift-pagedown",
            "escape",
        ] {
            assert!(
                gpui::Keystroke::parse(spec).is_ok(),
                "GPUI failed to parse shortcut keystroke: {spec}"
            );
        }
    }
}
