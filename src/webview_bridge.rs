//! WebView2 Chromium bridge (`wry` + `webview2-com`):
//! - Hosts child `wry::WebView` tabs inside the `eframe` Win32 parent HWND
//! - Shares one `ICoreWebView2Environment` across normal tabs to save RAM
//! - Attaches `adblock-rust` `WebResourceRequested` network + 3rd-party cookie filtering
//! - Bridges title, navigation, popup-to-tab, IPC Element Zapper, and download events via `mpsc`

use crate::builtin_filters::{ELEMENT_PICKER_JS, FINGERPRINT_PROTECTION_JS, WEBSTORE_BRIDGE_JS};
use crate::download_accel::{
    AccelProbeRequest, AccelProbeSuccess, DEFAULT_ACCEL_CONNECTIONS, DownloadAccelConfig,
    MIN_ACCEL_BYTES, cancel_accelerated_download, pause_accelerated_download, probe_range_support,
    resume_accelerated_download, start_accelerated_download,
};
use crate::shields::{
    ShieldsEngine, extract_host, is_oauth_or_auth_popup, is_third_party_urls,
};
use crate::storage::ThemeMode;
use dpi::{PhysicalPosition, PhysicalSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroIsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BytesReceivedChangedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    DownloadStartingEventHandler, EstimatedEndTimeChangedEventHandler, GetCookiesCompletedHandler,
    LaunchingExternalUriSchemeEventHandler, PermissionRequestedEventHandler,
    SourceChangedEventHandler, StateChangedEventHandler, WebResourceRequestedEventHandler,
    take_pwstr,
};
use windows::core::{BOOL, HSTRING, Interface, PWSTR, w};
use wry::{
    MemoryUsageLevel, NewWindowResponse, PageLoadEvent, Rect, Theme, WebContext, WebView,
    WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

pub type SharedWebViewEnv = ICoreWebView2Environment;

static GLOBAL_NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);
static GLOBAL_NEXT_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(1);

/// Allocates a globally unique tab ID shared across normal tabs and WebView2-attached popup tabs.
pub fn alloc_tab_id() -> u64 {
    GLOBAL_NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

fn alloc_download_id() -> u64 {
    GLOBAL_NEXT_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed)
}

/// A real WebView2 child created inside `NewWindowRequested` via `NewWindowResponse::Create`
/// so `target="_blank"`, `<form method="POST" target="_blank">`, `Referer`-protected links,
/// `window.open('', '_blank')`, and `blob:`/`data:` downloads preserve full Chromium context.
pub struct AttachedPopupTab {
    pub parent_hwnd_raw: isize,
    pub tab_id: u64,
    pub opener_tab_id: u64,
    pub initial_url: String,
    pub incognito: bool,
    pub webview: TabWebView,
}

struct PendingAccelProbe {
    tab_id: u64,
    uri: String,
    filename: String,
    target_path: PathBuf,
    reserved_path_str: String,
    initial_total: Option<u64>,
    connections: u8,
    args: ICoreWebView2DownloadStartingEventArgs,
    deferral: ICoreWebView2Deferral,
    op: ICoreWebView2DownloadOperation,
}

thread_local! {
    static PENDING_ATTACHED_TABS: RefCell<Vec<AttachedPopupTab>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_DOWNLOAD_OPS: RefCell<HashMap<u64, ICoreWebView2DownloadOperation>> =
        RefCell::new(HashMap::new());
    static PENDING_ACCEL_PROBES: RefCell<HashMap<u64, PendingAccelProbe>> =
        RefCell::new(HashMap::new());
}

fn register_download_op(download_id: u64, op: ICoreWebView2DownloadOperation) {
    ACTIVE_DOWNLOAD_OPS.with(|cell| {
        cell.borrow_mut().insert(download_id, op);
    });
}

fn unregister_download_op(download_id: u64) {
    ACTIVE_DOWNLOAD_OPS.with(|cell| {
        cell.borrow_mut().remove(&download_id);
    });
}

/// Pauses an active accelerated or WebView2 download operation on the UI thread.
pub fn pause_download_operation(download_id: u64) -> bool {
    if pause_accelerated_download(download_id) {
        return true;
    }
    ACTIVE_DOWNLOAD_OPS.with(|cell| {
        if let Some(op) = cell.borrow().get(&download_id) {
            unsafe { op.Pause().is_ok() }
        } else {
            false
        }
    })
}

/// Resumes a paused accelerated or WebView2 download operation on the UI thread.
pub fn resume_download_operation(download_id: u64) -> bool {
    if resume_accelerated_download(download_id) {
        return true;
    }
    ACTIVE_DOWNLOAD_OPS.with(|cell| {
        if let Some(op) = cell.borrow().get(&download_id) {
            unsafe { op.Resume().is_ok() }
        } else {
            false
        }
    })
}

/// Cancels an active or paused accelerated or WebView2 download operation on the UI thread.
pub fn cancel_download_operation(download_id: u64) -> bool {
    if cancel_accelerated_download(download_id) {
        return true;
    }
    ACTIVE_DOWNLOAD_OPS.with(|cell| {
        if let Some(op) = cell.borrow().get(&download_id) {
            unsafe { op.Cancel().is_ok() }
        } else {
            false
        }
    })
}

/// Completes a deferred download-accelerator Range probe on the WebView2 STA UI thread:
/// cancels WebView2 and starts multi-connection parallel downloading when Range is supported,
/// or seamlessly hands control back to WebView2 when not (e.g. POST forms, < 1 MB, non-Range).
pub fn finalize_accel_probe(
    download_id: u64,
    result: Result<AccelProbeSuccess, String>,
    tx: Sender<BrowserEvent>,
) {
    let pending = PENDING_ACCEL_PROBES.with(|cell| cell.borrow_mut().remove(&download_id));
    let Some(pending) = pending else {
        return;
    };
    match result {
        Ok(probe_ok) => {
            unsafe {
                let _ = pending.args.SetCancel(true);
                let _ = pending.args.SetHandled(true);
                let _ = pending.deferral.Complete();
            }
            start_accelerated_download(
                download_id,
                pending.tab_id,
                pending.uri,
                pending.filename,
                pending.target_path,
                probe_ok,
                pending.connections,
                tx,
            );
        }
        Err(_) => {
            attach_webview2_download_listeners(
                download_id,
                pending.tab_id,
                pending.op,
                pending.uri,
                pending.filename,
                pending.reserved_path_str,
                pending.initial_total,
                tx,
            );
            unsafe {
                let _ = pending.args.SetHandled(true);
                let _ = pending.deferral.Complete();
            }
        }
    }
}

fn push_pending_attached_tab(tab: AttachedPopupTab) {
    PENDING_ATTACHED_TABS.with(|cell| {
        cell.borrow_mut().push(tab);
    });
}

/// Drains WebView2-attached popup tabs belonging to `parent_hwnd_raw` on the main UI thread.
pub fn take_pending_attached_tabs_for_window(parent_hwnd_raw: isize) -> Vec<AttachedPopupTab> {
    PENDING_ATTACHED_TABS.with(|cell| {
        let mut all = cell.borrow_mut();
        let mut matched = Vec::new();
        let mut rest = Vec::new();
        for item in all.drain(..) {
            if item.parent_hwnd_raw == parent_hwnd_raw {
                matched.push(item);
            } else {
                rest.push(item);
            }
        }
        *all = rest;
        matched
    })
}

#[derive(Debug, Clone)]
pub enum BrowserEvent {
    PageLoad {
        tab_id: u64,
        started: bool,
        url: String,
    },
    UrlChanged {
        tab_id: u64,
        url: String,
    },
    TitleChanged {
        tab_id: u64,
        title: String,
    },
    OpenNewTab {
        url: String,
        opener_tab_id: Option<u64>,
    },
    AttachedPopupTabReady,
    OpenLinkInNewWindow {
        url: String,
        opener_tab_id: Option<u64>,
    },
    OpenLinkInGroup {
        url: String,
        opener_tab_id: u64,
        group_id: Option<u64>,
    },
    RequestBlocked {
        tab_id: u64,
        #[allow(dead_code)]
        host: String,
    },
    DownloadStarted {
        download_id: u64,
        tab_id: u64,
        url: String,
        filename: String,
        path: String,
        total_bytes: Option<u64>,
        accelerated_streams: Option<u8>,
    },
    AccelProbeFinished {
        download_id: u64,
        result: Result<AccelProbeSuccess, String>,
    },
    DownloadProgress {
        download_id: u64,
        #[allow(dead_code)]
        tab_id: u64,
        bytes_received: u64,
        total_bytes: Option<u64>,
        #[allow(dead_code)]
        estimated_end_time: Option<String>,
        can_resume: bool,
        paused: bool,
    },
    DownloadCompleted {
        download_id: u64,
        tab_id: u64,
        url: String,
        path: Option<String>,
        bytes_received: u64,
        total_bytes: Option<u64>,
        success: bool,
        canceled: bool,
        error_reason: Option<String>,
    },
    IpcMessage {
        #[allow(dead_code)]
        tab_id: u64,
        body: String,
    },
    InstallExtensionSpec {
        tab_id: u64,
        spec: String,
    },
    ExtensionLoaded {
        folder_name: String,
        name: String,
        webview2_id: Option<String>,
        error: Option<String>,
    },
    ExtensionsSynced {
        entries: Vec<(String, String, bool)>,
    },
    ExtensionBadge {
        folder_name: Option<String>,
        ext_name: Option<String>,
        text: String,
        color: String,
        state: String,
        detail: Option<String>,
    },
    CloseExtensionPopup,
    ExtensionMenuLaunch {
        folder_name: String,
    },
    ExtensionMenuTogglePin {
        folder_name: String,
    },
    ExtensionMenuManage,
    TabGroupSelectTab {
        tab_id: u64,
    },
    TabGroupCloseTab {
        tab_id: u64,
    },
    TabGroupUngroupTab {
        tab_id: u64,
    },
    TabGroupNewTab {
        group_id: u64,
    },
    TabGroupAddActive {
        group_id: u64,
    },
    TabGroupRename {
        group_id: u64,
        name: String,
    },
    TabGroupRecolor {
        group_id: u64,
        color_hex: String,
    },
    TabGroupSetIcon {
        group_id: u64,
        icon: String,
    },
    TabGroupUngroupAll {
        group_id: u64,
    },
    TabGroupCloseAll {
        group_id: u64,
    },
    TabGroupReorderTab {
        group_id: u64,
        tab_id: u64,
        target_index: usize,
    },
    TabContextAction {
        tab_id: u64,
        action: String,
        group_id: Option<u64>,
    },
    DownloadsFlyoutAction {
        action: String,
        download_id: Option<u64>,
        path: Option<String>,
    },
}

pub enum PopupContent<'a> {
    Url(&'a str),
    Html(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupAlign {
    Right,
    Left,
}

/// Owned borderless Win32 floating window hosting a WebView2 extension popup
/// (`chrome-extension://<id>/<default_popup>`) anchored below the toolbar icon.
pub struct ExtensionPopupWindow {
    pub folder_name: String,
    pub opened_at: Instant,
    popup_hwnd_raw: isize,
    // Drop WebView2 controller before destroying the host HWND.
    webview: Option<WebView>,
}

impl ExtensionPopupWindow {
    pub fn is_foreground(&self) -> bool {
        if self.popup_hwnd_raw == 0 {
            return false;
        }
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
            let hwnd = HWND(self.popup_hwnd_raw as *mut core::ffi::c_void);
            GetForegroundWindow() == hwnd
        }
        #[cfg(not(target_os = "windows"))]
        {
            true
        }
    }

    pub fn eval_js(&self, js: &str) {
        if let Some(wv) = &self.webview {
            let _ = wv.evaluate_script(js);
        }
    }

    pub fn set_popup_theme(&self, mode: ThemeMode, is_dark: bool) {
        if let Some(wv) = &self.webview {
            let _ = wv.set_theme(map_wry_theme(mode, is_dark));
            let bg = if is_dark {
                (22, 17, 36, 255)
            } else {
                (255, 255, 255, 255)
            };
            let _ = wv.set_background_color(bg);
        }
        #[cfg(target_os = "windows")]
        if self.popup_hwnd_raw != 0 {
            unsafe {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::Graphics::Dwm::{
                    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
                };
                let hwnd = HWND(self.popup_hwnd_raw as *mut core::ffi::c_void);
                let dark_val: i32 = if is_dark { 1 } else { 0 };
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    &dark_val as *const i32 as *const core::ffi::c_void,
                    std::mem::size_of::<i32>() as u32,
                );
            }
        }
    }
}

impl Drop for ExtensionPopupWindow {
    fn drop(&mut self) {
        self.webview.take();
        #[cfg(target_os = "windows")]
        if self.popup_hwnd_raw != 0 {
            unsafe {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
                let hwnd = HWND(self.popup_hwnd_raw as *mut core::ffi::c_void);
                let _ = DestroyWindow(hwnd);
            }
            self.popup_hwnd_raw = 0;
        }
    }
}

#[derive(Clone, Copy)]
pub struct Win32ParentHandle {
    hwnd_isize: isize,
}

impl Win32ParentHandle {
    pub fn from_raw(hwnd_isize: isize) -> Self {
        Self { hwnd_isize }
    }

    pub fn from_window_handle(source: &impl HasWindowHandle) -> Result<Self, String> {
        let handle = source
            .window_handle()
            .map_err(|e| format!("Failed retrieving window handle: {e}"))?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => {
                let hwnd_isize = h.hwnd.get();
                enable_ws_clipchildren(hwnd_isize);
                Ok(Self { hwnd_isize })
            }
            other => Err(format!("Expected Win32 window handle, got {other:?}")),
        }
    }

    pub fn hwnd_raw(&self) -> isize {
        self.hwnd_isize
    }
}

