#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod builtin_filters;
mod canvas;
mod download_accel;
mod drive_sync;
mod extensions;
mod shields;
mod storage;
mod text_input;
mod theme;
mod webview_bridge;

use gpui::{App, Application};
use theme::EmbeddedAssets;

pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn main() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // CRITICAL on Windows when hosting Win32 child HWNDs (WebView2) inside GPUI:
        // GPUI's DirectComposition target uses `topmost = true` + `WS_EX_NOREDIRECTIONBITMAP`,
        // which would render GPUI above child HWNDs and hide WebView2. Disabling DirectComposition
        // keeps full DirectX 11 hardware rendering + DirectWrite text while allowing WebView2 child
        // HWNDs to composite cleanly above the GPUI surface (paired with WS_CLIPCHILDREN).
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
        // Layer 1 Chromium built-in parallel downloading for non-intercepted fallback downloads.
        let existing_args = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        if !existing_args.contains("ParallelDownloading") {
            let next_args = if existing_args.trim().is_empty() {
                "--enable-features=ParallelDownloading".to_string()
            } else {
                format!("{existing_args} --enable-features=ParallelDownloading")
            };
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", next_args);
        }
    }

    Application::new()
        .with_assets(EmbeddedAssets)
        .run(|cx: &mut App| {
            text_input::bind_text_input_keys(cx);
            app::bind_browser_keys(cx);

            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            app::open_browser_window(None, None, false, cx);
        });
}

#[cfg(test)]
mod tests {
    use super::APP_ICON_PNG;

    #[test]
    fn embedded_app_icon_decodes_valid_rgba() {
        let img = image::load_from_memory_with_format(APP_ICON_PNG, image::ImageFormat::Png)
            .expect("embedded icon PNG should decode")
            .to_rgba8();
        assert_eq!(img.width(), 512);
        assert_eq!(img.height(), 512);
        assert_eq!(img.as_raw().len(), 512 * 512 * 4);
    }
}
