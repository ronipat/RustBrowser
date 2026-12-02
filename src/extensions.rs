//! Chrome / Edge WebExtensions (MV3) manager:
//! - Materializes built-in unpacked MV3 extensions into `<data_dir>/extensions/`
//! - Parses `manifest.json` metadata
//! - Installs unpacked folders or extracts `.crx` (CRX2/CRX3) & `.zip` packages cleanly
//! - Calls WebView2 `ICoreWebView2Profile7` to load, enable/disable, and remove extensions

use flate2::read::DeflateDecoder;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    take_pwstr,
};
use windows::core::{BOOL, HSTRING, Interface, PWSTR};

fn deserialize_string_vec_lossy<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Vec<serde_json::Value>>::deserialize(deserializer)?;
    Ok(opt
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionActionManifest {
    #[serde(default)]
    pub default_popup: Option<String>,
    #[serde(default)]
    pub default_title: Option<String>,
    #[serde(default)]
    pub default_icon: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtensionOptionsUi {
    #[serde(default)]
    pub page: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionManifest {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_locale: String,
    #[serde(default = "default_mv")]
    pub manifest_version: u32,
    #[serde(default, deserialize_with = "deserialize_string_vec_lossy")]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub action: Option<ExtensionActionManifest>,
    #[serde(default)]
    pub browser_action: Option<ExtensionActionManifest>,
    #[serde(default)]
    pub options_page: Option<String>,
    #[serde(default)]
    pub options_ui: Option<ExtensionOptionsUi>,
    #[serde(default)]
    pub icons: Option<HashMap<String, String>>,
}

impl ExtensionManifest {
    pub fn popup_path(&self) -> Option<&str> {
        let raw = self
            .action
            .as_ref()
            .and_then(|a| a.default_popup.as_deref())
            .or_else(|| {
                self.browser_action
                    .as_ref()
                    .and_then(|a| a.default_popup.as_deref())
            })?;
        let clean = raw.trim().trim_start_matches('/');
        if clean.is_empty() { None } else { Some(clean) }
    }

    pub fn options_path(&self) -> Option<&str> {
        let raw = self
            .options_page
            .as_deref()
            .or_else(|| self.options_ui.as_ref().and_then(|o| o.page.as_deref()))?;
        let clean = raw.trim().trim_start_matches('/');
        if clean.is_empty() { None } else { Some(clean) }
    }

    pub fn best_icon_rel_path(&self) -> Option<String> {
        fn pick_from_value(v: &serde_json::Value) -> Option<String> {
            match v {
                serde_json::Value::String(s) if !s.trim().is_empty() => {
                    Some(s.trim().trim_start_matches('/').to_string())
                }
                serde_json::Value::Object(map) => {
                    for pref in ["48", "32", "64", "128", "16"] {
                        if let Some(s) = map.get(pref).and_then(|x| x.as_str()) {
                            let clean = s.trim().trim_start_matches('/');
                            if !clean.is_empty() {
                                return Some(clean.to_string());
                            }
                        }
                    }
                    map.values()
                        .filter_map(|x| x.as_str())
                        .map(|s| s.trim().trim_start_matches('/'))
                        .find(|s| !s.is_empty())
                        .map(str::to_string)
                }
                _ => None,
            }
        }

        if let Some(icons) = &self.icons {
            for pref in ["48", "32", "64", "128", "16"] {
                if let Some(s) = icons.get(pref) {
                    let clean = s.trim().trim_start_matches('/');
                    if !clean.is_empty() {
                        return Some(clean.to_string());
                    }
                }
            }
            if let Some(any) = icons
                .values()
                .map(|s| s.trim().trim_start_matches('/'))
                .find(|s| !s.is_empty())
            {
                return Some(any.to_string());
            }
        }

        if let Some(v) = self.action.as_ref().and_then(|a| a.default_icon.as_ref()) {
            if let Some(p) = pick_from_value(v) {
                return Some(p);
            }
        }
        if let Some(v) = self
            .browser_action
            .as_ref()
            .and_then(|a| a.default_icon.as_ref())
        {
            if let Some(p) = pick_from_value(v) {
                return Some(p);
            }
        }
        None
    }
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_mv() -> u32 {
    3
}

#[derive(Debug, Clone)]
pub struct InstalledExtension {
    pub folder_name: String,
    pub path: PathBuf,
    pub webview2_id: Option<String>,
    pub manifest: ExtensionManifest,
    pub enabled: bool,
    pub is_builtin: bool,
}

impl InstalledExtension {
    pub fn popup_url(&self, active_host: Option<&str>) -> Option<String> {
        let id = self.webview2_id.as_deref()?;
        let rel = self.manifest.popup_path()?;
        let mut url = format!("chrome-extension://{id}/{rel}");
        if let Some(host) = active_host {
            let trimmed = host.trim();
            if !trimmed.is_empty() {
                let sep = if url.contains('?') { '&' } else { '?' };
                url.push_str(&format!("{sep}host={trimmed}"));
            }
        }
        Some(url)
    }

    pub fn options_url(&self) -> Option<String> {
        let id = self.webview2_id.as_deref()?;
        let rel = self.manifest.options_path()?;
        Some(format!("chrome-extension://{id}/{rel}"))
    }
}

#[derive(Clone)]
pub struct ExtensionManager {
    data_dir: PathBuf,
    extensions_dir: PathBuf,
}

impl ExtensionManager {
    pub fn new(data_dir: &Path) -> Result<Self, String> {
        let extensions_dir = data_dir.join("extensions");
        fs::create_dir_all(&extensions_dir)
            .map_err(|e| format!("Failed creating extensions dir: {e}"))?;

        // WebView2's loader iterates every entry in `extensions_dir`; ensure no stray files exist.
        if let Ok(entries) = fs::read_dir(&extensions_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = fs::remove_file(&p);
                }
            }
        }

        let mgr = Self {
            data_dir: data_dir.to_path_buf(),
            extensions_dir,
        };
        mgr.materialize_builtins()?;
        Ok(mgr)
    }

    pub fn extensions_dir(&self) -> &Path {
        &self.extensions_dir
    }

    fn materialize_builtins(&self) -> Result<(), String> {
        // 1. n8n Force Dark Canvas MV3 Extension
        let dark_dir = self.extensions_dir.join("n8n-force-dark");
        if !dark_dir.join("manifest.json").exists() {
            fs::create_dir_all(&dark_dir).map_err(|e| e.to_string())?;
            fs::write(
                dark_dir.join("manifest.json"),
                r#"{
  "manifest_version": 3,
  "name": "n8n Force Dark Canvas",
  "version": "1.0.0",
  "description": "Applies an n8n midnight dark palette (#0E0918) to glaring white websites when toggled with Alt+Shift+D.",
  "permissions": [],
  "content_scripts": [
    {
      "matches": ["<all_urls>"],
      "js": ["content.js"],
      "run_at": "document_end"
    }
  ]
}"#,
            )
            .map_err(|e| e.to_string())?;
            fs::write(
                dark_dir.join("content.js"),
                r#"(function(){
  const KEY = '__nodeflow_force_dark';
  function apply(on) {
    let style = document.getElementById(KEY);
    if (on) {
      if (!style) {
        style = document.createElement('style');
        style.id = KEY;
        style.textContent = 'html { filter: invert(0.92) hue-rotate(180deg) !important; background: #0E0918 !important; } img, video, picture, canvas, svg { filter: invert(1) hue-rotate(180deg) !important; }';
        (document.head || document.documentElement).appendChild(style);
      }
    } else if (style) {
      style.remove();
    }
  }
  window.addEventListener('keydown', (e) => {
    if (e.altKey && e.shiftKey && e.code === 'KeyD') {
      const next = !document.getElementById(KEY);
      apply(next);
    }
  });
})();"#,
            )
            .map_err(|e| e.to_string())?;
        }

        // 2. n8n Page Automator MV3 Extension
        let auto_dir = self.extensions_dir.join("n8n-page-automator");
        if !auto_dir.join("manifest.json").exists() {
            fs::create_dir_all(&auto_dir).map_err(|e| e.to_string())?;
            fs::write(
                auto_dir.join("manifest.json"),
                r#"{
  "manifest_version": 3,
  "name": "n8n Page Automator",
  "version": "1.0.0",
  "description": "Press Alt+Shift+N on any webpage to inspect headings, links, and JSON-LD workflow data.",
  "permissions": [],
  "content_scripts": [
    {
      "matches": ["<all_urls>"],
      "js": ["content.js"],
      "run_at": "document_idle"
    }
  ]
}"#,
            )
            .map_err(|e| e.to_string())?;
            fs::write(
                auto_dir.join("content.js"),
                r#"(function(){
  window.addEventListener('keydown', (e) => {
    if (e.altKey && e.shiftKey && e.code === 'KeyN') {
      const existing = document.getElementById('__nodeflow_automator_toast');
      if (existing) { existing.remove(); return; }
      const links = document.querySelectorAll('a[href]').length;
      const headings = document.querySelectorAll('h1, h2, h3').length;
      const scripts = document.querySelectorAll('script').length;
      const box = document.createElement('div');
      box.id = '__nodeflow_automator_toast';
      Object.assign(box.style, {
        position: 'fixed', bottom: '18px', right: '18px', zIndex: '2147483647',
        background: '#161124', color: '#F5F4F8', border: '1px solid #EA4B71',
        borderRadius: '10px', padding: '12px 16px', fontFamily: 'Segoe UI, sans-serif',
        fontSize: '12px', boxShadow: '0 10px 30px rgba(0,0,0,0.55)'
      });
      box.innerHTML = '<div style="color:#FF6D5A;font-weight:700;margin-bottom:4px;">n8n Page Automator</div>'
        + '<div>Title: ' + document.title.slice(0, 48) + '</div>'
        + '<div style="color:#9B95B0;margin-top:4px;">Headings: ' + headings + ' • Links: ' + links + ' • Scripts: ' + scripts + '</div>';
      document.body.appendChild(box);
      setTimeout(() => box.remove(), 5000);
    }
  });
})();"#,
            )
            .map_err(|e| e.to_string())?;
        }

        Ok(())
    }

    /// Reads previously assigned WebView2 extension IDs from the profile's `Secure Preferences`
    /// so toolbar/popup launchers are ready immediately even before async COM enumeration returns.
    fn read_profile_extension_ids(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        let pref_path = self
            .data_dir
            .join("webview2_profile")
            .join("EBWebView")
            .join("Default")
            .join("Secure Preferences");
        let Ok(raw) = fs::read_to_string(&pref_path) else {
            return map;
        };
        let Ok(root) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return map;
        };
        let Some(settings) = root
            .get("extensions")
            .and_then(|e| e.get("settings"))
            .and_then(|s| s.as_object())
        else {
            return map;
        };
        for (ext_id, entry) in settings {
            if let Some(path_str) = entry.get("path").and_then(|p| p.as_str()) {
                let norm = normalize_path_key(Path::new(path_str));
                map.insert(norm, ext_id.clone());
            }
        }
        map
    }

    pub fn scan_installed(&self) -> Vec<InstalledExtension> {
        let mut list = Vec::new();
        let profile_ids = self.read_profile_extension_ids();
        let Ok(entries) = fs::read_dir(&self.extensions_dir) else {
            return list;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let manifest_path = path.join("manifest.json");
            let Ok(raw) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(mut manifest) =
                serde_json::from_str::<ExtensionManifest>(raw.trim_start_matches('\u{feff}'))
            else {
                continue;
            };
            resolve_manifest_i18n(&path, &mut manifest);
            let folder_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("extension")
                .to_string();
            let is_builtin =
                folder_name == "n8n-force-dark" || folder_name == "n8n-page-automator";
            let webview2_id = profile_ids.get(&normalize_path_key(&path)).cloned();
            list.push(InstalledExtension {
                folder_name,
                path,
                webview2_id,
                manifest,
                enabled: true,
                is_builtin,
            });
        }
        list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        list
    }

    /// Copies an unpacked Chrome/Edge extension directory (containing `manifest.json`)
    /// into `<data_dir>/extensions/<slug>`.
    pub fn install_unpacked_folder(&self, src_dir: &Path) -> Result<InstalledExtension, String> {
        self.install_unpacked_folder_with_slug(src_dir, None)
    }

    pub fn install_unpacked_folder_with_slug(
        &self,
        src_dir: &Path,
        slug_override: Option<&str>,
    ) -> Result<InstalledExtension, String> {
        let manifest_path = src_dir.join("manifest.json");
        if !manifest_path.exists() {
            return Err("Selected folder does not contain manifest.json".to_string());
        }
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("Failed reading manifest.json: {e}"))?;
        let mut manifest: ExtensionManifest =
            serde_json::from_str(raw.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("Invalid manifest.json format: {e}"))?;
        resolve_manifest_i18n(src_dir, &mut manifest);

        let base_slug = sanitize_slug(&manifest.name);
        let slug = match slug_override {
            Some(s) if !s.is_empty() => format!("{base_slug}-{}", &s[..s.len().min(8)]),
            _ => base_slug,
        };
        let dest = self.extensions_dir.join(&slug);
        if dest.exists() {
            fs::remove_dir_all(&dest).map_err(|e| e.to_string())?;
        }
        copy_dir_recursive(src_dir, &dest)?;

        Ok(InstalledExtension {
            folder_name: slug,
            path: dest,
            webview2_id: None,
            manifest,
            enabled: true,
            is_builtin: false,
        })
    }

    /// Installs raw `.crx` (CRX2 or CRX3) or `.zip` bytes into `<data_dir>/extensions/`.
    pub fn install_crx_bytes(
        &self,
        bytes: &[u8],
        slug_hint: Option<&str>,
    ) -> Result<InstalledExtension, String> {
        let zip_slice = strip_crx_header(bytes)?;

        let staging = std::env::temp_dir().join(format!(
            "nodeflow_ext_stage_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

        if let Err(err) = extract_zip_bytes(zip_slice, &staging) {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }

        // Handle archives that wrap files inside a single root subfolder
        let root_dir = if staging.join("manifest.json").exists() {
            staging.clone()
        } else {
            find_manifest_root(&staging).ok_or_else(|| {
                let _ = fs::remove_dir_all(&staging);
                "Archive does not contain a valid manifest.json".to_string()
            })?
        };

        let result = self.install_unpacked_folder_with_slug(&root_dir, slug_hint);
        let _ = fs::remove_dir_all(&staging);
        result
    }

    /// Installs a `.crx` (CRX2 or CRX3) or `.zip` Chrome/Edge extension archive into `<data_dir>/extensions/`.
    pub fn install_crx_or_zip(&self, archive_path: &Path) -> Result<InstalledExtension, String> {
        let bytes = fs::read(archive_path)
            .map_err(|e| format!("Failed reading package {}: {e}", archive_path.display()))?;
        self.install_crx_bytes(&bytes, None)
    }

    /// Downloads a `.crx` directly from Chrome Web Store or Microsoft Edge Add-ons and unpacks it.
    pub fn download_and_install_store_extension(
        &self,
        spec: &str,
    ) -> Result<InstalledExtension, String> {
        let source = parse_store_input(spec)?;
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(45))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0")
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        let (primary_url, fallback_url, slug_hint) = match &source {
            StoreExtensionSource::Chrome(id) => (
                cws_crx_url(id),
                Some(edge_crx_url(id)),
                Some(id.clone()),
            ),
            StoreExtensionSource::Edge(id) => (
                edge_crx_url(id),
                Some(cws_crx_url(id)),
                Some(id.clone()),
            ),
            StoreExtensionSource::DirectUrl(url) => {
                (url.clone(), None, extract_ext_id_from_crx_query(url))
            }
        };

        let bytes = match fetch_crx_bytes(&client, &primary_url) {
            Ok(data) => data,
            Err(primary_err) => {
                if let Some(fb) = fallback_url {
                    fetch_crx_bytes(&client, &fb).map_err(|fb_err| {
                        format!("{primary_err}; fallback store also failed: {fb_err}")
                    })?
                } else {
                    return Err(primary_err);
                }
            }
        };

        self.install_crx_bytes(&bytes, slug_hint.as_deref())
    }

    pub fn remove_folder(&self, ext: &InstalledExtension) -> Result<(), String> {
        if ext.is_builtin {
            return Err("Built-in extensions can be disabled but not deleted".to_string());
        }
        if ext.path.exists() {
            fs::remove_dir_all(&ext.path)
                .map_err(|e| format!("Failed removing extension folder: {e}"))?;
        }
        Ok(())
    }

    /// Calls `ICoreWebView2Profile7::AddBrowserExtension` on the live WebView2 profile and
    /// reports the resulting WebView2 extension ID or load error back through `tx`.
    pub fn load_into_webview(
        &self,
        webview: &ICoreWebView2,
        folder: &Path,
        folder_name: String,
        tx: Sender<crate::webview_bridge::BrowserEvent>,
    ) -> Result<(), String> {
        unsafe {
            let wv13 = webview
                .cast::<ICoreWebView2_13>()
                .map_err(|e| format!("ICoreWebView2_13 unavailable: {e}"))?;
            let profile7 = wv13
                .Profile()
                .map_err(|e| e.to_string())?
                .cast::<ICoreWebView2Profile7>()
                .map_err(|e| format!("ICoreWebView2Profile7 unavailable: {e}"))?;
            let path_hs = HSTRING::from(folder);
            let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
                move |err, ext| {
                    match err {
                        Ok(()) => {
                            let (name, webview2_id) = if let Some(ext) = ext {
                                let mut id_pwstr = PWSTR::null();
                                let id = if ext.Id(&mut id_pwstr).is_ok() {
                                    Some(take_pwstr(id_pwstr))
                                } else {
                                    None
                                };
                                let mut name_pwstr = PWSTR::null();
                                let nm = if ext.Name(&mut name_pwstr).is_ok() {
                                    take_pwstr(name_pwstr)
                                } else {
                                    folder_name.clone()
                                };
                                (nm, id)
                            } else {
                                (folder_name.clone(), None)
                            };
                            let _ = tx.send(crate::webview_bridge::BrowserEvent::ExtensionLoaded {
                                folder_name: folder_name.clone(),
                                name,
                                webview2_id,
                                error: None,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(crate::webview_bridge::BrowserEvent::ExtensionLoaded {
                                folder_name: folder_name.clone(),
                                name: folder_name.clone(),
                                webview2_id: None,
                                error: Some(e.to_string()),
                            });
                        }
                    }
                    Ok(())
                },
            ));
            profile7
                .AddBrowserExtension(&path_hs, &handler)
                .map_err(|e| format!("AddBrowserExtension failed: {e}"))?;
            Ok(())
        }
    }

    /// Queries `ICoreWebView2Profile7::GetBrowserExtensions` and sends `(name, id, is_enabled)`
    /// back through `tx` so installed extension cards and toolbar buttons stay synced with WebView2.
    pub fn sync_profile_extensions(
        &self,
        webview: &ICoreWebView2,
        tx: Sender<crate::webview_bridge::BrowserEvent>,
    ) -> Result<(), String> {
        unsafe {
            let wv13 = webview
                .cast::<ICoreWebView2_13>()
                .map_err(|e| format!("ICoreWebView2_13 unavailable: {e}"))?;
            let profile7 = wv13
                .Profile()
                .map_err(|e| e.to_string())?
                .cast::<ICoreWebView2Profile7>()
                .map_err(|e| format!("ICoreWebView2Profile7 unavailable: {e}"))?;
            let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(
                move |err, list| {
                    err?;
                    let mut entries = Vec::new();
                    if let Some(list) = list {
                        let mut count = 0u32;
                        list.Count(&mut count)?;
                        for idx in 0..count {
                            if let Ok(ext) = list.GetValueAtIndex(idx) {
                                let mut id_pwstr = PWSTR::null();
                                let mut name_pwstr = PWSTR::null();
                                let mut is_en = BOOL(1);
                                if ext.Id(&mut id_pwstr).is_ok()
                                    && ext.Name(&mut name_pwstr).is_ok()
                                {
                                    let id = take_pwstr(id_pwstr);
                                    let name = take_pwstr(name_pwstr);
                                    let _ = ext.IsEnabled(&mut is_en);
                                    entries.push((name, id, is_en.as_bool()));
                                }
                            }
                        }
                    }
                    let _ = tx.send(crate::webview_bridge::BrowserEvent::ExtensionsSynced {
                        entries,
                    });
                    Ok(())
                },
            ));
            profile7
                .GetBrowserExtensions(&handler)
                .map_err(|e| format!("GetBrowserExtensions failed: {e}"))?;
            Ok(())
        }
    }

    /// Enables, disables, or removes an extension matching `target_name` on the live WebView2 profile.
    pub fn set_enabled_in_webview(
        &self,
        webview: &ICoreWebView2,
        target_name: &str,
        enabled: bool,
        remove_permanently: bool,
    ) -> Result<(), String> {
        unsafe {
            let wv13 = webview
                .cast::<ICoreWebView2_13>()
                .map_err(|e| format!("ICoreWebView2_13 unavailable: {e}"))?;
            let profile7 = wv13
                .Profile()
                .map_err(|e| e.to_string())?
                .cast::<ICoreWebView2Profile7>()
                .map_err(|e| format!("ICoreWebView2Profile7 unavailable: {e}"))?;
            let target_name = target_name.to_string();
            let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(
                move |err, list| {
                    err?;
                    if let Some(list) = list {
                        let mut count = 0u32;
                        list.Count(&mut count)?;
                        for idx in 0..count {
                            if let Ok(ext) = list.GetValueAtIndex(idx) {
                                let mut name_pwstr = PWSTR::null();
                                if ext.Name(&mut name_pwstr).is_ok() {
                                    let ext_name = take_pwstr(name_pwstr);
                                    if ext_name == target_name {
                                        if remove_permanently {
                                            let rem_h =
                                                BrowserExtensionRemoveCompletedHandler::create(
                                                    Box::new(|_| Ok(())),
                                                );
                                            let _ = ext.Remove(&rem_h);
                                        } else {
                                            let en_h =
                                                BrowserExtensionEnableCompletedHandler::create(
                                                    Box::new(|_| Ok(())),
                                                );
                                            let _ = ext.Enable(enabled, &en_h);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                },
            ));
            profile7
                .GetBrowserExtensions(&handler)
                .map_err(|e| format!("GetBrowserExtensions failed: {e}"))?;
            Ok(())
        }
    }
}

/// Strips CRX2 or CRX3 header (`Cr24` magic) to expose the embedded ZIP payload.
/// Also accepts raw `.zip` bytes (`PK\x03\x04`).
pub fn strip_crx_header(data: &[u8]) -> Result<&[u8], String> {
    if data.len() < 4 {
        return Err("Extension archive is too small".to_string());
    }
    if &data[0..4] == b"PK\x03\x04" || &data[0..4] == b"PK\x05\x06" {
        return Ok(data);
    }
    if &data[0..4] == b"Cr24" {
        if data.len() < 12 {
            return Err("Corrupt CRX header".to_string());
        }
        let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        match version {
            2 => {
                if data.len() < 16 {
                    return Err("Truncated CRX2 header".to_string());
                }
                let pubkey_len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
                let sig_len = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
                let offset = 16usize
                    .checked_add(pubkey_len)
                    .and_then(|o| o.checked_add(sig_len))
                    .ok_or_else(|| "CRX2 header length overflow".to_string())?;
                if offset >= data.len() {
                    return Err("CRX2 offset exceeds file length".to_string());
                }
                return Ok(&data[offset..]);
            }
            3 => {
                let header_size = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
                let offset = 12usize
                    .checked_add(header_size)
                    .ok_or_else(|| "CRX3 header length overflow".to_string())?;
                if offset >= data.len() {
                    return Err("CRX3 offset exceeds file length".to_string());
                }
                return Ok(&data[offset..]);
            }
            other => {
                return Err(format!("Unsupported CRX version {other}"));
            }
        }
    }
    Err("File is neither a .crx (Cr24) nor a .zip (PK) archive".to_string())
}

/// Minimal, zip-slip-safe ZIP extractor supporting Stored (0) and Deflate (8) entries
/// via Central Directory records so data descriptor flags work reliably.
pub fn extract_zip_bytes(zip_bytes: &[u8], dest_dir: &Path) -> Result<(), String> {
    // Locate End of Central Directory (EOCD) signature `PK\x05\x06` scanning backwards.
    let eocd_pos = find_eocd(zip_bytes)
        .ok_or_else(|| "Invalid ZIP archive: End of Central Directory not found".to_string())?;
    let total_entries = u16::from_le_bytes([zip_bytes[eocd_pos + 10], zip_bytes[eocd_pos + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        zip_bytes[eocd_pos + 16],
        zip_bytes[eocd_pos + 17],
        zip_bytes[eocd_pos + 18],
        zip_bytes[eocd_pos + 19],
    ]) as usize;

    let mut pos = cd_offset;
    for _ in 0..total_entries {
        if pos + 46 > zip_bytes.len() || &zip_bytes[pos..pos + 4] != b"PK\x01\x02" {
            return Err("Corrupt ZIP Central Directory record".to_string());
        }
        let method = u16::from_le_bytes([zip_bytes[pos + 10], zip_bytes[pos + 11]]);
        let comp_size = u32::from_le_bytes([
            zip_bytes[pos + 20],
            zip_bytes[pos + 21],
            zip_bytes[pos + 22],
            zip_bytes[pos + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([zip_bytes[pos + 28], zip_bytes[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip_bytes[pos + 30], zip_bytes[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip_bytes[pos + 32], zip_bytes[pos + 33]]) as usize;
        let local_header_offset = u32::from_le_bytes([
            zip_bytes[pos + 42],
            zip_bytes[pos + 43],
            zip_bytes[pos + 44],
            zip_bytes[pos + 45],
        ]) as usize;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end > zip_bytes.len() {
            return Err("Truncated ZIP entry filename".to_string());
        }
        let raw_name = String::from_utf8_lossy(&zip_bytes[name_start..name_end]).to_string();
        pos = name_end + extra_len + comment_len;

        let clean_rel = sanitize_zip_rel_path(&raw_name)?;
        if raw_name.ends_with('/') || clean_rel.as_os_str().is_empty() {
            if !clean_rel.as_os_str().is_empty() {
                fs::create_dir_all(dest_dir.join(&clean_rel)).map_err(|e| e.to_string())?;
            }
            continue;
        }

        if local_header_offset + 30 > zip_bytes.len()
            || &zip_bytes[local_header_offset..local_header_offset + 4] != b"PK\x03\x04"
        {
            return Err(format!("Corrupt local file header for {raw_name}"));
        }
        let lh_name_len = u16::from_le_bytes([
            zip_bytes[local_header_offset + 26],
            zip_bytes[local_header_offset + 27],
        ]) as usize;
        let lh_extra_len = u16::from_le_bytes([
            zip_bytes[local_header_offset + 28],
            zip_bytes[local_header_offset + 29],
        ]) as usize;
        let data_start = local_header_offset + 30 + lh_name_len + lh_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| "ZIP entry size overflow".to_string())?;
        if data_end > zip_bytes.len() {
            return Err(format!("Truncated ZIP data for {raw_name}"));
        }

        let compressed = &zip_bytes[data_start..data_end];
        let out_path = dest_dir.join(&clean_rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        match method {
            0 => {
                fs::write(&out_path, compressed).map_err(|e| e.to_string())?;
            }
            8 => {
                let mut decoder = DeflateDecoder::new(Cursor::new(compressed));
                let mut decompressed = Vec::new();
                decoder
                    .read_to_end(&mut decompressed)
                    .map_err(|e| format!("Deflate decode failed for {raw_name}: {e}"))?;
                fs::write(&out_path, &decompressed).map_err(|e| e.to_string())?;
            }
            other => {
                return Err(format!("Unsupported ZIP compression method {other} for {raw_name}"));
            }
        }
    }
    Ok(())
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let min_pos = data.len().saturating_sub(65_557);
    let mut i = data.len() - 22;
    loop {
        if &data[i..i + 4] == b"PK\x05\x06" {
            return Some(i);
        }
        if i == min_pos {
            break;
        }
        i -= 1;
    }
    None
}

fn sanitize_zip_rel_path(raw: &str) -> Result<PathBuf, String> {
    let mut rel = PathBuf::new();
    for comp in raw.replace('\\', "/").split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." || comp.contains(':') {
            return Err(format!("Unsafe path traversal in ZIP entry: {raw}"));
        }
        rel.push(comp);
    }
    Ok(rel)
}

fn find_manifest_root(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.join("manifest.json").exists() {
            return Some(p);
        }
    }
    None
}

fn sanitize_slug(name: &str) -> String {
    let slug: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "extension".to_string()
    } else {
        trimmed
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn resolve_manifest_i18n(ext_dir: &Path, manifest: &mut ExtensionManifest) {
    if !manifest.name.contains("__MSG_") && !manifest.description.contains("__MSG_") {
        return;
    }
    let locales_dir = ext_dir.join("_locales");
    if !locales_dir.is_dir() {
        return;
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if !manifest.default_locale.trim().is_empty() {
        candidates.push(locales_dir.join(manifest.default_locale.trim()));
    }
    candidates.push(locales_dir.join("en"));
    candidates.push(locales_dir.join("en_US"));
    if let Ok(entries) = fs::read_dir(&locales_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                candidates.push(p);
            }
        }
    }

    let mut msgs: HashMap<String, String> = HashMap::new();
    for dir in candidates {
        let msg_file = dir.join("messages.json");
        if let Ok(raw) = fs::read_to_string(&msg_file) {
            if let Ok(obj) = serde_json::from_str::<HashMap<String, serde_json::Value>>(
                raw.trim_start_matches('\u{feff}'),
            ) {
                for (k, v) in obj {
                    if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
                        msgs.insert(k.to_ascii_lowercase(), m.to_string());
                    }
                }
                if !msgs.is_empty() {
                    break;
                }
            }
        }
    }

    if !msgs.is_empty() {
        manifest.name = replace_msg_tokens(&manifest.name, &msgs);
        manifest.description = replace_msg_tokens(&manifest.description, &msgs);
    }
}

fn replace_msg_tokens(input: &str, msgs: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("__MSG_") {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + 6..];
        if let Some(end) = after_prefix.find("__") {
            let key = &after_prefix[..end];
            if let Some(val) = msgs.get(&key.to_ascii_lowercase()) {
                out.push_str(val);
            } else {
                out.push_str(&rest[start..start + 6 + end + 2]);
            }
            rest = &after_prefix[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreExtensionSource {
    Chrome(String),
    Edge(String),
    DirectUrl(String),
}

fn is_ext_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p' | b'A'..=b'P'))
}

pub fn parse_store_input(raw: &str) -> Result<StoreExtensionSource, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Enter a Chrome Web Store / Edge Add-ons URL or 32-character extension ID".to_string());
    }
    if is_ext_id(s) {
        return Ok(StoreExtensionSource::Chrome(s.to_ascii_lowercase()));
    }
    if let Some(id) = s.strip_prefix("chrome:") {
        let trimmed = id.trim();
        if is_ext_id(trimmed) {
            return Ok(StoreExtensionSource::Chrome(trimmed.to_ascii_lowercase()));
        }
    }
    if let Some(id) = s.strip_prefix("edge:") {
        let trimmed = id.trim();
        if is_ext_id(trimmed) {
            return Ok(StoreExtensionSource::Edge(trimmed.to_ascii_lowercase()));
        }
    }

    let parsed = url::Url::parse(s)
        .map_err(|_| "Unrecognized extension URL or 32-character store ID".to_string())?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let path_lower = parsed.path().to_ascii_lowercase();

    if (host.contains("clients2.google.com") && path_lower.contains("/service/update2/crx"))
        || (host.contains("edge.microsoft.com") && path_lower.contains("/extensionwebstorebase/v1/crx"))
        || path_lower.ends_with(".crx")
    {
        return Ok(StoreExtensionSource::DirectUrl(s.to_string()));
    }

    if let Some(segments) = parsed.path_segments() {
        for seg in segments.rev() {
            if is_ext_id(seg) {
                let id = seg.to_ascii_lowercase();
                if host.contains("microsoftedge.microsoft.com") {
                    return Ok(StoreExtensionSource::Edge(id));
                }
                if host.contains("chromewebstore.google.com") || host.contains("chrome.google.com") {
                    return Ok(StoreExtensionSource::Chrome(id));
                }
                return Ok(StoreExtensionSource::Chrome(id));
            }
        }
    }

    Err("Could not find a 32-character extension ID in that URL".to_string())
}

fn cws_crx_url(id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&os=win&arch=x64&os_arch=x86_64&nacl_arch=x86-64&prod=chromecrx&prodchannel=unknown&prodversion=131.0.6778.86&acceptformat=crx2,crx3&x=id%3D{id}%26installsource%3Dondemand%26uc"
    )
}

fn edge_crx_url(id: &str) -> String {
    format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=chromiumcrx&prodchannel=&x=id%3D{id}%26installsource%3Dondemand%26uc"
    )
}

fn extract_ext_id_from_crx_query(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "x" {
            for part in v.split('&') {
                if let Some(id) = part.strip_prefix("id=") {
                    if is_ext_id(id.trim()) {
                        return Some(id.trim().to_ascii_lowercase());
                    }
                }
            }
        }
    }
    None
}

fn normalize_path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn fetch_crx_bytes(client: &reqwest::blocking::Client, url: &str) -> Result<Vec<u8>, String> {
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Network request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("Store returned HTTP {status}"));
    }
    let bytes = resp
        .bytes()
        .map_err(|e| format!("Failed reading store response: {e}"))?
        .to_vec();
    if bytes.len() < 16 {
        return Err(format!("Store returned empty package ({} bytes)", bytes.len()));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_crx3_header_exposes_zip_payload() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"Cr24");
        buf.extend_from_slice(&3u32.to_le_bytes()); // version 3
        buf.extend_from_slice(&4u32.to_le_bytes()); // protobuf header len = 4
        buf.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        buf.extend_from_slice(b"PK\x03\x04dummy");

        let zip = strip_crx_header(&buf).unwrap();
        assert!(zip.starts_with(b"PK\x03\x04"));
    }

    #[test]
    fn strip_crx2_header_exposes_zip_payload() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"Cr24");
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes()); // pubkey len
        buf.extend_from_slice(&3u32.to_le_bytes()); // sig len
        buf.extend_from_slice(&[1, 2, 3, 4, 5]);
        buf.extend_from_slice(b"PK\x03\x04ok");

        let zip = strip_crx_header(&buf).unwrap();
        assert_eq!(zip, b"PK\x03\x04ok");
    }

    #[test]
    fn zip_extractor_rejects_path_traversal() {
        assert!(sanitize_zip_rel_path("../../etc/passwd").is_err());
        assert_eq!(
            sanitize_zip_rel_path("src/content.js").unwrap(),
            PathBuf::from("src").join("content.js")
        );
    }

    #[test]
    fn parse_store_input_extracts_chrome_edge_and_bare_ids() {
        assert_eq!(
            parse_store_input("ddkjiahejlhfcafbddmgiahcphecmpfh").unwrap(),
            StoreExtensionSource::Chrome("ddkjiahejlhfcafbddmgiahcphecmpfh".to_string())
        );
        assert_eq!(
            parse_store_input(
                "https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh"
            )
            .unwrap(),
            StoreExtensionSource::Chrome("ddkjiahejlhfcafbddmgiahcphecmpfh".to_string())
        );
        assert_eq!(
            parse_store_input(
                "https://microsoftedge.microsoft.com/addons/detail/ublock-origin/odfafepnkmbhccpbejgmiehpchacaeak"
            )
            .unwrap(),
            StoreExtensionSource::Edge("odfafepnkmbhccpbejgmiehpchacaeak".to_string())
        );
        assert_eq!(
            parse_store_input("edge:odfafepnkmbhccpbejgmiehpchacaeak").unwrap(),
            StoreExtensionSource::Edge("odfafepnkmbhccpbejgmiehpchacaeak".to_string())
        );
        assert!(parse_store_input("https://example.com/not-an-extension").is_err());
    }

    #[test]
    fn localized_manifest_resolves_messages_json_placeholders() {
        let dir = std::env::temp_dir().join(format!(
            "rb_i18n_ext_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("_locales").join("en")).unwrap();
        fs::write(
            dir.join("_locales").join("en").join("messages.json"),
            "\u{feff}{\"extName\":{\"message\":\"Sample Blocker\"},\"extDesc\":{\"message\":\"Fast protection\"}}",
        )
        .unwrap();
        let mut manifest = ExtensionManifest {
            name: "__MSG_extName__".to_string(),
            version: "1.0.0".to_string(),
            description: "__MSG_extDesc__".to_string(),
            default_locale: "en".to_string(),
            manifest_version: 3,
            permissions: Vec::new(),
            action: None,
            browser_action: None,
            options_page: None,
            options_ui: None,
            icons: None,
        };
        resolve_manifest_i18n(&dir, &mut manifest);
        assert_eq!(manifest.name, "Sample Blocker");
        assert_eq!(manifest.description, "Fast protection");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_parses_popup_options_and_icons() {
        let raw = r#"{
            "manifest_version": 3,
            "name": "SecureTunnel VPN",
            "version": "1.0.0",
            "action": {
                "default_popup": "popup.html",
                "default_icon": { "16": "icons/off-16.png", "32": "icons/off-32.png" }
            },
            "options_page": "options.html",
            "icons": { "16": "icons/16.png", "48": "icons/48.png", "128": "icons/128.png" }
        }"#;
        let manifest: ExtensionManifest = serde_json::from_str(raw).unwrap();
        assert_eq!(manifest.popup_path(), Some("popup.html"));
        assert_eq!(manifest.options_path(), Some("options.html"));
        assert_eq!(manifest.best_icon_rel_path().as_deref(), Some("icons/48.png"));

        let ext = InstalledExtension {
            folder_name: "securetunnel-vpn".to_string(),
            path: PathBuf::from("securetunnel-vpn"),
            webview2_id: Some("cfcahcanehfinkjggjfhbdbahckcgkon".to_string()),
            manifest,
            enabled: true,
            is_builtin: false,
        };
        assert_eq!(
            ext.popup_url(Some("www.youtube.com")).as_deref(),
            Some("chrome-extension://cfcahcanehfinkjggjfhbdbahckcgkon/popup.html?host=www.youtube.com")
        );
        assert_eq!(
            ext.options_url().as_deref(),
            Some("chrome-extension://cfcahcanehfinkjggjfhbdbahckcgkon/options.html")
        );
    }
}