fn enable_ws_clipchildren(hwnd_raw: isize) {
    #[cfg(target_os = "windows")]
    if hwnd_raw != 0 {
        unsafe {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                GWL_STYLE, GetWindowLongW, SetWindowLongW, WS_CLIPCHILDREN,
            };
            let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            let clip = WS_CLIPCHILDREN.0 as i32;
            if (style & clip) == 0 {
                let _ = SetWindowLongW(hwnd, GWL_STYLE, style | clip);
            }
        }
    }
}

impl HasWindowHandle for Win32ParentHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, raw_window_handle::HandleError> {
        let nz = NonZeroIsize::new(self.hwnd_isize)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(nz));
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

pub struct TabWebView {
    pub webview: WebView,
    pub last_bounds: Option<(i32, i32, i32, i32)>,
    pub last_visible: Option<bool>,
    pub zoom_level: f64,
}

impl TabWebView {
    pub fn set_bounds_cached(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        let key = (x, y, w, h);
        if self.last_bounds == Some(key) {
            return;
        }
        let rect = Rect {
            position: PhysicalPosition::new(x, y).into(),
            size: PhysicalSize::new(w as u32, h as u32).into(),
        };
        if self.webview.set_bounds(rect).is_ok() {
            self.last_bounds = Some(key);
        }
    }

    pub fn set_visible_cached(&mut self, visible: bool) {
        if self.last_visible == Some(visible) {
            return;
        }
        if self.webview.set_visible(visible).is_ok() {
            self.last_visible = Some(visible);
        }
    }

    pub fn load_url(&self, url: &str) {
        let _ = self.webview.load_url(url);
    }

    pub fn reload(&self) {
        let _ = self.webview.reload();
    }

    pub fn stop(&self) {
        unsafe {
            let _ = self.webview.webview().Stop();
        }
    }

    pub fn go_back(&self) {
        unsafe {
            let _ = self.webview.webview().GoBack();
        }
    }

    pub fn go_forward(&self) {
        unsafe {
            let _ = self.webview.webview().GoForward();
        }
    }

    pub fn can_go_back(&self) -> bool {
        let mut can = BOOL(0);
        unsafe {
            let _ = self.webview.webview().CanGoBack(&mut can);
        }
        can.as_bool()
    }

    pub fn can_go_forward(&self) -> bool {
        let mut can = BOOL(0);
        unsafe {
            let _ = self.webview.webview().CanGoForward(&mut can);
        }
        can.as_bool()
    }

    pub fn set_muted(&self, muted: bool) {
        unsafe {
            if let Ok(wv8) = self.webview.webview().cast::<ICoreWebView2_8>() {
                let _ = wv8.SetIsMuted(muted);
            }
        }
    }

    pub fn set_scripts_enabled(&self, enabled: bool) {
        unsafe {
            if let Ok(settings) = self.webview.webview().Settings() {
                let _ = settings.SetIsScriptEnabled(enabled);
            }
        }
    }

    pub fn set_zoom(&mut self, factor: f64) {
        let clamped = factor.clamp(0.35, 3.0);
        self.zoom_level = clamped;
        let _ = self.webview.zoom(clamped);
    }

    pub fn set_memory_sleeping(&self, sleeping: bool) {
        let level = if sleeping {
            MemoryUsageLevel::Low
        } else {
            MemoryUsageLevel::Normal
        };
        let _ = self.webview.set_memory_usage_level(level);
    }

    pub fn open_devtools(&self) {
        self.webview.open_devtools();
    }

    pub fn print(&self) {
        let _ = self.webview.print();
    }

    pub fn eval_js(&self, js: &str) {
        let _ = self.webview.evaluate_script(js);
    }

    pub fn find_in_page(&self, query: &str, backwards: bool) {
        if query.is_empty() {
            return;
        }
        let q_json = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
        let back_str = if backwards { "true" } else { "false" };
        let js = format!("window.find({q_json}, false, {back_str}, true, false, false, false);");
        self.eval_js(&js);
    }

    pub fn trigger_element_zapper(&self) {
        self.eval_js(ELEMENT_PICKER_JS);
    }

    pub fn autofill_credentials(&self, username: &str, password: &str) {
        let u = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".to_string());
        let p = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".to_string());
        let js = format!(
            r#"(function(){{
  const u = {u}, p = {p};
  function fill(el, val) {{
    if (!el) return;
    el.focus();
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    if (setter) setter.call(el, val); else el.value = val;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }}
  const passEl = document.querySelector('input[type="password"]:not([disabled])');
  const userEl = document.querySelector('input[type="email"]:not([disabled]), input[name*="user" i], input[name*="email" i], input[name*="login" i], input[type="text"]:not([disabled])');
  fill(userEl, u);
  fill(passEl, p);
}})();"#
        );
        self.eval_js(&js);
    }

    pub fn raw_webview(&self) -> ICoreWebView2 {
        self.webview.webview()
    }

    pub fn apply_theme(&self, mode: ThemeMode, is_dark: bool) {
        let _ = self.webview.set_theme(map_wry_theme(mode, is_dark));
        let bg = content_background_rgba(is_dark);
        let _ = self.webview.set_background_color(bg);
        let wv_com = self.webview.webview();
        apply_cdp_content_theme(&wv_com, is_dark);
        self.apply_content_theme_script(is_dark);
    }

    pub fn apply_content_theme_script(&self, is_dark: bool) {
        self.eval_js(&build_content_theme_js(is_dark));
    }
}

fn content_background_rgba(is_dark: bool) -> (u8, u8, u8, u8) {
    if is_dark {
        (14, 9, 24, 255)
    } else {
        (247, 247, 250, 255)
    }
}

fn map_wry_theme(mode: ThemeMode, is_dark: bool) -> Theme {
    match mode {
        ThemeMode::Dark => Theme::Dark,
        ThemeMode::Light => Theme::Light,
        ThemeMode::System => {
            if is_dark {
                Theme::Dark
            } else {
                Theme::Light
            }
        }
    }
}

fn call_cdp_fire_and_forget(wv: &ICoreWebView2, method: &str, params_json: &str) {
    unsafe {
        let m = HSTRING::from(method);
        let p = HSTRING::from(params_json);
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        let _ = wv.CallDevToolsProtocolMethod(&m, &p, &handler);
    }
}

/// Applies Chromium's native content theming via WebView2 DevTools Protocol:
/// 1. `Emulation.setEmulatedMedia`: updates CSS `@media (prefers-color-scheme)` + `matchMedia` live.
/// 2. `Emulation.setAutoDarkModeOverride`: enables Blink's smart auto-dark engine in Dark Mode
///    (darkening light-only sites without inverting images/videos or already-dark sites) and disables
///    it cleanly in Light Mode.
/// 3. `Emulation.setDefaultBackgroundColorOverride`: syncs Chromium's unstyled/transparent page canvas
///    background with the browser's Dark/Light surface immediately.
fn apply_cdp_content_theme(wv: &ICoreWebView2, is_dark: bool) {
    let media_params = build_cdp_emulated_media_params(is_dark);
    let auto_dark_params = build_cdp_auto_dark_params(is_dark);
    let bg_params = build_cdp_default_bg_params(is_dark);
    call_cdp_fire_and_forget(wv, "Emulation.setEmulatedMedia", &media_params);
    call_cdp_fire_and_forget(wv, "Emulation.setAutoDarkModeOverride", &auto_dark_params);
    call_cdp_fire_and_forget(
        wv,
        "Emulation.setDefaultBackgroundColorOverride",
        &bg_params,
    );
}

fn build_cdp_emulated_media_params(is_dark: bool) -> String {
    let scheme = if is_dark { "dark" } else { "light" };
    format!(r#"{{"features":[{{"name":"prefers-color-scheme","value":"{scheme}"}}]}}"#)
}

fn build_cdp_auto_dark_params(is_dark: bool) -> String {
    if is_dark {
        r#"{"enabled":true}"#.to_string()
    } else {
        r#"{"enabled":false}"#.to_string()
    }
}

fn build_cdp_default_bg_params(is_dark: bool) -> String {
    let (r, g, b, _) = content_background_rgba(is_dark);
    format!(r#"{{"color":{{"r":{r},"g":{g},"b":{b},"a":1}}}}"#)
}

/// Synchronizes document `color-scheme` (native scrollbars, inputs, and unstyled canvas),
/// adapts unstyled pages, and applies lossless color-preserving light adaptation when the
/// user switches to Light Mode on a page whose rendered background remains dark (such as
/// server-rendered dark pages or dark-only websites).
fn build_content_theme_js(is_dark: bool) -> String {
    let scheme = if is_dark { "dark" } else { "light" };
    let canvas_bg = if is_dark { "#0E0918" } else { "#F7F7FA" };
    let canvas_fg = if is_dark { "#F5F4F8" } else { "#181622" };
    format!(
        r#"(function(){{
  try {{
    var isDark = {is_dark};
    var scheme = '{scheme}';
    var styleId = '__rb_content_theme_style';
    var lightFixId = '__rb_force_light_style';

    var prevFix = document.getElementById(lightFixId);
    if (prevFix) prevFix.remove();

    var st = document.getElementById(styleId);
    if (!st) {{
      st = document.createElement('style');
      st.id = styleId;
      (document.head || document.documentElement).appendChild(st);
    }}
    st.textContent = ':root {{ color-scheme: ' + scheme + '; }}';

    var root = document.documentElement;
    if (root) {{
      root.dataset.rbTheme = scheme;
      var body = document.body;
      var hasAuthorStyles = !!document.querySelector(
        'link[rel~="stylesheet"], style:not(#' + styleId + '):not(#' + lightFixId + ')'
      );
      if (body && !hasAuthorStyles) {{
        if (!body.style.backgroundColor || body.dataset.rbAutoCanvas === '1') {{
          body.dataset.rbAutoCanvas = '1';
          body.style.backgroundColor = '{canvas_bg}';
          body.style.color = '{canvas_fg}';
        }}
      }}
    }}

    if (!isDark) {{
      var parseBgLum = function(el) {{
        if (!el) return null;
        var bg = window.getComputedStyle(el).backgroundColor;
        if (!bg || bg === 'transparent') return null;
        var m = bg.match(/rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)/i);
        if (!m) return null;
        var a = m[4] !== undefined ? parseFloat(m[4]) : 1;
        if (a < 0.15) return null;
        var r = parseFloat(m[1]) / 255;
        var g = parseFloat(m[2]) / 255;
        var b = parseFloat(m[3]) / 255;
        return 0.2126 * r + 0.7152 * g + 0.0722 * b;
      }};
      var applyLightCheck = function() {{
        try {{
          if (!document.documentElement || document.documentElement.dataset.rbTheme !== 'light') return;
          var candidates = [
            document.body,
            document.documentElement,
            document.querySelector('ytd-app, main, #app, #root')
          ];
          var lum = null;
          for (var i = 0; i < candidates.length; i++) {{
            lum = parseBgLum(candidates[i]);
            if (lum !== null) break;
          }}
          if (lum !== null && lum < 0.35) {{
            if (!document.getElementById(lightFixId)) {{
              var fix = document.createElement('style');
              fix.id = lightFixId;
              fix.textContent =
                'html {{ filter: invert(1) hue-rotate(180deg) !important; }}\n' +
                'img, video, picture, canvas, iframe, embed, object {{ filter: invert(1) hue-rotate(180deg) !important; }}\n' +
                'picture img, iframe img, iframe video {{ filter: none !important; }}';
              (document.head || document.documentElement).appendChild(fix);
            }}
          }}
        }} catch (_) {{}}
      }};
      requestAnimationFrame(function() {{ requestAnimationFrame(applyLightCheck); }});
    }}
  }} catch (_) {{}}
}})();"#,
        is_dark = if is_dark { "true" } else { "false" },
    )
}

#[derive(Debug, Clone, Default)]
pub struct TabGroupMenuSnapshot {
    pub tab_to_group: HashMap<u64, u64>,
    pub groups: Vec<(u64, String)>,
}

#[derive(Clone)]
struct TabWebViewConfig {
    parent_hwnd_raw: isize,
    incognito: bool,
    fingerprint_protection: bool,
    theme_mode: ThemeMode,
    is_dark: bool,
    downloads_dir: PathBuf,
    extensions_dir: PathBuf,
    group_menu_state: Arc<RwLock<TabGroupMenuSnapshot>>,
    shields: ShieldsEngine,
    accel_config: DownloadAccelConfig,
    opener_host: Option<String>,
    tx: Sender<BrowserEvent>,
}

pub struct WebViewFactory {
    web_context: WebContext,
    shared_env: Option<ICoreWebView2Environment>,
    extensions_dir: PathBuf,
    downloads_dir: PathBuf,
    accel_config: DownloadAccelConfig,
    group_menu_state: Arc<RwLock<TabGroupMenuSnapshot>>,
}

impl WebViewFactory {
    pub fn new_with_shared_env(
        data_dir: PathBuf,
        extensions_dir: PathBuf,
        shared_env: Option<ICoreWebView2Environment>,
    ) -> Self {
        let profile_dir = data_dir.join("webview2_profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        let downloads_dir = directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| data_dir.join("downloads"));
        let _ = std::fs::create_dir_all(&downloads_dir);

        Self {
            web_context: WebContext::new(Some(profile_dir)),
            shared_env,
            extensions_dir,
            downloads_dir,
            accel_config: DownloadAccelConfig::new(true, DEFAULT_ACCEL_CONNECTIONS),
            group_menu_state: Arc::new(RwLock::new(TabGroupMenuSnapshot::default())),
        }
    }

    pub fn update_download_accel(&self, enabled: bool, connections: u8) {
        self.accel_config.update(enabled, connections);
    }

    pub fn shared_env(&self) -> Option<ICoreWebView2Environment> {
        self.shared_env.clone()
    }

    pub fn downloads_dir(&self) -> &Path {
        &self.downloads_dir
    }

    pub fn update_group_menu_snapshot(&self, snapshot: TabGroupMenuSnapshot) {
        if let Ok(mut guard) = self.group_menu_state.write() {
            *guard = snapshot;
        }
    }

    pub fn runtime_version() -> String {
        wry::webview_version().unwrap_or_else(|_| "WebView2 Runtime".to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_tab_webview(
        &mut self,
        parent: &Win32ParentHandle,
        tab_id: u64,
        initial_url: &str,
        incognito: bool,
        fingerprint_protection: bool,
        theme_mode: ThemeMode,
        is_dark: bool,
        shields: ShieldsEngine,
        tx: Sender<BrowserEvent>,
    ) -> Result<TabWebView, String> {
        let upgraded_url = shields.maybe_upgrade_https(initial_url);
        let cfg = TabWebViewConfig {
            parent_hwnd_raw: parent.hwnd_raw(),
            incognito,
            fingerprint_protection,
            theme_mode,
            is_dark,
            downloads_dir: self.downloads_dir.clone(),
            extensions_dir: self.extensions_dir.clone(),
            group_menu_state: self.group_menu_state.clone(),
            shields,
            accel_config: self.accel_config.clone(),
            opener_host: None,
            tx,
        };
        let load_extensions = !incognito && self.shared_env.is_none();
        let tab_wv = Self::build_tab_webview_inner(
            Some(&upgraded_url),
            Some(&mut self.web_context),
            self.shared_env.clone(),
            load_extensions,
            tab_id,
            &cfg,
        )?;
        if !incognito && self.shared_env.is_none() {
            self.shared_env = Some(tab_wv.webview.environment());
        }
        Ok(tab_wv)
    }

    fn build_tab_webview_inner(
        initial_url: Option<&str>,
        web_context: Option<&mut WebContext>,
        shared_env: Option<ICoreWebView2Environment>,
        load_extensions: bool,
        tab_id: u64,
        cfg: &TabWebViewConfig,
    ) -> Result<TabWebView, String> {
        let incognito = cfg.incognito;
        let tx = cfg.tx.clone();
        let tx_load = tx.clone();
        let tx_title = tx.clone();
        let tx_new_win = tx.clone();
        let tx_popup_block = tx.clone();
        let tx_ipc = tx.clone();
        let shields_popup = cfg.shields.clone();
        let shields_perm = cfg.shields.clone();
        let start_script = cfg.shields.document_start_script();
        let allowed_popup: Arc<Mutex<Option<(String, Instant, bool)>>> =
            Arc::new(Mutex::new(None));
        let allowed_for_ipc = allowed_popup.clone();
        let allowed_for_new_win = allowed_popup;
        let popup_cfg = cfg.clone();

        let bg = content_background_rgba(cfg.is_dark);

        let mut builder = if let Some(ctx) = web_context {
            WebViewBuilder::new_with_web_context(ctx)
        } else {
            WebViewBuilder::new()
        };
        if let Some(url) = initial_url {
            builder = builder.with_url(url);
        }
        builder = builder
            .with_theme(map_wry_theme(cfg.theme_mode, cfg.is_dark))
            .with_background_color(bg)
            .with_incognito(incognito)
            .with_devtools(true)
            .with_general_autofill_enabled(true)
            .with_visible(false)
            .with_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: PhysicalSize::new(800u32, 600u32).into(),
            })
            .with_on_page_load_handler(move |event, url| {
                let started = matches!(event, PageLoadEvent::Started);
                let _ = tx_load.send(BrowserEvent::PageLoad {
                    tab_id,
                    started,
                    url,
                });
            })
            .with_document_title_changed_handler(move |title| {
                let _ = tx_title.send(BrowserEvent::TitleChanged { tab_id, title });
            })
            .with_new_window_req_handler(move |uri, features| {
                // External protocol schemes (magnet:, mailto:, tg:, steam:, etc.) launch directly
                // via the OS handler instead of creating a dead tab or mangled search query.
                if is_external_protocol_uri(&uri) {
                    let _ = open::that(&uri);
                    return NewWindowResponse::Deny;
                }

                let opener_url = unsafe {
                    let mut pwstr = PWSTR::null();
                    if features.opener.webview.Source(&mut pwstr).is_ok() {
                        take_pwstr(pwstr)
                    } else {
                        String::new()
                    }
                };
                if uri.starts_with("chrome-extension://")
                    || uri.starts_with("extension://")
                    || opener_url.starts_with("chrome-extension://")
                    || opener_url.starts_with("extension://")
                {
                    let _ = tx_new_win.send(BrowserEvent::OpenNewTab {
                        url: uri,
                        opener_tab_id: Some(tab_id),
                    });
                    return NewWindowResponse::Deny;
                }

                let has_win_feats = features.size.is_some() || features.position.is_some();
                let opener_host = extract_host(&opener_url);
                let opener_shields_on = shields_popup.is_host_shields_enabled(&opener_host);

                let has_recent_gesture = if let Ok(mut guard) = allowed_for_new_win.lock() {
                    let ok = match *guard {
                        Some((_, at, right_click)) => {
                            let ttl = Duration::from_secs(if right_click { 15 } else { 4 });
                            at.elapsed() <= ttl
                        }
                        None => false,
                    };
                    if ok {
                        if let Some((_, _, right_click)) = *guard {
                            if !right_click {
                                *guard = None;
                            }
                        }
                    }
                    ok
                } else {
                    false
                };

                let is_blank_target = uri.is_empty() || uri.eq_ignore_ascii_case("about:blank");
                if is_blank_target {
                    // Only block unsolicited `window.open('')` / `about:blank` popunders when
                    // Shields is active and there was no user click/gesture; otherwise attach a
                    // real WebView2 popup tab so async download redirects (`w.location = url`) work.
                    if opener_shields_on && (!has_recent_gesture || has_win_feats) {
                        shields_popup.record_blocked(
                            &opener_host,
                            "about:blank",
                            "popup",
                            "Blocked unsolicited blank popup",
                        );
                        let _ = tx_popup_block.send(BrowserEvent::RequestBlocked {
                            tab_id,
                            host: opener_host,
                        });
                        return NewWindowResponse::Deny;
                    }
                } else if opener_shields_on {
                    // When the user explicitly clicked a link/button/form (`has_recent_gesture`),
                    // still block known ad-network URLs while allowing featured/cross-origin download windows.
                    let (block, reason) = shields_popup.should_block_popup(
                        &uri,
                        &opener_url,
                        has_win_feats && !has_recent_gesture,
                    );
                    if block {
                        shields_popup.record_blocked(&opener_host, &uri, "popup", &reason);
                        let _ = tx_popup_block.send(BrowserEvent::RequestBlocked {
                            tab_id,
                            host: opener_host,
                        });
                        return NewWindowResponse::Deny;
                    }
                    if is_third_party_urls(&uri, &opener_url)
                        && !is_oauth_or_auth_popup(&uri)
                        && !has_recent_gesture
                    {
                        shields_popup.record_blocked(
                            &opener_host,
                            &uri,
                            "popup",
                            "Blocked unsolicited click-hijack popup",
                        );
                        let _ = tx_popup_block.send(BrowserEvent::RequestBlocked {
                            tab_id,
                            host: opener_host,
                        });
                        return NewWindowResponse::Deny;
                    }
                }

                // Attach a real child WebView2 via `NewWindowResponse::Create` so Chromium preserves
                // POST form bodies, Referer headers, cookies, window.opener, blob:/data: origins,
                // and Content-Disposition downloads natively.
                let new_tab_id = alloc_tab_id();
                let mut child_cfg = popup_cfg.clone();
                if !opener_host.is_empty() {
                    child_cfg.opener_host = Some(opener_host.clone());
                }
                match Self::build_tab_webview_inner(
                    None,
                    None,
                    Some(features.opener.environment.clone()),
                    false,
                    new_tab_id,
                    &child_cfg,
                ) {
                    Ok(child_wv) => {
                        let raw_wv = child_wv.webview.webview();
                        push_pending_attached_tab(AttachedPopupTab {
                            parent_hwnd_raw: popup_cfg.parent_hwnd_raw,
                            tab_id: new_tab_id,
                            opener_tab_id: tab_id,
                            initial_url: uri,
                            incognito: popup_cfg.incognito,
                            webview: child_wv,
                        });
                        let _ = tx_new_win.send(BrowserEvent::AttachedPopupTabReady);
                        NewWindowResponse::Create { webview: raw_wv }
                    }
                    Err(_) => {
                        if !is_blank_target {
                            let _ = tx_new_win.send(BrowserEvent::OpenNewTab {
                                url: uri,
                                opener_tab_id: Some(tab_id),
                            });
                        }
                        NewWindowResponse::Deny
                    }
                }
            })
            .with_ipc_handler(move |req| {
                let body = req.into_body();
                if body.contains("\"ext_badge\"") {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                        if val.get("type").and_then(|v| v.as_str()) == Some("ext_badge") {
                            let _ = tx_ipc.send(BrowserEvent::ExtensionBadge {
                                folder_name: val
                                    .get("folder_name")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                                ext_name: val
                                    .get("ext_name")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                                text: val
                                    .get("text")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                color: val
                                    .get("color")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("#64748B")
                                    .to_string(),
                                state: val
                                    .get("state")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                detail: val
                                    .get("detail")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                            });
                            return;
                        }
                    }
                }
                if body.contains("\"allow_popup_once\"") {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                        let url = val
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let rc = val
                            .get("right_click")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if let Ok(mut guard) = allowed_for_ipc.lock() {
                            *guard = Some((url, Instant::now(), rc));
                        }
                        return;
                    }
                }
                let _ = tx_ipc.send(BrowserEvent::IpcMessage { tab_id, body });
            });

        if !start_script.is_empty() {
            builder = builder.with_initialization_script(&start_script);
        }

        if !incognito {
            builder = builder
                .with_browser_extensions_enabled(true)
                .with_initialization_script(WEBSTORE_BRIDGE_JS);
            // Load unpacked extensions once on the shared WebView2 profile; re-calling
            // `with_extensions_path` on every new tab makes wry re-run AddBrowserExtension
            // across all installed extensions and stalls tab opening.
            if load_extensions {
                builder = builder.with_extensions_path(&cfg.extensions_dir);
            }
        }

        if cfg.fingerprint_protection {
            builder = builder.with_initialization_script(FINGERPRINT_PROTECTION_JS);
        }

        if let Some(env) = shared_env {
            builder = builder.with_environment(env);
        }

        let parent_handle = Win32ParentHandle::from_raw(cfg.parent_hwnd_raw);
        let webview = builder
            .build_as_child(&parent_handle)
            .map_err(|e| format!("WebView2 creation failed: {e}"))?;

        let wv_com = webview.webview();
        let env_com = webview.environment();
        apply_cdp_content_theme(&wv_com, cfg.is_dark);
        let tx_source = tx.clone();
        unsafe {
            let mut src_token = 0i64;
            let _ = wv_com.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(wv) = sender.as_ref() {
                        let mut pwstr = PWSTR::null();
                        if wv.Source(&mut pwstr).is_ok() {
                            let url = take_pwstr(pwstr);
                            if !url.is_empty() && url != "about:blank" {
                                let _ = tx_source.send(BrowserEvent::UrlChanged { tab_id, url });
                            }
                        }
                    }
                    Ok(())
                })),
                &mut src_token,
            );

            let mut perm_token = 0i64;
            let _ = wv_com.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    if kind == COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS {
                        let uri = {
                            let mut pwstr = PWSTR::null();
                            if args.Uri(&mut pwstr).is_ok() {
                                take_pwstr(pwstr)
                            } else {
                                String::new()
                            }
                        };
                        if shields_perm.is_host_shields_enabled(&extract_host(&uri)) {
                            let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                        }
                    } else if kind == COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS {
                        // Allow pages to initiate multiple/chained file downloads without silently stalling.
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
                    }
                    Ok(())
                })),
                &mut perm_token,
            );

            // Allow external protocol links (magnet:, mailto:, tg:, etc.) when initiated by the user.
            if let Ok(wv18) = wv_com.cast::<ICoreWebView2_18>() {
                let mut ext_uri_token = 0i64;
                let _ = wv18.add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                        let Some(args) = args else {
                            return Ok(());
                        };
                        let uri = {
                            let mut pwstr = PWSTR::null();
                            if args.Uri(&mut pwstr).is_ok() {
                                take_pwstr(pwstr)
                            } else {
                                String::new()
                            }
                        };
                        if is_external_protocol_uri(&uri) {
                            let _ = args.SetCancel(false);
                        }
                        Ok(())
                    })),
                    &mut ext_uri_token,
                );
            }
        }
        Self::attach_download_handler(
            &wv_com,
            tab_id,
            incognito,
            &cfg.downloads_dir,
            cfg.accel_config.clone(),
            tx.clone(),
        );
        Self::attach_link_context_menu(
            &wv_com,
            &env_com,
            tab_id,
            cfg.group_menu_state.clone(),
            tx.clone(),
        );
        Self::attach_adblock_interceptor(
            &wv_com,
            &env_com,
            tab_id,
            cfg.shields.clone(),
            cfg.opener_host.clone(),
            tx,
        );

        // Apply initial script setting if host already has JS blocked
        if let Some(url) = initial_url {
            let host = extract_host(url);
            let site_rule = cfg.shields.get_site_rule(&host);
            if site_rule.shields_enabled && site_rule.block_scripts {
                unsafe {
                    if let Ok(settings) = wv_com.Settings() {
                        let _ = settings.SetIsScriptEnabled(false);
                    }
                }
            }
        }

        Ok(TabWebView {
            webview,
            last_bounds: None,
            last_visible: Some(false),
            zoom_level: 1.0,
        })
    }

    /// Attaches direct COM `ICoreWebView2_4::add_DownloadStarting` + `Profile::SetDefaultDownloadFolderPath`.
    /// Suppresses Edge's off-theme download dialog (`SetHandled(true)`), probes eligible `>= 1 MB`
    /// HTTP/HTTPS downloads via `GetDeferral()` + `CookieManager::GetCookies` for Range support, and
    /// upgrades Range-capable transfers to RustBrowser's multi-connection parallel accelerator while
    /// seamlessly falling back to WebView2 for POST forms, `< 1 MB` files, `blob:`/`data:`, or
    /// non-Range servers.
    fn attach_download_handler(
        webview: &ICoreWebView2,
        tab_id: u64,
        incognito: bool,
        downloads_dir: &Path,
        accel_config: DownloadAccelConfig,
        tx: Sender<BrowserEvent>,
    ) {
        let dl_dir = downloads_dir.to_path_buf();
        let _ = std::fs::create_dir_all(&dl_dir);

        unsafe {
            if let Ok(wv13) = webview.cast::<ICoreWebView2_13>() {
                if let Ok(profile) = wv13.Profile() {
                    let dir_hs = HSTRING::from(dl_dir.as_os_str());
                    let _ = profile.SetDefaultDownloadFolderPath(&dir_hs);
                }
            }

            if let Ok(wv4) = webview.cast::<ICoreWebView2_4>() {
                let mut dl_token = 0i64;
                let _ = wv4.add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(move |sender, args| {
                        let Some(args) = args else {
                            return Ok(());
                        };
                        let op = args.DownloadOperation()?;
                        let uri = {
                            let mut pwstr = PWSTR::null();
                            if op.Uri(&mut pwstr).is_ok() {
                                take_pwstr(pwstr)
                            } else {
                                String::new()
                            }
                        };

                        let path_no_query = uri.split('?').next().unwrap_or("");
                        if !incognito
                            && (uri.contains("/service/update2/crx")
                                || uri.contains("/extensionwebstorebase/v1/crx")
                                || path_no_query.to_ascii_lowercase().ends_with(".crx"))
                        {
                            let _ = tx.send(BrowserEvent::InstallExtensionSpec {
                                tab_id,
                                spec: uri,
                            });
                            let _ = args.SetCancel(true);
                            let _ = args.SetHandled(true);
                            return Ok(());
                        }

                        let suggested = {
                            let mut pwstr = PWSTR::null();
                            if args.ResultFilePath(&mut pwstr).is_ok() {
                                PathBuf::from(take_pwstr(pwstr))
                            } else {
                                PathBuf::new()
                            }
                        };
                        let _ = std::fs::create_dir_all(&dl_dir);
                        let (final_filename, target_path) =
                            reserve_unique_download_path(&dl_dir, &suggested, &uri);
                        let reserved_path_str = target_path.display().to_string();
                        let target_hs = HSTRING::from(target_path.as_os_str());
                        let _ = args.SetResultFilePath(&target_hs);
                        // Suppress WebView2's off-theme gray/blue Edge download popup;
                        // RustBrowser renders its own browser-themed Downloads flyout and panel.
                        let _ = args.SetHandled(true);

                        let download_id = alloc_download_id();
                        let (_, initial_total, _, _) = read_download_metrics(&op);

                        let should_try_accel = !incognito
                            && accel_config.is_enabled()
                            && (uri.starts_with("http://") || uri.starts_with("https://"))
                            && initial_total.is_none_or(|t| t >= MIN_ACCEL_BYTES);

                        if should_try_accel {
                            if let Ok(deferral) = args.GetDeferral() {
                                let referer = sender.as_ref().and_then(|wv| {
                                    let mut pwstr = PWSTR::null();
                                    if wv.Source(&mut pwstr).is_ok() {
                                        let s = take_pwstr(pwstr);
                                        (s.starts_with("http://") || s.starts_with("https://"))
                                            .then_some(s)
                                    } else {
                                        None
                                    }
                                });
                                let user_agent = sender.as_ref().and_then(|wv| {
                                    let settings = wv.Settings().ok()?;
                                    let s2 = settings.cast::<ICoreWebView2Settings2>().ok()?;
                                    let mut pwstr = PWSTR::null();
                                    if s2.UserAgent(&mut pwstr).is_ok() {
                                        let ua = take_pwstr(pwstr);
                                        (!ua.trim().is_empty()).then_some(ua)
                                    } else {
                                        None
                                    }
                                });

                                let connections = accel_config.connections();
                                PENDING_ACCEL_PROBES.with(|cell| {
                                    cell.borrow_mut().insert(
                                        download_id,
                                        PendingAccelProbe {
                                            tab_id,
                                            uri: uri.clone(),
                                            filename: final_filename.clone(),
                                            target_path: target_path.clone(),
                                            reserved_path_str: reserved_path_str.clone(),
                                            initial_total,
                                            connections,
                                            args: args.clone(),
                                            deferral,
                                            op: op.clone(),
                                        },
                                    );
                                });

                                let base_req = AccelProbeRequest {
                                    uri: uri.clone(),
                                    referer,
                                    cookie: None,
                                    user_agent,
                                    expected_filename: final_filename.clone(),
                                };
                                let tx_probe = tx.clone();

                                let started_cookie_lookup = sender
                                    .as_ref()
                                    .and_then(|wv| wv.cast::<ICoreWebView2_2>().ok())
                                    .and_then(|wv2| wv2.CookieManager().ok())
                                    .is_some_and(|cm| {
                                        let uri_hs = HSTRING::from(&uri);
                                        let req_for_cb = base_req.clone();
                                        let tx_cb = tx_probe.clone();
                                        cm.GetCookies(
                                            &uri_hs,
                                            &GetCookiesCompletedHandler::create(Box::new(
                                                move |hr, list| {
                                                    let mut req = req_for_cb.clone();
                                                    if hr.is_ok() {
                                                        if let Some(list) = list {
                                                            let mut count = 0u32;
                                                            if list.Count(&mut count).is_ok()
                                                                && count > 0
                                                            {
                                                                let mut pairs =
                                                                    Vec::with_capacity(count as usize);
                                                                for idx in 0..count {
                                                                    if let Ok(c) =
                                                                        list.GetValueAtIndex(idx)
                                                                    {
                                                                        let mut n_pw = PWSTR::null();
                                                                        let mut v_pw = PWSTR::null();
                                                                        if c.Name(&mut n_pw).is_ok()
                                                                            && c.Value(&mut v_pw)
                                                                                .is_ok()
                                                                        {
                                                                            let name =
                                                                                take_pwstr(n_pw);
                                                                            let val =
                                                                                take_pwstr(v_pw);
                                                                            if !name.is_empty() {
                                                                                pairs.push(format!(
                                                                                    "{name}={val}"
                                                                                ));
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                if !pairs.is_empty() {
                                                                    req.cookie =
                                                                        Some(pairs.join("; "));
                                                                }
                                                            }
                                                        }
                                                    }
                                                    let tx_bg = tx_cb.clone();
                                                    std::thread::spawn(move || {
                                                        let result = probe_range_support(&req);
                                                        let _ = tx_bg.send(
                                                            BrowserEvent::AccelProbeFinished {
                                                                download_id,
                                                                result,
                                                            },
                                                        );
                                                    });
                                                    Ok(())
                                                },
                                            )),
                                        )
                                        .is_ok()
                                    });

                                if !started_cookie_lookup {
                                    std::thread::spawn(move || {
                                        let result = probe_range_support(&base_req);
                                        let _ = tx_probe.send(BrowserEvent::AccelProbeFinished {
                                            download_id,
                                            result,
                                        });
                                    });
                                }
                                return Ok(());
                            }
                        }

                        attach_webview2_download_listeners(
                            download_id,
                            tab_id,
                            op,
                            uri,
                            final_filename,
                            reserved_path_str,
                            initial_total,
                            tx.clone(),
                        );
                        Ok(())
                    })),
                    &mut dl_token,
                );
            }
        }
    }

    /// Creates a Chrome/Edge-style floating extension popup anchored below the toolbar icon,
    /// sharing the live WebView2 environment/profile so extension storage, service workers,
    /// and `chrome.proxy` state are shared seamlessly with all tabs.
    #[allow(clippy::too_many_arguments)]
    pub fn create_extension_popup_webview(
        &mut self,
        owner: &Win32ParentHandle,
        folder_name: String,
        content: PopupContent<'_>,
        anchor_client_x: i32,
        anchor_client_y: i32,
        width_px: i32,
        height_px: i32,
        align: PopupAlign,
        theme_mode: ThemeMode,
        is_dark: bool,
        tx: Sender<BrowserEvent>,
    ) -> Result<ExtensionPopupWindow, String> {
        use std::sync::OnceLock;
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DWMWCP_ROUND, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DwmSetWindowAttribute,
        };
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
        use windows::Win32::UI::WindowsAndMessaging::{
            CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_HINSTANCE,
            GetClientRect, GetWindowLongPtrW, RegisterClassExW, SetForegroundWindow, WNDCLASSEXW,
            WS_BORDER, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };

        unsafe extern "system" fn ext_popup_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let owner_hwnd = HWND(owner.hwnd_raw() as *mut core::ffi::c_void);
        let hinst = unsafe { HINSTANCE(GetWindowLongPtrW(owner_hwnd, GWLP_HINSTANCE) as *mut _) };
        let class_name = w!("RustBrowserExtPopupClass");

        static CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
        CLASS_REGISTERED.get_or_init(|| unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(ext_popup_wnd_proc),
                hInstance: hinst,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let mut pt = POINT {
            x: anchor_client_x,
            y: anchor_client_y,
        };
        let mut owner_right_screen: Option<i32> = None;
        unsafe {
            let mut owner_cr = RECT::default();
            if GetClientRect(owner_hwnd, &mut owner_cr).is_ok() {
                let mut br = POINT {
                    x: owner_cr.right,
                    y: owner_cr.bottom,
                };
                if ClientToScreen(owner_hwnd, &mut br).as_bool() {
                    owner_right_screen = Some(br.x);
                }
            }
            let _ = ClientToScreen(owner_hwnd, &mut pt);
        }
        let raw_x = match align {
            PopupAlign::Right => pt.x - width_px,
            PopupAlign::Left => pt.x,
        };
        let clamped_x = if let Some(max_r) = owner_right_screen {
            raw_x.min(max_r - width_px - 8)
        } else {
            raw_x
        };
        let screen_x = clamped_x.max(8);
        let screen_y = pt.y.max(8);

        let popup_hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!("Extension Popup"),
                WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN | WS_BORDER,
                screen_x,
                screen_y,
                width_px,
                height_px,
                Some(owner_hwnd),
                None,
                Some(hinst),
                None,
            )
            .map_err(|e| format!("Failed creating extension popup window: {e}"))?
        };

        unsafe {
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                popup_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
            let dark: i32 = i32::from(is_dark);
            let _ = DwmSetWindowAttribute(
                popup_hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                std::mem::size_of::<i32>() as u32,
            );
        }

        let (inner_w, inner_h) = unsafe {
            let mut cr = RECT::default();
            if GetClientRect(popup_hwnd, &mut cr).is_ok() {
                ((cr.right - cr.left).max(1) as u32, (cr.bottom - cr.top).max(1) as u32)
            } else {
                (width_px.max(1) as u32, height_px.max(1) as u32)
            }
        };

        let bg = if is_dark {
            (14, 9, 24, 255)
        } else {
            (255, 255, 255, 255)
        };
        let tx_close = tx.clone();
        let tx_new_tab = tx;
        let popup_folder_ipc = folder_name.clone();
        let popup_init_js = r#"(function(){
          window.addEventListener('keydown', function(e) {
            if (e.key === 'Escape' && !e.defaultPrevented && window.ipc && window.ipc.postMessage) {
              window.ipc.postMessage('{"type":"close_ext_popup"}');
            }
          });
          try {
            window.close = function() {
              if (window.ipc && window.ipc.postMessage) {
                window.ipc.postMessage('{"type":"close_ext_popup"}');
              }
            };
          } catch (_) {}
        })();"#;

        let mut builder = WebViewBuilder::new_with_web_context(&mut self.web_context);
        builder = match content {
            PopupContent::Url(url) => builder.with_url(url),
            PopupContent::Html(html) => builder.with_html(html),
        };
        let mut builder = builder
            .with_theme(map_wry_theme(theme_mode, is_dark))
            .with_background_color(bg)
            .with_devtools(true)
            .with_visible(true)
            .with_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: PhysicalSize::new(inner_w, inner_h).into(),
            })
            .with_initialization_script(popup_init_js)
            .with_ipc_handler(move |req| {
                let body = req.into_body();
                if body.contains("close_ext_popup") {
                    let _ = tx_close.send(BrowserEvent::CloseExtensionPopup);
                } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
                    match val.get("type").and_then(|v| v.as_str()) {
                        Some("ext_menu_launch") => {
                            if let Some(folder) = val.get("folder").and_then(|v| v.as_str()) {
                                let _ = tx_close.send(BrowserEvent::ExtensionMenuLaunch {
                                    folder_name: folder.to_string(),
                                });
                            }
                        }
                        Some("ext_menu_pin") => {
                            if let Some(folder) = val.get("folder").and_then(|v| v.as_str()) {
                                let _ = tx_close.send(BrowserEvent::ExtensionMenuTogglePin {
                                    folder_name: folder.to_string(),
                                });
                            }
                        }
                        Some("ext_menu_manage") => {
                            let _ = tx_close.send(BrowserEvent::ExtensionMenuManage);
                        }
                        Some("tab_group_select") => {
                            if let Some(tab_id) = val.get("tab_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupSelectTab { tab_id });
                            }
                        }
                        Some("tab_group_close_tab") => {
                            if let Some(tab_id) = val.get("tab_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupCloseTab { tab_id });
                            }
                        }
                        Some("tab_group_ungroup_tab") => {
                            if let Some(tab_id) = val.get("tab_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupUngroupTab { tab_id });
                            }
                        }
                        Some("tab_group_new_tab") => {
                            if let Some(group_id) = val.get("group_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupNewTab { group_id });
                            }
                        }
                        Some("tab_group_add_active") => {
                            if let Some(group_id) = val.get("group_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupAddActive { group_id });
                            }
                        }
                        Some("tab_group_rename") => {
                            if let (Some(group_id), Some(name)) = (
                                val.get("group_id").and_then(|v| v.as_u64()),
                                val.get("name").and_then(|v| v.as_str()),
                            ) {
                                let _ = tx_close.send(BrowserEvent::TabGroupRename {
                                    group_id,
                                    name: name.to_string(),
                                });
                            }
                        }
                        Some("tab_group_recolor") => {
                            if let (Some(group_id), Some(color_hex)) = (
                                val.get("group_id").and_then(|v| v.as_u64()),
                                val.get("color").and_then(|v| v.as_str()),
                            ) {
                                let _ = tx_close.send(BrowserEvent::TabGroupRecolor {
                                    group_id,
                                    color_hex: color_hex.to_string(),
                                });
                            }
                        }
                        Some("tab_group_set_icon") => {
                            if let (Some(group_id), Some(icon)) = (
                                val.get("group_id").and_then(|v| v.as_u64()),
                                val.get("icon").and_then(|v| v.as_str()),
                            ) {
                                let _ = tx_close.send(BrowserEvent::TabGroupSetIcon {
                                    group_id,
                                    icon: icon.to_string(),
                                });
                            }
                        }
                        Some("tab_group_ungroup_all") => {
                            if let Some(group_id) = val.get("group_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupUngroupAll { group_id });
                            }
                        }
                        Some("tab_group_close_all") => {
                            if let Some(group_id) = val.get("group_id").and_then(|v| v.as_u64()) {
                                let _ = tx_close.send(BrowserEvent::TabGroupCloseAll { group_id });
                            }
                        }
                        Some("tab_group_reorder_tab") => {
                            if let (Some(group_id), Some(tab_id), Some(target_index)) = (
                                val.get("group_id").and_then(|v| v.as_u64()),
                                val.get("tab_id").and_then(|v| v.as_u64()),
                                val.get("target_index").and_then(|v| v.as_u64()),
                            ) {
                                let _ = tx_close.send(BrowserEvent::TabGroupReorderTab {
                                    group_id,
                                    tab_id,
                                    target_index: target_index as usize,
                                });
                            }
                        }
                        Some("tab_ctx_action") => {
                            if let (Some(tab_id), Some(action)) = (
                                val.get("tab_id").and_then(|v| v.as_u64()),
                                val.get("action").and_then(|v| v.as_str()),
                            ) {
                                let _ = tx_close.send(BrowserEvent::TabContextAction {
                                    tab_id,
                                    action: action.to_string(),
                                    group_id: val.get("group_id").and_then(|v| v.as_u64()),
                                });
                            }
                        }
                        Some("dl_flyout_action") => {
                            if let Some(action) = val.get("action").and_then(|v| v.as_str()) {
                                let _ = tx_close.send(BrowserEvent::DownloadsFlyoutAction {
                                    action: action.to_string(),
                                    download_id: val.get("download_id").and_then(|v| v.as_u64()),
                                    path: val
                                        .get("path")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string),
                                });
                            }
                        }
                        Some("ext_badge") => {
                            let _ = tx_close.send(BrowserEvent::ExtensionBadge {
                                folder_name: Some(popup_folder_ipc.clone()),
                                ext_name: val
                                    .get("ext_name")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                                text: val
                                    .get("text")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                color: val
                                    .get("color")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("#64748B")
                                    .to_string(),
                                state: val
                                    .get("state")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                detail: val
                                    .get("detail")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string),
                            });
                        }
                        _ => {}
                    }
                }
            })
            .with_new_window_req_handler(move |uri, _| {
                if !uri.is_empty() && uri != "about:blank" {
                    let _ = tx_new_tab.send(BrowserEvent::OpenNewTab {
                        url: uri,
                        opener_tab_id: None,
                    });
                    let _ = tx_new_tab.send(BrowserEvent::CloseExtensionPopup);
                }
                NewWindowResponse::Deny
            });

        if let Some(env) = &self.shared_env {
            builder = builder.with_environment(env.clone());
        } else {
            builder = builder
                .with_browser_extensions_enabled(true)
                .with_extensions_path(&self.extensions_dir);
        }

        let popup_parent = Win32ParentHandle {
            hwnd_isize: popup_hwnd.0 as isize,
        };
        let webview = match builder.build_as_child(&popup_parent) {
            Ok(wv) => wv,
            Err(err) => {
                unsafe {
                    let _ = DestroyWindow(popup_hwnd);
                }
                return Err(format!("Extension popup WebView failed: {err}"));
            }
        };

        if self.shared_env.is_none() {
            self.shared_env = Some(webview.environment());
        }

        unsafe {
            let _ = ReleaseCapture();
            let _ = SetForegroundWindow(popup_hwnd);
        }

        Ok(ExtensionPopupWindow {
            folder_name,
            opened_at: Instant::now(),
            popup_hwnd_raw: popup_hwnd.0 as isize,
            webview: Some(webview),
        })
    }

    fn attach_link_context_menu(
        webview: &ICoreWebView2,
        env: &ICoreWebView2Environment,
        tab_id: u64,
        group_state: Arc<RwLock<TabGroupMenuSnapshot>>,
        tx: Sender<BrowserEvent>,
    ) {
        use windows::Win32::System::Com::IStream;
        unsafe {
            let Ok(wv11) = webview.cast::<ICoreWebView2_11>() else {
                return;
            };
            let Ok(env9) = env.cast::<ICoreWebView2Environment9>() else {
                return;
            };
            let mut token = 0i64;
            let _ = wv11.add_ContextMenuRequested(
                &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let target = args.ContextMenuTarget()?;
                    let mut has_link = BOOL::from(false);
                    target.HasLinkUri(&mut has_link)?;
                    let link_uri = if has_link.as_bool() {
                        let mut pwstr = PWSTR::null();
                        if target.LinkUri(&mut pwstr).is_ok() {
                            let u = take_pwstr(pwstr);
                            if u.starts_with("http://") || u.starts_with("https://") {
                                Some(u)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let selected_url = if link_uri.is_none() {
                        let mut has_sel = BOOL::from(false);
                        if target.HasSelection(&mut has_sel).is_ok() && has_sel.as_bool() {
                            let mut pwstr = PWSTR::null();
                            if target.SelectionText(&mut pwstr).is_ok() {
                                extract_selected_url(&take_pwstr(pwstr))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let is_selection_url = link_uri.is_none() && selected_url.is_some();
                    let Some(target_uri) = link_uri.or(selected_url) else {
                        return Ok(());
                    };

                    let snapshot = group_state
                        .try_read()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let current_gid = snapshot.tab_to_group.get(&tab_id).copied();
                    let current_group_name = current_gid.and_then(|gid| {
                        snapshot
                            .groups
                            .iter()
                            .find(|(id, _)| *id == gid)
                            .map(|(_, nm)| nm.clone())
                    });
                    let other_groups: Vec<(u64, String)> = snapshot
                        .groups
                        .iter()
                        .filter(|(id, _)| Some(*id) != current_gid)
                        .cloned()
                        .collect();

                    let items = args.MenuItems()?;
                    let mut count = 0u32;
                    let _ = items.Count(&mut count);

                    // Replace WebView2's built-in "Open link in new window" item so we can label it
                    // accurately as "Open link in new tab" and provide a real "Open link in new window".
                    let mut removed_open_idx: Option<u32> = None;
                    if !is_selection_url {
                        let mut i = 0u32;
                        while i < count {
                            let is_builtin_open_window = items
                                .GetValueAtIndex(i)
                                .ok()
                                .is_some_and(|existing| {
                                    let name = {
                                        let mut pw = PWSTR::null();
                                        if existing.Name(&mut pw).is_ok() {
                                            take_pwstr(pw)
                                        } else {
                                            String::new()
                                        }
                                    };
                                    let label = {
                                        let mut pw = PWSTR::null();
                                        if existing.Label(&mut pw).is_ok() {
                                            take_pwstr(pw)
                                        } else {
                                            String::new()
                                        }
                                    };
                                    is_builtin_open_link_in_new_window_item(&name, &label)
                                });
                            if is_builtin_open_window {
                                if items.RemoveValueAtIndex(i).is_ok() {
                                    if removed_open_idx.is_none() {
                                        removed_open_idx = Some(i);
                                    }
                                    count = count.saturating_sub(1);
                                    continue;
                                }
                            }
                            i += 1;
                        }
                    }

                    let mut insert_at = if is_selection_url {
                        0
                    } else {
                        removed_open_idx.unwrap_or(0).min(count)
                    };

                    let make_new_tab_cmd = |label: &str| -> windows_core::Result<ICoreWebView2ContextMenuItem> {
                        let label_hs = HSTRING::from(label);
                        let item = env9.CreateContextMenuItem(
                            &label_hs,
                            Option::<&IStream>::None,
                            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                        )?;
                        let tx_click = tx.clone();
                        let url_click = target_uri.clone();
                        let mut sel_tok = 0i64;
                        let _ = item.add_CustomItemSelected(
                            &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                                let _ = tx_click.send(BrowserEvent::OpenNewTab {
                                    url: url_click.clone(),
                                    opener_tab_id: Some(tab_id),
                                });
                                Ok(())
                            })),
                            &mut sel_tok,
                        );
                        Ok(item)
                    };

                    let make_new_window_cmd = |label: &str| -> windows_core::Result<ICoreWebView2ContextMenuItem> {
                        let label_hs = HSTRING::from(label);
                        let item = env9.CreateContextMenuItem(
                            &label_hs,
                            Option::<&IStream>::None,
                            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                        )?;
                        let tx_click = tx.clone();
                        let url_click = target_uri.clone();
                        let mut sel_tok = 0i64;
                        let _ = item.add_CustomItemSelected(
                            &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                                let _ = tx_click.send(BrowserEvent::OpenLinkInNewWindow {
                                    url: url_click.clone(),
                                    opener_tab_id: Some(tab_id),
                                });
                                Ok(())
                            })),
                            &mut sel_tok,
                        );
                        Ok(item)
                    };

                    let make_group_cmd = |label: &str, target_gid: Option<u64>| -> windows_core::Result<ICoreWebView2ContextMenuItem> {
                        let label_hs = HSTRING::from(label);
                        let item = env9.CreateContextMenuItem(
                            &label_hs,
                            Option::<&IStream>::None,
                            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                        )?;
                        let tx_click = tx.clone();
                        let url_click = target_uri.clone();
                        let mut sel_tok = 0i64;
                        let _ = item.add_CustomItemSelected(
                            &CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
                                let _ = tx_click.send(BrowserEvent::OpenLinkInGroup {
                                    url: url_click.clone(),
                                    opener_tab_id: tab_id,
                                    group_id: target_gid,
                                });
                                Ok(())
                            })),
                            &mut sel_tok,
                        );
                        Ok(item)
                    };

                    if is_selection_url {
                        let short = short_url_label(&target_uri, 38);
                        let open_tab_label = format!("Open \"{short}\" in new tab");
                        if let Ok(open_item) = make_new_tab_cmd(&open_tab_label) {
                            if items.InsertValueAtIndex(insert_at, &open_item).is_ok() {
                                insert_at += 1;
                            }
                        }
                        let open_win_label = format!("Open \"{short}\" in new window");
                        if let Ok(win_item) = make_new_window_cmd(&open_win_label) {
                            if items.InsertValueAtIndex(insert_at, &win_item).is_ok() {
                                insert_at += 1;
                            }
                        }
                    } else {
                        if let Ok(tab_item) = make_new_tab_cmd("Open link in new tab") {
                            if items.InsertValueAtIndex(insert_at, &tab_item).is_ok() {
                                insert_at += 1;
                            }
                        }
                        if let Ok(win_item) = make_new_window_cmd("Open link in new window") {
                            if items.InsertValueAtIndex(insert_at, &win_item).is_ok() {
                                insert_at += 1;
                            }
                        }
                    }

                    if let (Some(gid), Some(gname)) = (current_gid, current_group_name) {
                        let cur_label = format!("Open link in current group ({gname})");
                        if let Ok(cur_item) = make_group_cmd(&cur_label, Some(gid)) {
                            if items.InsertValueAtIndex(insert_at, &cur_item).is_ok() {
                                insert_at += 1;
                            }
                        }
                    }

                    if !other_groups.is_empty() {
                        let sub_label = HSTRING::from("Open link in tab group");
                        if let Ok(sub_item) = env9.CreateContextMenuItem(
                            &sub_label,
                            Option::<&IStream>::None,
                            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
                        ) {
                            if let Ok(children) = sub_item.Children() {
                                let mut cidx = 0u32;
                                for (ogid, ogname) in &other_groups {
                                    if let Ok(child) = make_group_cmd(ogname, Some(*ogid)) {
                                        if children.InsertValueAtIndex(cidx, &child).is_ok() {
                                            cidx += 1;
                                        }
                                    }
                                }
                                if let Ok(sep) = env9.CreateContextMenuItem(
                                    &HSTRING::from(""),
                                    Option::<&IStream>::None,
                                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
                                ) {
                                    if children.InsertValueAtIndex(cidx, &sep).is_ok() {
                                        cidx += 1;
                                    }
                                }
                                if let Ok(new_child) = make_group_cmd("+ New tab group", None) {
                                    let _ = children.InsertValueAtIndex(cidx, &new_child);
                                }
                                if items.InsertValueAtIndex(insert_at, &sub_item).is_ok() {
                                    insert_at += 1;
                                }
                            }
                        }
                    } else if !is_selection_url {
                        if let Ok(new_item) = make_group_cmd("Open link in new tab group", None) {
                            let _ = items.InsertValueAtIndex(insert_at, &new_item);
                        }
                    }

                    if is_selection_url && insert_at > 0 {
                        if let Ok(sep) = env9.CreateContextMenuItem(
                            &HSTRING::from(""),
                            Option::<&IStream>::None,
                            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR,
                        ) {
                            let _ = items.InsertValueAtIndex(insert_at, &sep);
                        }
                    }

                    Ok(())
                })),
                &mut token,
            );
        }
    }

    fn attach_adblock_interceptor(
        webview: &ICoreWebView2,
        env: &ICoreWebView2Environment,
        tab_id: u64,
        shields: ShieldsEngine,
        opener_host: Option<String>,
        tx: Sender<BrowserEvent>,
    ) {
        unsafe {
            let filter = HSTRING::from("*");
            if let Ok(wv22) = webview.cast::<ICoreWebView2_22>() {
                let _ = wv22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &filter,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                );
            } else {
                let _ = webview
                    .AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
            }

            let env_clone = env.clone();
            let mut token = 0i64;
            let _ = webview.add_WebResourceRequested(
                &WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let req = args.Request()?;

                    let uri = {
                        let mut pwstr = PWSTR::null();
                        req.Uri(&mut pwstr)?;
                        take_pwstr(pwstr)
                    };
                    if !uri.starts_with("http://") && !uri.starts_with("https://") {
                        return Ok(());
                    }
                    if is_fast_pass_media_or_static_asset(&uri) || is_likely_file_download_url(&uri)
                    {
                        return Ok(());
                    }

                    let method = {
                        let mut pwstr = PWSTR::null();
                        if req.Method(&mut pwstr).is_ok() {
                            take_pwstr(pwstr)
                        } else {
                            "GET".to_string()
                        }
                    };

                    let headers = req.Headers()?;
                    let page_url = if let Some(wv) = sender.as_ref() {
                        let mut pwstr = PWSTR::null();
                        if wv.Source(&mut pwstr).is_ok() {
                            take_pwstr(pwstr)
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    // If the user deactivated Shields on the current page, opener page (for fresh
                    // `target="_blank"` popups still at `about:blank`), or target host, bypass
                    // adblocking & cookie stripping for ALL requests initiated from this page.
                    let page_host = extract_host(&page_url);
                    if !page_host.is_empty() && !shields.is_host_shields_enabled(&page_host) {
                        return Ok(());
                    }
                    if page_host.is_empty() {
                        if let Some(ref oh) = opener_host {
                            if !oh.is_empty() && !shields.is_host_shields_enabled(oh) {
                                return Ok(());
                            }
                        }
                    }

                    let mut source_url = {
                        let mut pwstr = PWSTR::null();
                        if headers.GetHeader(w!("Referer"), &mut pwstr).is_ok() {
                            take_pwstr(pwstr)
                        } else {
                            String::new()
                        }
                    };
                    let referer_host = extract_host(&source_url);
                    if !referer_host.is_empty() && !shields.is_host_shields_enabled(&referer_host) {
                        return Ok(());
                    }
                    let target_host = extract_host(&uri);
                    if !target_host.is_empty() && !shields.is_host_shields_enabled(&target_host) {
                        return Ok(());
                    }
                    if source_url.is_empty() {
                        source_url = page_url.clone();
                    }

                    let sec_dest = {
                        let mut pwstr = PWSTR::null();
                        if headers.GetHeader(w!("Sec-Fetch-Dest"), &mut pwstr).is_ok() {
                            take_pwstr(pwstr).to_ascii_lowercase()
                        } else {
                            String::new()
                        }
                    };
                    let sec_mode = {
                        let mut pwstr = PWSTR::null();
                        if headers.GetHeader(w!("Sec-Fetch-Mode"), &mut pwstr).is_ok() {
                            take_pwstr(pwstr).to_ascii_lowercase()
                        } else {
                            String::new()
                        }
                    };

                    // Never inject synthetic 0-byte 200/204 responses or strip cookies on
                    // top-level navigations and `<a download>` / form-POST download requests
                    // (`sec_mode == "navigate"`), which would otherwise save empty 0 B files!
                    if sec_mode == "navigate" && sec_dest != "iframe" && sec_dest != "frame" {
                        return Ok(());
                    }

                    let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER;
                    let _ = args.ResourceContext(&mut ctx);
                    let resource_type = match sec_dest.as_str() {
                        "iframe" | "frame" | "fencedframe" => "sub_frame",
                        "script" | "worker" | "sharedworker" | "serviceworker" => "script",
                        "style" => "stylesheet",
                        "image" => "image",
                        "font" => "font",
                        "media" | "video" | "audio" | "track" => "media",
                        "embed" | "object" => "object",
                        "document" => "document",
                        _ => {
                            let mapped = map_resource_context(ctx);
                            if mapped == "document"
                                && sec_mode != "navigate"
                                && (page_url.starts_with("http://")
                                    || page_url.starts_with("https://"))
                                && uri != page_url
                                && is_third_party_urls(&uri, &page_url)
                            {
                                "sub_frame"
                            } else {
                                mapped
                            }
                        }
                    };

                    if resource_type == "document" {
                        source_url = uri.clone();
                    }

                    let (decision, strip_cookies, _) =
                        shields.evaluate_request(&uri, &source_url, resource_type, &method);

                    // Never strip cookies on top-level navigations or `<a download>` requests
                    // (`sec_mode == "navigate"`), so authenticated CDN/cloud downloads keep sessions.
                    if strip_cookies && resource_type != "document" && sec_mode != "navigate" {
                        let _ = headers.RemoveHeader(w!("Cookie"));
                    }

                    if decision.block {
                        let host = extract_host(&source_url);
                        shields.record_blocked(&host, &uri, resource_type, &decision.reason);
                        let _ = tx.send(BrowserEvent::RequestBlocked { tab_id, host });

                        let (status_code, reason_text, header_str) = match resource_type {
                            "script" => (
                                200,
                                "OK",
                                "Content-Type: application/javascript; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store",
                            ),
                            "sub_frame" => (
                                200,
                                "OK",
                                "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store",
                            ),
                            "stylesheet" => (
                                200,
                                "OK",
                                "Content-Type: text/css; charset=utf-8\r\nAccess-Control-Allow-Origin: *",
                            ),
                            "xmlhttprequest" | "fetch" => (
                                403,
                                "Forbidden",
                                "Access-Control-Allow-Origin: *\r\nCache-Control: no-store",
                            ),
                            _ => (
                                204,
                                "No Content",
                                "Access-Control-Allow-Origin: *\r\nCache-Control: no-store",
                            ),
                        };
                        let reason_hs = HSTRING::from(reason_text);
                        let resp_headers = HSTRING::from(header_str);
                        if let Ok(resp) = env_clone.CreateWebResourceResponse(
                            None,
                            status_code,
                            &reason_hs,
                            &resp_headers,
                        ) {
                            let _ = args.SetResponse(&resp);
                        }
                    }

                    Ok(())
                })),
                &mut token,
            );
        }
    }
}

/// Fast-passes high-volume static/media CDN endpoints (YouTube video chunks, thumbnails,
/// channel avatars, web fonts) directly on the WebView2 UI thread without COM header queries
/// or 7MB adblock-engine lookups.
fn is_fast_pass_media_or_static_asset(uri: &str) -> bool {
    let rest = uri
        .strip_prefix("https://")
        .or_else(|| uri.strip_prefix("http://"))
        .unwrap_or("");
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_no_port = host.split(':').next().unwrap_or(host);
    if host_no_port.ends_with(".googlevideo.com")
        && path.starts_with("/videoplayback")
        && !path.contains("oad=")
        && !path.contains("adformat=")
    {
        return true;
    }
    if (host_no_port == "www.youtube.com" || host_no_port == "m.youtube.com")
        && (path.starts_with("/s/desktop/") || path.starts_with("/s/player/"))
    {
        return true;
    }
    matches!(
        host_no_port,
        "i.ytimg.com"
            | "i9.ytimg.com"
            | "s.ytimg.com"
            | "yt3.ggpht.com"
            | "yt3.googleusercontent.com"
            | "jnn-pa.googleapis.com"
            | "fonts.gstatic.com"
            | "fonts.googleapis.com"
    )
}

fn map_resource_context(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "fetch",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT => "csp_report",
        _ => "other",
    }
}

/// Checks whether user-selected text in a web page represents an HTTP/HTTPS URL
/// (with or without scheme, e.g. `https://example.com`, `github.com/rust-lang`, `localhost:3000`)
/// and returns the normalized URL string if valid.
pub fn extract_selected_url(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    // Strip common wrapping punctuation/quotes accidentally included when highlighting text
    s = s.trim_start_matches(|c| matches!(c, '<' | '(' | '[' | '"' | '\'' | '`'));
    s = s.trim_end_matches(|c| matches!(c, '>' | ']' | '"' | '\'' | '`' | ',' | ';' | '.' | '!' | '?'));
    if s.ends_with(')') && s.matches('(').count() < s.matches(')').count() {
        s = s.trim_end_matches(')');
    }
    if s.is_empty() || s.len() > 2048 || s.chars().any(char::is_whitespace) {
        return None;
    }

    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = url::Url::parse(s).ok()?;
        let host = parsed.host_str()?;
        if host.is_empty() {
            return None;
        }
        return Some(parsed.to_string());
    }

    // Reject non-http schemes (javascript:, mailto:, data:, etc.) and email addresses
    if s.contains("://") {
        return None;
    }
    let authority = s.split('/').next().unwrap_or(s);
    if authority.contains('@') {
        return None;
    }
    if let Some((before_colon, after_colon)) = authority.split_once(':') {
        if after_colon.is_empty() || !after_colon.chars().all(|c| c.is_ascii_digit()) {
            let _ = before_colon;
            return None;
        }
    }

    let host_only = authority.split(':').next().unwrap_or(authority);
    let is_local_or_ip = host_only.eq_ignore_ascii_case("localhost")
        || host_only.parse::<std::net::IpAddr>().is_ok();

    if is_local_or_ip {
        let candidate = format!("http://{s}");
        let parsed = url::Url::parse(&candidate).ok()?;
        return Some(parsed.to_string());
    }

    if !host_only.contains('.')
        || host_only.starts_with('.')
        || host_only.ends_with('.')
        || host_only.contains("..")
        || !host_only
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return None;
    }

    let tld = host_only.rsplit('.').next()?.to_ascii_lowercase();
    if tld.len() < 2 || tld.len() > 24 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }

    let has_path = s.contains('/');
    let starts_www = host_only.to_ascii_lowercase().starts_with("www.");
    let common_tld = matches!(
        tld.as_str(),
        "com" | "org" | "net" | "io" | "dev" | "app" | "ai" | "co" | "id" | "edu" | "gov"
            | "me" | "tv" | "gg" | "xyz" | "info" | "biz" | "uk" | "us" | "de" | "jp" | "sg"
            | "my" | "au" | "ca" | "fr" | "nl" | "in" | "site" | "online" | "tech" | "cloud"
            | "pro" | "live" | "news" | "store" | "shop" | "blog" | "wiki" | "page" | "link"
            | "to" | "be" | "ly" | "gl" | "sh" | "so" | "fm" | "cc" | "vc" | "eu" | "kr"
            | "cn" | "tw" | "hk" | "th" | "vn" | "ph"
    );
    if !starts_www && !has_path && !common_tld {
        return None;
    }

    let candidate = format!("https://{s}");
    let parsed = url::Url::parse(&candidate).ok()?;
    if parsed.host_str().is_some_and(|h| !h.is_empty()) {
        Some(parsed.to_string())
    } else {
        None
    }
}

fn is_builtin_open_link_in_new_window_item(name: &str, label: &str) -> bool {
    let clean_name = name.trim();
    if clean_name.eq_ignore_ascii_case("openLinkInNewWindow") {
        return true;
    }
    let clean_label: String = label
        .trim()
        .chars()
        .filter(|&c| c != '&')
        .collect::<String>()
        .to_ascii_lowercase();
    clean_label == "open link in new window"
}

/// Returns true for non-web OS external protocol URIs (e.g. `magnet:`, `mailto:`, `tel:`,
/// `steam:`, `tg:`, `discord:`) that should be handed to the OS handler rather than opened as a tab.
pub fn is_external_protocol_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    let Some((scheme, _rest)) = trimmed.split_once(':') else {
        return false;
    };
    if scheme.is_empty() {
        return false;
    }
    let bytes = scheme.as_bytes();
    if !bytes[0].is_ascii_alphabetic()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let lower = scheme.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "http"
            | "https"
            | "file"
            | "about"
            | "blob"
            | "data"
            | "javascript"
            | "chrome-extension"
            | "extension"
            | "rust"
            | "flow"
            | "chrome"
            | "edge"
            | "view-source"
    )
}

/// Returns true for unambiguous binary/archive/installer/document download URLs or explicit
/// attachment disposition queries so adblock never injects a synthetic 0-byte 200/204 body.
pub fn is_likely_file_download_url(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    if lower.contains("content-disposition=attachment")
        || lower.contains("response-content-disposition=attachment")
        || lower.contains("rscd=attachment")
    {
        return true;
    }
    let no_frag = lower.split('#').next().unwrap_or(&lower);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let last_seg = no_query.rsplit('/').next().unwrap_or("");
    if !last_seg.contains('.') {
        return false;
    }
    const DOWNLOAD_EXTS: &[&str] = &[
        ".zip", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".zst", ".7z", ".rar", ".exe", ".msi",
        ".msix", ".dmg", ".pkg", ".iso", ".img", ".apk", ".xapk", ".ipa", ".deb", ".rpm",
        ".appimage", ".pdf", ".epub", ".bin", ".whl", ".jar", ".war", ".torrent", ".docx",
        ".xlsx", ".pptx", ".odt", ".ods", ".csv", ".tsv", ".psd", ".fig", ".sketch",
    ];
    DOWNLOAD_EXTS.iter().any(|ext| last_seg.ends_with(ext))
}

fn reserved_download_paths() -> &'static Mutex<HashSet<String>> {
    static RESERVED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    RESERVED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn normalize_reserved_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

fn crdownload_exists(path: &Path) -> bool {
    let mut s = path.as_os_str().to_os_string();
    s.push(".crdownload");
    PathBuf::from(s).exists()
}

pub(crate) fn release_reserved_download_path(path: &str) {
    if let Ok(mut guard) = reserved_download_paths().lock() {
        guard.remove(&path.to_ascii_lowercase());
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_webview2_download_listeners(
    download_id: u64,
    tab_id: u64,
    op: ICoreWebView2DownloadOperation,
    uri: String,
    final_filename: String,
    reserved_path_str: String,
    initial_total: Option<u64>,
    tx: Sender<BrowserEvent>,
) {
    register_download_op(download_id, op.clone());
    let last_progress_emit: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

    unsafe {
        let tx_bytes = tx.clone();
        let last_emit_bytes = last_progress_emit.clone();
        let mut bytes_token = 0i64;
        let _ = op.add_BytesReceivedChanged(
            &BytesReceivedChangedEventHandler::create(Box::new(move |download_op, _| {
                let Some(download_op) = download_op else {
                    return Ok(());
                };
                let (bytes_received, total_bytes, estimated_end_time, can_resume) =
                    read_download_metrics(&download_op);
                let reached_end = total_bytes.is_some_and(|tot| tot > 0 && bytes_received >= tot);
                let should_emit = if let Ok(mut guard) = last_emit_bytes.lock() {
                    let due = guard.is_none_or(|prev| prev.elapsed() >= Duration::from_millis(100));
                    if due || reached_end {
                        *guard = Some(Instant::now());
                        true
                    } else {
                        false
                    }
                } else {
                    true
                };
                if should_emit {
                    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                    let _ = download_op.State(&mut state);
                    let paused = is_download_paused(&download_op, state);
                    let _ = tx_bytes.send(BrowserEvent::DownloadProgress {
                        download_id,
                        tab_id,
                        bytes_received,
                        total_bytes,
                        estimated_end_time,
                        can_resume,
                        paused,
                    });
                }
                Ok(())
            })),
            &mut bytes_token,
        );

        let tx_eta = tx.clone();
        let last_emit_eta = last_progress_emit.clone();
        let mut eta_token = 0i64;
        let _ = op.add_EstimatedEndTimeChanged(
            &EstimatedEndTimeChangedEventHandler::create(Box::new(move |download_op, _| {
                let Some(download_op) = download_op else {
                    return Ok(());
                };
                let should_emit = if let Ok(mut guard) = last_emit_eta.lock() {
                    let due = guard.is_none_or(|prev| prev.elapsed() >= Duration::from_millis(200));
                    if due {
                        *guard = Some(Instant::now());
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if should_emit {
                    let (bytes_received, total_bytes, estimated_end_time, can_resume) =
                        read_download_metrics(&download_op);
                    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                    let _ = download_op.State(&mut state);
                    let paused = is_download_paused(&download_op, state);
                    let _ = tx_eta.send(BrowserEvent::DownloadProgress {
                        download_id,
                        tab_id,
                        bytes_received,
                        total_bytes,
                        estimated_end_time,
                        can_resume,
                        paused,
                    });
                }
                Ok(())
            })),
            &mut eta_token,
        );

        let tx_done = tx.clone();
        let reserved_for_done = reserved_path_str.clone();
        let mut state_token = 0i64;
        let _ = op.add_StateChanged(
            &StateChangedEventHandler::create(Box::new(move |download_op, _| {
                let Some(download_op) = download_op else {
                    return Ok(());
                };
                let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                download_op.State(&mut state)?;
                let (bytes_received, total_bytes, estimated_end_time, can_resume) =
                    read_download_metrics(&download_op);

                if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                    let _ = tx_done.send(BrowserEvent::DownloadProgress {
                        download_id,
                        tab_id,
                        bytes_received,
                        total_bytes,
                        estimated_end_time,
                        can_resume,
                        paused: false,
                    });
                    return Ok(());
                }

                if is_download_paused(&download_op, state) {
                    let _ = tx_done.send(BrowserEvent::DownloadProgress {
                        download_id,
                        tab_id,
                        bytes_received,
                        total_bytes,
                        estimated_end_time,
                        can_resume,
                        paused: true,
                    });
                    return Ok(());
                }

                unregister_download_op(download_id);
                release_reserved_download_path(&reserved_for_done);
                let done_uri = {
                    let mut pwstr = PWSTR::null();
                    if download_op.Uri(&mut pwstr).is_ok() {
                        take_pwstr(pwstr)
                    } else {
                        String::new()
                    }
                };
                let mut success = state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
                let done_path = if success {
                    let mut pwstr = PWSTR::null();
                    let from_op = if download_op.ResultFilePath(&mut pwstr).is_ok() {
                        let s = take_pwstr(pwstr);
                        (!s.trim().is_empty()).then_some(s)
                    } else {
                        None
                    };
                    from_op.or_else(|| Some(reserved_for_done.clone()))
                } else {
                    None
                };
                let mut final_bytes = bytes_received;
                let mut empty_error: Option<String> = None;
                if success {
                    if let Some(ref p) = done_path {
                        match std::fs::metadata(p) {
                            Ok(meta) => {
                                let disk_len = meta.len();
                                final_bytes = final_bytes.max(disk_len);
                                if disk_len == 0 {
                                    success = false;
                                    empty_error =
                                        Some("Downloaded file is empty (0 B)".to_string());
                                }
                            }
                            Err(_) => {
                                success = false;
                                empty_error = Some("Downloaded file missing on disk".to_string());
                            }
                        }
                    }
                }
                let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                let has_reason = !success
                    && empty_error.is_none()
                    && download_op.InterruptReason(&mut reason).is_ok();
                let canceled = has_reason
                    && matches!(
                        reason,
                        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED
                            | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN
                    );
                let error_reason = if success {
                    None
                } else if let Some(empty_msg) = empty_error {
                    Some(empty_msg)
                } else if has_reason {
                    Some(format_download_interrupt_reason(reason))
                } else {
                    Some("Download interrupted".to_string())
                };
                let _ = tx_done.send(BrowserEvent::DownloadCompleted {
                    download_id,
                    tab_id,
                    url: done_uri,
                    path: done_path,
                    bytes_received: final_bytes,
                    total_bytes,
                    success,
                    canceled,
                    error_reason,
                });
                Ok(())
            })),
            &mut state_token,
        );
    }

    let _ = tx.send(BrowserEvent::DownloadStarted {
        download_id,
        tab_id,
        url: uri,
        filename: final_filename,
        path: reserved_path_str,
        total_bytes: initial_total,
        accelerated_streams: None,
    });
}

fn reserve_unique_download_path(
    dl_dir: &Path,
    suggested: &Path,
    uri: &str,
) -> (String, PathBuf) {
    let mut guard = reserved_download_paths()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (name, path) = resolve_unique_download_path_inner(dl_dir, suggested, uri, &guard);
    guard.insert(normalize_reserved_key(&path));
    (name, path)
}

fn percent_decode_filename_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn split_download_stem_and_ext(filename: &str) -> (&str, &str) {
    let lower = filename.to_ascii_lowercase();
    for compound in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz4"] {
        if lower.ends_with(compound) && filename.len() > compound.len() {
            let split_at = filename.len() - compound.len();
            return (&filename[..split_at], &filename[split_at..]);
        }
    }
    if let Some(dot) = filename.rfind('.') {
        if dot > 0 && dot + 1 < filename.len() {
            return (&filename[..dot], &filename[dot..]);
        }
    }
    (filename, "")
}

fn strip_trailing_copy_counter(stem: &str) -> &str {
    let trimmed = stem.trim_end();
    if let Some(without_close) = trimmed.strip_suffix(')') {
        if let Some(open_idx) = without_close.rfind(" (") {
            let num_part = &without_close[open_idx + 2..];
            if !num_part.is_empty() && num_part.bytes().all(|b| b.is_ascii_digit()) {
                let base = without_close[..open_idx].trim_end();
                if !base.is_empty() {
                    return base;
                }
            }
        }
    }
    trimmed
}

/// Resolves a safe, non-colliding download destination inside `dl_dir`, preserving the suggested
/// filename from WebView2 (or deriving one from the URI path), preserving compound extensions like
/// `.tar.gz`, avoiding in-flight `.crdownload`/reserved collisions, and appending ` (1)`, ` (2)`, etc.
#[cfg(test)]
pub fn resolve_unique_download_path(
    dl_dir: &Path,
    suggested: &Path,
    uri: &str,
) -> (String, PathBuf) {
    let empty = HashSet::new();
    resolve_unique_download_path_inner(dl_dir, suggested, uri, &empty)
}

fn resolve_unique_download_path_inner(
    dl_dir: &Path,
    suggested: &Path,
    uri: &str,
    reserved: &HashSet<String>,
) -> (String, PathBuf) {
    let raw_name = suggested
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let no_frag = uri.split('#').next().unwrap_or(uri);
            let no_query = no_frag.split('?').next().unwrap_or(no_frag);
            let seg = no_query.rsplit('/').next().unwrap_or("").trim();
            if !seg.is_empty() && !seg.contains(':') {
                Some(percent_decode_filename_component(seg))
            } else {
                None
            }
        })
        .unwrap_or_else(|| "download.bin".to_string());

    let sanitized: String = raw_name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean_name = sanitized.trim().trim_end_matches('.').trim();
    let base_name = if clean_name.is_empty() {
        "download.bin".to_string()
    } else {
        clean_name.to_string()
    };

    let is_taken = |p: &Path| {
        p.exists()
            || crdownload_exists(p)
            || reserved.contains(&normalize_reserved_key(p))
    };

    let candidate = dl_dir.join(&base_name);
    if !is_taken(&candidate) {
        return (base_name, candidate);
    }

    let (raw_stem, ext) = split_download_stem_and_ext(&base_name);
    let stem = strip_trailing_copy_counter(raw_stem);
    let stem = if stem.is_empty() { "download" } else { stem };

    for idx in 1..=9999u32 {
        let numbered = format!("{stem} ({idx}){ext}");
        let next = dl_dir.join(&numbered);
        if !is_taken(&next) {
            return (numbered, next);
        }
    }

    let stamp = chrono::Utc::now().timestamp();
    let fallback = format!("{stem}_{stamp}{ext}");
    let fallback_path = dl_dir.join(&fallback);
    (fallback, fallback_path)
}

fn clean_windows_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Opens a downloaded file directly via Win32 `ShellExecuteW` (avoiding PowerShell quoting bugs
/// on filenames containing parentheses, spaces, brackets, or Unicode characters).
pub fn shell_open_file(path: &Path) -> Result<(), String> {
    let cleaned = clean_windows_path(path);
    if !cleaned.exists() {
        let name = cleaned
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("File");
        return Err(format!("File not found: {name}"));
    }
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let file_hs = HSTRING::from(cleaned.as_os_str());
        let parent_hs = cleaned
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| HSTRING::from(p.as_os_str()));
        let res = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &file_hs,
                None,
                parent_hs.as_ref().map(|h| windows::core::PCWSTR(h.as_ptr())).unwrap_or(windows::core::PCWSTR::null()),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) > 32 {
            Ok(())
        } else {
            Err(format!(
                "Could not open file (ShellExecute code {})",
                res.0 as isize
            ))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        open::that(&cleaned).map_err(|e| e.to_string())
    }
}

/// Reveals a downloaded file in Windows Explorer with that exact file highlighted/selected via
/// `SHOpenFolderAndSelectItems(parent_pidl, &[child_rel_pidl], 0)`.
///
/// Using an explicit `(parent_pidl, &[child_rel_pidl])` pair (`cidl = 1`) instead of `cidl = 0`
/// is critical on Windows because `.zip` files carry `SFGAO_FOLDER` (`zipfldr.dll`) and passing
/// `cidl = 0` causes Explorer to open *inside* the `.zip` archive (or open the parent of
/// `Downloads` when revealing a directory) rather than opening the containing folder with the
/// file selected.
///
/// When `path` is itself a directory (such as the Downloads folder button) or when the file no
/// longer exists on disk, this opens the target/parent/fallback directory directly in Explorer.
pub fn shell_reveal_in_folder(path: &Path, fallback_dir: &Path) -> Result<(), String> {
    let cleaned = clean_windows_path(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::Foundation::S_OK;
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
        };
        use windows::Win32::UI::Shell::{
            ILClone, ILCreateFromPathW, ILFindLastID, ILFree, ILRemoveLastID,
            SHOpenFolderAndSelectItems, ShellExecuteW,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        if cleaned.is_file() {
            let file_hs = HSTRING::from(cleaned.as_os_str());
            let mut revealed = false;
            unsafe {
                let co_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let item_pidl = ILCreateFromPathW(&file_hs);
                if !item_pidl.is_null() {
                    let parent_pidl = ILClone(item_pidl);
                    let child_rel = ILFindLastID(item_pidl);
                    if !parent_pidl.is_null()
                        && !child_rel.is_null()
                        && ILRemoveLastID(Some(parent_pidl)).as_bool()
                    {
                        let items = [child_rel as *const _];
                        revealed =
                            SHOpenFolderAndSelectItems(parent_pidl, Some(&items), 0).is_ok();
                    }
                    if !parent_pidl.is_null() {
                        ILFree(Some(parent_pidl));
                    }
                    ILFree(Some(item_pidl));
                }
                if co_hr == S_OK {
                    CoUninitialize();
                }
            }
            if revealed {
                return Ok(());
            }
            // Fallback to `explorer.exe /select,"<path>"` if Shell32 COM returned an error.
            let select_arg = format!("/select,\"{}\"", cleaned.display());
            if std::process::Command::new("explorer.exe")
                .raw_arg(&select_arg)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }

        let target_dir = if cleaned.is_dir() && cleaned.exists() {
            cleaned
        } else if let Some(parent) = cleaned.parent().filter(|p| p.exists()) {
            parent.to_path_buf()
        } else {
            let _ = std::fs::create_dir_all(fallback_dir);
            clean_windows_path(fallback_dir)
        };
        let dir_hs = HSTRING::from(target_dir.as_os_str());
        let res = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &dir_hs,
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) > 32 {
            Ok(())
        } else {
            Err(format!(
                "Could not open folder (ShellExecute code {})",
                res.0 as isize
            ))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let dir = if cleaned.is_dir() {
            cleaned.as_path()
        } else {
            cleaned.parent().unwrap_or(fallback_dir)
        };
        open::that(dir).map_err(|e| e.to_string())
    }
}

unsafe fn read_download_metrics(
    op: &ICoreWebView2DownloadOperation,
) -> (u64, Option<u64>, Option<String>, bool) {
    let mut bytes_received = 0i64;
    let _ = unsafe { op.BytesReceived(&mut bytes_received) };
    let mut total_bytes = 0i64;
    let _ = unsafe { op.TotalBytesToReceive(&mut total_bytes) };
    let estimated_end_time = {
        let mut pwstr = PWSTR::null();
        if unsafe { op.EstimatedEndTime(&mut pwstr) }.is_ok() {
            let s = take_pwstr(pwstr);
            (!s.trim().is_empty()).then_some(s)
        } else {
            None
        }
    };
    let mut can_resume_raw = BOOL(0);
    let can_resume =
        unsafe { op.CanResume(&mut can_resume_raw) }.is_ok() && can_resume_raw.as_bool();
    (
        bytes_received.max(0) as u64,
        (total_bytes > 0).then_some(total_bytes as u64),
        estimated_end_time,
        can_resume,
    )
}

unsafe fn is_download_paused(
    op: &ICoreWebView2DownloadOperation,
    state: COREWEBVIEW2_DOWNLOAD_STATE,
) -> bool {
    if state != COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
        return false;
    }
    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
    unsafe { op.InterruptReason(&mut reason) }.is_ok()
        && reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED
}

fn format_download_interrupt_reason(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> String {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED => "Cancelled".to_string(),
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => {
            "File access denied".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "Insufficient disk space".to_string(),
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => {
            "Filename too long".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE => "File too large".to_string(),
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY => {
            "Blocked by security check".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED => {
            "Network error".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "Connection timed out".to_string(),
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN => {
            "Server unreachable".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => {
            "Server forbidden (403)".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED => {
            "Unauthorized (401)".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNEXPECTED_RESPONSE => {
            "Server error".to_string()
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => {
            "TLS certificate error".to_string()
        }
        _ => "Download interrupted".to_string(),
    }
}

fn short_url_label(url: &str, max_chars: usize) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/');
    let mut chars = stripped.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_cdp_auto_dark_params, build_cdp_default_bg_params, build_cdp_emulated_media_params,
        build_content_theme_js, extract_selected_url, is_builtin_open_link_in_new_window_item,
        is_external_protocol_uri, is_likely_file_download_url, release_reserved_download_path,
        reserve_unique_download_path, resolve_unique_download_path, short_url_label,
    };

    #[test]
    fn extract_selected_url_accepts_valid_urls_and_rejects_prose() {
        assert_eq!(
            extract_selected_url("  https://www.youtube.com/watch?v=abc123  ").as_deref(),
            Some("https://www.youtube.com/watch?v=abc123")
        );
        assert_eq!(
            extract_selected_url("(github.com/rust-lang/rust).").as_deref(),
            Some("https://github.com/rust-lang/rust")
        );
        assert_eq!(
            extract_selected_url("n8n.io").as_deref(),
            Some("https://n8n.io/")
        );
        assert_eq!(
            extract_selected_url("localhost:5678/api").as_deref(),
            Some("http://localhost:5678/api")
        );
        assert_eq!(
            extract_selected_url("127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080/")
        );

        // Must reject prose, filenames, emails, decimals, and non-http schemes
        assert_eq!(extract_selected_url("hello world"), None);
        assert_eq!(extract_selected_url("main.rs"), None);
        assert_eq!(extract_selected_url("v1.2.3"), None);
        assert_eq!(extract_selected_url("user@example.com"), None);
        assert_eq!(extract_selected_url("javascript:alert(1)"), None);
        assert_eq!(extract_selected_url("mailto:hi@example.com"), None);

        assert_eq!(
            short_url_label("https://github.com/rust-lang/rust/", 20),
            "github.com/rust-lang…"
        );
    }

    #[test]
    fn cdp_and_script_theme_payloads_match_dark_and_light_modes() {
        assert!(build_cdp_emulated_media_params(true).contains("\"dark\""));
        assert!(build_cdp_emulated_media_params(false).contains("\"light\""));
        assert_eq!(build_cdp_auto_dark_params(true), r#"{"enabled":true}"#);
        assert_eq!(build_cdp_auto_dark_params(false), r#"{"enabled":false}"#);
        assert!(build_cdp_default_bg_params(true).contains(r#""r":14,"g":9,"b":24"#));
        assert!(build_cdp_default_bg_params(false).contains(r#""r":247,"g":247,"b":250"#));

        let dark_js = build_content_theme_js(true);
        assert!(dark_js.contains("scheme = 'dark'"));
        assert!(dark_js.contains("#0E0918"));

        let light_js = build_content_theme_js(false);
        assert!(light_js.contains("scheme = 'light'"));
        assert!(light_js.contains("#F7F7FA"));
    }

    #[test]
    fn detects_builtin_open_link_in_new_window_menu_item() {
        assert!(is_builtin_open_link_in_new_window_item(
            "openLinkInNewWindow",
            "Open link in new window"
        ));
        assert!(is_builtin_open_link_in_new_window_item(
            "openlinkinnewwindow",
            "Buka tautan di jendela baru"
        ));
        assert!(is_builtin_open_link_in_new_window_item(
            "",
            "Open link in new &window"
        ));
        assert!(!is_builtin_open_link_in_new_window_item(
            "copyLinkLocation",
            "Copy link"
        ));
        assert!(!is_builtin_open_link_in_new_window_item(
            "saveLinkAs",
            "Save link as"
        ));
    }

    #[test]
    fn external_protocol_uri_detects_magnet_and_ignores_web_schemes() {
        assert!(is_external_protocol_uri("magnet:?xt=urn:btih:0123456789abcdef"));
        assert!(is_external_protocol_uri("mailto:hello@example.com"));
        assert!(is_external_protocol_uri("tg://resolve?domain=rust"));
        assert!(is_external_protocol_uri("steam://run/570"));

        assert!(!is_external_protocol_uri("https://example.com/file.zip"));
        assert!(!is_external_protocol_uri("http://127.0.0.1:8080/dl"));
        assert!(!is_external_protocol_uri("blob:https://example.com/uuid-123"));
        assert!(!is_external_protocol_uri("data:text/plain;base64,SGVsbG8="));
        assert!(!is_external_protocol_uri("about:blank"));
        assert!(!is_external_protocol_uri("file:///C:/Users/test/a.pdf"));
        assert!(!is_external_protocol_uri("chrome-extension://abc/popup.html"));
        assert!(!is_external_protocol_uri("javascript:void(0)"));
        assert!(!is_external_protocol_uri(""));
    }

    #[test]
    fn unique_download_path_sanitizes_and_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!(
            "rustbrowser_dl_path_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (name1, path1) = resolve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\report.pdf"),
            "https://cdn.example.com/dl/1",
        );
        assert_eq!(name1, "report.pdf");
        assert_eq!(path1, dir.join("report.pdf"));

        std::fs::write(&path1, b"first").unwrap();
        let (name2, path2) = resolve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\report.pdf"),
            "https://cdn.example.com/dl/1",
        );
        assert_eq!(name2, "report (1).pdf");
        assert_eq!(path2, dir.join("report (1).pdf"));

        let (name3, path3) = resolve_unique_download_path(
            &dir,
            std::path::Path::new(""),
            "https://cdn.example.com/files/archive.zip?token=abc",
        );
        assert_eq!(name3, "archive.zip");
        assert_eq!(path3, dir.join("archive.zip"));

        let (name4, _) = resolve_unique_download_path(
            &dir,
            std::path::Path::new("bad:name*?.txt"),
            "https://cdn.example.com/",
        );
        assert!(!name4.contains(':') && !name4.contains('*') && !name4.contains('?'));

        // Compound extensions (.tar.gz) keep `.tar.gz` intact when incrementing copy number
        let tgz = dir.join("WacOS-build-60.tar.gz");
        std::fs::write(&tgz, b"tar").unwrap();
        let (name5, path5) = resolve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\WacOS-build-60.tar.gz"),
            "https://codeload.github.com/u/r/tar.gz/v1",
        );
        assert_eq!(name5, "WacOS-build-60 (1).tar.gz");
        assert_eq!(path5, dir.join("WacOS-build-60 (1).tar.gz"));

        // Existing ` (1)` increments cleanly to ` (2)` rather than ` (1) (1)`
        std::fs::write(&path2, b"second").unwrap();
        let (name6, _) = resolve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\report (1).pdf"),
            "https://cdn.example.com/dl/1",
        );
        assert_eq!(name6, "report (2).pdf");

        // Concurrent in-flight reservation avoids duplicate paths before files finish writing
        let (r1, p1) = reserve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\concurrent.zip"),
            "https://cdn.example.com/concurrent.zip",
        );
        let (r2, p2) = reserve_unique_download_path(
            &dir,
            std::path::Path::new("C:\\Downloads\\concurrent.zip"),
            "https://cdn.example.com/concurrent.zip",
        );
        assert_eq!(r1, "concurrent.zip");
        assert_eq!(r2, "concurrent (1).zip");
        release_reserved_download_path(&p1.display().to_string());
        release_reserved_download_path(&p2.display().to_string());

        // Percent-decoded fallback filename
        let (name7, _) = resolve_unique_download_path(
            &dir,
            std::path::Path::new(""),
            "https://cdn.example.com/files/My%20Archive%20%281%29.zip?sig=xyz",
        );
        assert_eq!(name7, "My Archive (1).zip");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn likely_file_download_url_detects_archives_and_attachments_not_scripts() {
        assert!(is_likely_file_download_url(
            "https://codeload.github.com/renzyxx/WacOS/tar.gz/refs/tags/build-60.tar.gz"
        ));
        assert!(is_likely_file_download_url(
            "https://release-assets.githubusercontent.com/asset/123?rscd=attachment%3B+filename%3DWacOS-Rust.zip"
        ));
        assert!(is_likely_file_download_url(
            "https://cdn.example.com/releases/app-setup.exe?token=1"
        ));
        assert!(!is_likely_file_download_url(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"
        ));
        assert!(!is_likely_file_download_url(
            "https://example.com/tracking/pixel?event=click"
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn zip_file_pidl_splits_into_parent_folder_and_child_item() {
        use windows::Win32::UI::Shell::{ILClone, ILCreateFromPathW, ILFindLastID, ILFree, ILRemoveLastID};
        use windows::core::HSTRING;

        let dir = std::env::temp_dir().join(format!(
            "rustbrowser_pidl_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("WacOS-Rust (3).zip");
        std::fs::write(&zip_path, b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0").unwrap();

        let file_hs = HSTRING::from(zip_path.as_os_str());
        unsafe {
            let item_pidl = ILCreateFromPathW(&file_hs);
            assert!(!item_pidl.is_null(), "ILCreateFromPathW must resolve zip file");
            let parent_pidl = ILClone(item_pidl);
            let child_rel = ILFindLastID(item_pidl);
            assert!(!parent_pidl.is_null());
            assert!(!child_rel.is_null());
            assert!(
                ILRemoveLastID(Some(parent_pidl)).as_bool(),
                "ILRemoveLastID must peel child segment off zip path"
            );
            ILFree(Some(parent_pidl));
            ILFree(Some(item_pidl));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
