//! Persistent SQLite storage (`rusqlite`) + Windows Credential Manager (`keyring`)
//! for bookmarks, history, downloads, per-site Shields, custom filters, passwords,
//! interactive canvas nodes, settings, and JSON profile sync export/import.

use chrono::Utc;
use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const KEYRING_SERVICE: &str = "RustBrowser.Vault";
pub const DEFAULT_HOME_URL: &str = "https://www.google.co.id";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub title: String,
    pub url: String,
    pub visited_at: String,
    pub visit_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Failed,
}

impl DownloadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::InProgress,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadEntry {
    pub id: i64,
    pub filename: String,
    pub url: String,
    pub path: String,
    pub status: DownloadStatus,
    pub started_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SiteShieldRule {
    pub host: String,
    pub shields_enabled: bool,
    pub block_scripts: bool,
    pub block_third_party_scripts: bool,
    pub block_third_party_cookies: bool,
    pub https_upgrade: bool,
    pub fingerprint_protection: bool,
}

impl SiteShieldRule {
    pub fn default_for_host(host: &str, settings: &BrowserSettings) -> Self {
        Self {
            host: host.to_string(),
            shields_enabled: true,
            block_scripts: false,
            block_third_party_scripts: false,
            block_third_party_cookies: settings.block_third_party_cookies,
            https_upgrade: settings.https_only,
            fingerprint_protection: settings.fingerprint_protection,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomFilterRule {
    pub id: i64,
    pub rule: String,
    pub enabled: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordEntry {
    pub id: i64,
    pub origin: String,
    pub username: String,
    pub label: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasNodeData {
    pub id: String,
    pub title: String,
    pub url: String,
    pub category: String,
    pub x: f32,
    pub y: f32,
    pub color_hex: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SearchEngine {
    DuckDuckGo,
    Brave,
    Google,
    Startpage,
}

impl SearchEngine {
    pub fn label(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Brave => "Brave Search",
            Self::Google => "Google",
            Self::Startpage => "Startpage",
        }
    }

    pub fn search_url(&self, query: &str) -> String {
        let encoded = encode_query(query);
        match self {
            Self::DuckDuckGo => format!("https://duckduckgo.com/?q={encoded}"),
            Self::Brave => format!("https://search.brave.com/search?q={encoded}"),
            Self::Google => format!("https://www.google.co.id/search?q={encoded}"),
            Self::Startpage => format!("https://www.startpage.com/do/search?q={encoded}"),
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "brave" => Self::Brave,
            "google" => Self::Google,
            "startpage" => Self::Startpage,
            _ => Self::DuckDuckGo,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Brave => "brave",
            Self::Google => "google",
            Self::Startpage => "startpage",
        }
    }
}

fn encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::System => "System (Auto)",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn short_badge(&self) -> &'static str {
        match self {
            Self::System => "Auto",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionTabRecord {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(default)]
    pub group_color: Option<String>,
    #[serde(default)]
    pub group_icon: Option<String>,
}

pub const DEFAULT_DRIVE_FOLDER_NAME: &str = "RustBrowser";
pub const DEFAULT_DRIVE_FILE_NAME: &str = "rustbrowser-tabs-sync.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DriveSyncMode {
    #[default]
    CloudApi,
    DesktopFolder,
}

impl DriveSyncMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::CloudApi => "Google Drive API",
            Self::DesktopFolder => "Drive Desktop Folder",
        }
    }
}

/// Non-secret configuration for manual Google Drive tab sync.
/// OAuth client secret and access/refresh tokens are stored strictly in Windows Credential Manager.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoogleDriveSyncConfig {
    #[serde(default)]
    pub mode: DriveSyncMode,
    #[serde(default)]
    pub oauth_client_id: String,
    #[serde(default = "default_drive_folder_name")]
    pub folder_name: String,
    #[serde(default = "default_drive_file_name")]
    pub file_name: String,
    #[serde(default)]
    pub remote_folder_id: Option<String>,
    #[serde(default)]
    pub remote_file_id: Option<String>,
    #[serde(default)]
    pub connected_email: Option<String>,
    #[serde(default)]
    pub local_drive_dir: String,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub last_synced_tab_count: usize,
    #[serde(default)]
    pub last_synced_group_count: usize,
}

fn default_drive_folder_name() -> String {
    DEFAULT_DRIVE_FOLDER_NAME.to_string()
}

fn default_drive_file_name() -> String {
    DEFAULT_DRIVE_FILE_NAME.to_string()
}

impl Default for GoogleDriveSyncConfig {
    fn default() -> Self {
        Self {
            mode: DriveSyncMode::CloudApi,
            oauth_client_id: String::new(),
            folder_name: default_drive_folder_name(),
            file_name: default_drive_file_name(),
            remote_folder_id: None,
            remote_file_id: None,
            connected_email: None,
            local_drive_dir: String::new(),
            last_synced_at: None,
            last_synced_tab_count: 0,
            last_synced_group_count: 0,
        }
    }
}

impl GoogleDriveSyncConfig {
    pub fn effective_folder_name(&self) -> String {
        let trimmed = self.folder_name.trim();
        if trimmed.is_empty() {
            DEFAULT_DRIVE_FOLDER_NAME.to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn effective_file_name(&self) -> String {
        let trimmed = self.file_name.trim();
        if trimmed.is_empty() {
            DEFAULT_DRIVE_FILE_NAME.to_string()
        } else if trimmed.ends_with(".json") {
            trimmed.to_string()
        } else {
            format!("{trimmed}.json")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabSyncSnapshot {
    pub version: u32,
    pub synced_at: String,
    pub device_name: String,
    pub tab_count: usize,
    pub group_count: usize,
    pub tabs: Vec<SessionTabRecord>,
}

fn default_download_accelerator_enabled() -> bool {
    true
}

fn default_download_accelerator_connections() -> u8 {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserSettings {
    pub search_engine: SearchEngine,
    pub https_only: bool,
    pub fingerprint_protection: bool,
    pub block_third_party_cookies: bool,
    pub show_bookmarks_bar: bool,
    pub tab_sleep_minutes: u32,
    pub home_url: String,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default)]
    pub restore_last_session: bool,
    #[serde(default)]
    pub pinned_extensions: Vec<String>,
    pub last_filter_update: Option<String>,
    #[serde(default)]
    pub google_drive_sync: GoogleDriveSyncConfig,
    #[serde(default = "default_download_accelerator_enabled")]
    pub download_accelerator_enabled: bool,
    #[serde(default = "default_download_accelerator_connections")]
    pub download_accelerator_connections: u8,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            search_engine: SearchEngine::Google,
            https_only: true,
            fingerprint_protection: true,
            block_third_party_cookies: true,
            show_bookmarks_bar: false,
            tab_sleep_minutes: 10,
            home_url: DEFAULT_HOME_URL.to_string(),
            theme_mode: ThemeMode::System,
            restore_last_session: false,
            pinned_extensions: Vec::new(),
            last_filter_update: None,
            google_drive_sync: GoogleDriveSyncConfig::default(),
            download_accelerator_enabled: default_download_accelerator_enabled(),
            download_accelerator_connections: default_download_accelerator_connections(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSyncBundle {
    pub exported_at: String,
    pub settings: BrowserSettings,
    pub bookmarks: Vec<Bookmark>,
    pub site_shields: Vec<SiteShieldRule>,
    pub custom_filters: Vec<CustomFilterRule>,
    pub canvas_nodes: Vec<CanvasNodeData>,
}

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    data_dir: PathBuf,
}

impl Database {
    /// Resolves the default user data directory for RustBrowser.
    pub fn default_data_dir() -> PathBuf {
        if let Ok(custom) = std::env::var("RUSTBROWSER_DATA_DIR") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        if let Some(proj) = ProjectDirs::from("io", "RustBrowser", "RustBrowser") {
            proj.data_local_dir().to_path_buf()
        } else {
            std::env::temp_dir().join("RustBrowser")
        }
    }

    pub fn open_default() -> Result<Self, String> {
        Self::open_in_dir(Self::default_data_dir())
    }

    pub fn open_in_dir(data_dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("create data dir failed: {e}"))?;
        let db_path = data_dir.join("rustbrowser.db");
        let conn = Connection::open(&db_path).map_err(|e| format!("open sqlite failed: {e}"))?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            data_dir,
        };
        db.init_schema()?;
        db.seed_defaults()?;
        Ok(db)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -8000;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS bookmarks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                url TEXT NOT NULL UNIQUE,
                folder TEXT NOT NULL DEFAULT 'Bookmarks Bar',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                url TEXT NOT NULL UNIQUE,
                visited_at TEXT NOT NULL,
                visit_count INTEGER NOT NULL DEFAULT 1
            );
            CREATE INDEX IF NOT EXISTS idx_history_visited_at ON history(visited_at DESC);

            CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                filename TEXT NOT NULL,
                url TEXT NOT NULL,
                path TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT
            );

            CREATE TABLE IF NOT EXISTS site_shields (
                host TEXT PRIMARY KEY,
                shields_enabled INTEGER NOT NULL,
                block_scripts INTEGER NOT NULL,
                block_third_party_scripts INTEGER NOT NULL,
                block_third_party_cookies INTEGER NOT NULL,
                https_upgrade INTEGER NOT NULL,
                fingerprint_protection INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS custom_filters (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                rule TEXT NOT NULL UNIQUE,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS password_entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                origin TEXT NOT NULL,
                username TEXT NOT NULL,
                label TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(origin, username)
            );

            CREATE TABLE IF NOT EXISTS canvas_nodes (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                url TEXT NOT NULL,
                category TEXT NOT NULL,
                x REAL NOT NULL,
                y REAL NOT NULL,
                color_hex TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| format!("init schema failed: {e}"))?;

        // One-time migration: hide bookmarks bar for existing profiles (user can re-enable via Ctrl+Shift+B or Settings)
        let migrated: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'bookmarks_bar_hidden_v1'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if migrated.is_none() {
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('show_bookmarks_bar', 'false')
                 ON CONFLICT(key) DO UPDATE SET value = 'false'",
                [],
            );
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('bookmarks_bar_hidden_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
        }
        Ok(())
    }

    fn seed_defaults(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();

        let bm_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM bookmarks", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if bm_count == 0 {
            let defaults = [
                ("Google Indonesia", DEFAULT_HOME_URL, "Bookmarks Bar"),
                ("n8n Workflow Platform", "https://n8n.io", "Bookmarks Bar"),
                ("Rust Language", "https://www.rust-lang.org", "Bookmarks Bar"),
                ("Brave Search", "https://search.brave.com", "Bookmarks Bar"),
                ("GitHub", "https://github.com", "Bookmarks Bar"),
                ("Chrome Web Store", "https://chromewebstore.google.com", "Extensions"),
                ("Edge Add-ons", "https://microsoftedge.microsoft.com/addons", "Extensions"),
            ];
            for (title, url, folder) in defaults {
                conn.execute(
                    "INSERT OR IGNORE INTO bookmarks (title, url, folder, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![title, url, folder, now],
                )
                .map_err(|e| e.to_string())?;
            }
        }

        let node_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM canvas_nodes", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if node_count == 0 {
            let nodes = [
                ("node-n8n", "n8n.io", "https://n8n.io", "Automation", 700.0_f32, 70.0_f32, "#EA4B71"),
                ("node-github", "GitHub", "https://github.com", "Developer", 700.0_f32, 205.0_f32, "#FF6D5A"),
                ("node-rust", "docs.rs / Rust", "https://docs.rs", "Documentation", 700.0_f32, 340.0_f32, "#F59E0B"),
                ("node-cws", "Chrome Web Store", "https://chromewebstore.google.com", "Extensions", 980.0_f32, 135.0_f32, "#29CC7A"),
                ("node-ddg", "DuckDuckGo", "https://duckduckgo.com", "Private Search", 980.0_f32, 275.0_f32, "#38BDF8"),
            ];
            for (id, title, url, cat, x, y, color) in nodes {
                conn.execute(
                    "INSERT OR IGNORE INTO canvas_nodes (id, title, url, category, x, y, color_hex) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, title, url, cat, x, y, color],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    // --- Bookmarks ---

    pub fn list_bookmarks(&self) -> Vec<Bookmark> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, title, url, folder, created_at FROM bookmarks ORDER BY id ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(Bookmark {
                id: row.get(0)?,
                title: row.get(1)?,
                url: row.get(2)?,
                folder: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM bookmarks WHERE url = ?1 LIMIT 1",
            params![url],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false)
    }

    pub fn upsert_bookmark(&self, title: &str, url: &str, folder: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO bookmarks (title, url, folder, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET title = excluded.title, folder = excluded.folder",
            params![title, url, folder, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_bookmark_by_url(&self, url: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM bookmarks WHERE url = ?1", params![url])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_bookmark(&self, id: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM bookmarks WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- History ---

    pub fn record_history(&self, title: &str, url: &str) -> Result<(), String> {
        if url.is_empty()
            || url.starts_with("rust://")
            || url.starts_with("flow://")
            || url.starts_with("about:")
        {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let clean_title = if title.trim().is_empty() { url } else { title };
        conn.execute(
            "INSERT INTO history (title, url, visited_at, visit_count) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(url) DO UPDATE SET
                title = CASE WHEN length(excluded.title) > 0 THEN excluded.title ELSE history.title END,
                visited_at = excluded.visited_at,
                visit_count = history.visit_count + 1",
            params![clean_title, url, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_history(&self, search: &str, limit: usize) -> Vec<HistoryEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let pattern = format!("%{}%", search.trim());
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, title, url, visited_at, visit_count
             FROM history
             WHERE title LIKE ?1 OR url LIKE ?1
             ORDER BY visited_at DESC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![pattern, limit as i64], |row| {
            Ok(HistoryEntry {
                id: row.get(0)?,
                title: row.get(1)?,
                url: row.get(2)?,
                visited_at: row.get(3)?,
                visit_count: row.get(4)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn clear_history(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM history", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Downloads ---

    pub fn insert_download(&self, filename: &str, url: &str, path: &str) -> Result<i64, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO downloads (filename, url, path, status, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![filename, url, path, DownloadStatus::InProgress.as_str(), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(conn.last_insert_rowid())
    }

    pub fn complete_download(
        &self,
        url: &str,
        path: Option<&str>,
        success: bool,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let status = if success {
            DownloadStatus::Completed.as_str()
        } else {
            DownloadStatus::Failed.as_str()
        };
        let valid_path = path.map(str::trim).filter(|p| !p.is_empty());
        if let Some(p) = valid_path {
            let new_filename = std::path::Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty());
            if let Some(fname) = new_filename {
                conn.execute(
                    "UPDATE downloads SET status = ?1, path = ?2, filename = ?3, finished_at = ?4
                     WHERE id = (SELECT id FROM downloads WHERE url = ?5 ORDER BY id DESC LIMIT 1)",
                    params![status, p, fname, now, url],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE downloads SET status = ?1, path = ?2, finished_at = ?3
                     WHERE id = (SELECT id FROM downloads WHERE url = ?4 ORDER BY id DESC LIMIT 1)",
                    params![status, p, now, url],
                )
                .map_err(|e| e.to_string())?;
            }
        } else {
            conn.execute(
                "UPDATE downloads SET status = ?1, finished_at = ?2
                 WHERE id = (SELECT id FROM downloads WHERE url = ?3 ORDER BY id DESC LIMIT 1)",
                params![status, now, url],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn complete_download_by_id(
        &self,
        db_id: i64,
        path: Option<&str>,
        success: bool,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let status = if success {
            DownloadStatus::Completed.as_str()
        } else {
            DownloadStatus::Failed.as_str()
        };
        let valid_path = path.map(str::trim).filter(|p| !p.is_empty());
        if let Some(p) = valid_path {
            let new_filename = std::path::Path::new(p)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty());
            if let Some(fname) = new_filename {
                conn.execute(
                    "UPDATE downloads SET status = ?1, path = ?2, filename = ?3, finished_at = ?4 WHERE id = ?5",
                    params![status, p, fname, now, db_id],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE downloads SET status = ?1, path = ?2, finished_at = ?3 WHERE id = ?4",
                    params![status, p, now, db_id],
                )
                .map_err(|e| e.to_string())?;
            }
        } else {
            conn.execute(
                "UPDATE downloads SET status = ?1, finished_at = ?2 WHERE id = ?3",
                params![status, now, db_id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn mark_stale_in_progress_downloads_failed(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE downloads SET status = ?1, finished_at = COALESCE(finished_at, ?2)
             WHERE status = ?3",
            params![
                DownloadStatus::Failed.as_str(),
                now,
                DownloadStatus::InProgress.as_str()
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_downloads(&self) -> Vec<DownloadEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, filename, url, path, status, started_at, finished_at
             FROM downloads ORDER BY id DESC LIMIT 200",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            let status_str: String = row.get(4)?;
            Ok(DownloadEntry {
                id: row.get(0)?,
                filename: row.get(1)?,
                url: row.get(2)?,
                path: row.get(3)?,
                status: DownloadStatus::from_str(&status_str),
                started_at: row.get(5)?,
                finished_at: row.get(6)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn clear_downloads(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM downloads", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Per-Site Shields ---

    pub fn load_all_site_shields(&self) -> HashMap<String, SiteShieldRule> {
        let Ok(conn) = self.conn.lock() else {
            return HashMap::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT host, shields_enabled, block_scripts, block_third_party_scripts,
                    block_third_party_cookies, https_upgrade, fingerprint_protection
             FROM site_shields",
        ) else {
            return HashMap::new();
        };
        stmt.query_map([], |row| {
            let host: String = row.get(0)?;
            let rule = SiteShieldRule {
                host: host.clone(),
                shields_enabled: row.get::<_, i64>(1)? != 0,
                block_scripts: row.get::<_, i64>(2)? != 0,
                block_third_party_scripts: row.get::<_, i64>(3)? != 0,
                block_third_party_cookies: row.get::<_, i64>(4)? != 0,
                https_upgrade: row.get::<_, i64>(5)? != 0,
                fingerprint_protection: row.get::<_, i64>(6)? != 0,
            };
            Ok((host, rule))
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn save_site_shield(&self, rule: &SiteShieldRule) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO site_shields (
                host, shields_enabled, block_scripts, block_third_party_scripts,
                block_third_party_cookies, https_upgrade, fingerprint_protection
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(host) DO UPDATE SET
                shields_enabled = excluded.shields_enabled,
                block_scripts = excluded.block_scripts,
                block_third_party_scripts = excluded.block_third_party_scripts,
                block_third_party_cookies = excluded.block_third_party_cookies,
                https_upgrade = excluded.https_upgrade,
                fingerprint_protection = excluded.fingerprint_protection",
            params![
                rule.host,
                rule.shields_enabled as i64,
                rule.block_scripts as i64,
                rule.block_third_party_scripts as i64,
                rule.block_third_party_cookies as i64,
                rule.https_upgrade as i64,
                rule.fingerprint_protection as i64,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Custom Adblock Filters ---

    pub fn list_custom_filters(&self) -> Vec<CustomFilterRule> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, rule, enabled, created_at FROM custom_filters ORDER BY id DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(CustomFilterRule {
                id: row.get(0)?,
                rule: row.get(1)?,
                enabled: row.get::<_, i64>(2)? != 0,
                created_at: row.get(3)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn add_custom_filter(&self, rule: &str) -> Result<(), String> {
        let trimmed = rule.trim();
        if trimmed.is_empty() {
            return Err("Filter rule cannot be empty".to_string());
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR IGNORE INTO custom_filters (rule, enabled, created_at) VALUES (?1, 1, ?2)",
            params![trimmed, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn toggle_custom_filter(&self, id: i64, enabled: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE custom_filters SET enabled = ?1 WHERE id = ?2",
            params![enabled as i64, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_custom_filter(&self, id: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM custom_filters WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Password Vault (Metadata in SQLite, Secret in Windows Credential Manager) ---

    fn keyring_account(origin: &str, username: &str) -> String {
        format!("{origin}::{username}")
    }

    pub fn save_password(
        &self,
        origin: &str,
        username: &str,
        password: &str,
        label: &str,
    ) -> Result<(), String> {
        let origin = origin.trim();
        let username = username.trim();
        if origin.is_empty() || username.is_empty() || password.is_empty() {
            return Err("Origin, username, and password are required".to_string());
        }
        let account = Self::keyring_account(origin, username);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| format!("keyring init error: {e}"))?;
        entry
            .set_password(password)
            .map_err(|e| format!("keyring store error: {e}"))?;

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let lbl = if label.trim().is_empty() {
            origin
        } else {
            label.trim()
        };
        conn.execute(
            "INSERT INTO password_entries (origin, username, label, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(origin, username) DO UPDATE SET label = excluded.label, updated_at = excluded.updated_at",
            params![origin, username, lbl, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_password_secret(&self, origin: &str, username: &str) -> Result<String, String> {
        let account = Self::keyring_account(origin.trim(), username.trim());
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| format!("keyring init error: {e}"))?;
        entry
            .get_password()
            .map_err(|e| format!("keyring read error: {e}"))
    }

    pub fn list_password_entries(&self) -> Vec<PasswordEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, origin, username, label, updated_at FROM password_entries ORDER BY updated_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(PasswordEntry {
                id: row.get(0)?,
                origin: row.get(1)?,
                username: row.get(2)?,
                label: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    #[allow(dead_code)]
    pub fn find_passwords_for_host(&self, host: &str) -> Vec<PasswordEntry> {
        let host_lower = host.trim().to_ascii_lowercase();
        if host_lower.is_empty() {
            return Vec::new();
        }
        self.list_password_entries()
            .into_iter()
            .filter(|e| {
                let o = e.origin.to_ascii_lowercase();
                o == host_lower || o.ends_with(&format!(".{host_lower}")) || host_lower.ends_with(&format!(".{o}"))
            })
            .collect()
    }

    pub fn delete_password(&self, id: i64, origin: &str, username: &str) -> Result<(), String> {
        let account = Self::keyring_account(origin.trim(), username.trim());
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &account) {
            let _ = entry.delete_credential();
        }
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM password_entries WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Interactive New-Tab Canvas Nodes ---

    pub fn list_canvas_nodes(&self) -> Vec<CanvasNodeData> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, title, url, category, x, y, color_hex FROM canvas_nodes",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(CanvasNodeData {
                id: row.get(0)?,
                title: row.get(1)?,
                url: row.get(2)?,
                category: row.get(3)?,
                x: row.get(4)?,
                y: row.get(5)?,
                color_hex: row.get(6)?,
            })
        })
        .ok()
        .map(|iter| iter.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn upsert_canvas_node(&self, node: &CanvasNodeData) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO canvas_nodes (id, title, url, category, x, y, color_hex)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                url = excluded.url,
                category = excluded.category,
                x = excluded.x,
                y = excluded.y,
                color_hex = excluded.color_hex",
            params![
                node.id,
                node.title,
                node.url,
                node.category,
                node.x,
                node.y,
                node.color_hex
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_canvas_node(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM canvas_nodes WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Settings & Profile Sync ---

    pub fn load_settings(&self) -> BrowserSettings {
        let Ok(conn) = self.conn.lock() else {
            return BrowserSettings::default();
        };
        let mut settings = BrowserSettings::default();
        let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") else {
            return settings;
        };
        let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) else {
            return settings;
        };
        for item in rows.flatten() {
            match item.0.as_str() {
                "search_engine" => settings.search_engine = SearchEngine::from_str(&item.1),
                "https_only" => settings.https_only = item.1 == "true",
                "fingerprint_protection" => settings.fingerprint_protection = item.1 == "true",
                "block_third_party_cookies" => settings.block_third_party_cookies = item.1 == "true",
                "show_bookmarks_bar" => settings.show_bookmarks_bar = item.1 == "true",
                "tab_sleep_minutes" => {
                    if let Ok(m) = item.1.parse::<u32>() {
                        settings.tab_sleep_minutes = m;
                    }
                }
                "home_url" => {
                    let trimmed = item.1.trim();
                    settings.home_url = if trimmed.is_empty()
                        || trimmed.eq_ignore_ascii_case("rust://newtab")
                        || trimmed.eq_ignore_ascii_case("flow://newtab")
                    {
                        DEFAULT_HOME_URL.to_string()
                    } else {
                        trimmed.to_string()
                    };
                }
                "theme_mode" => settings.theme_mode = ThemeMode::from_str(&item.1),
                "restore_last_session" => settings.restore_last_session = item.1 == "true",
                "pinned_extensions" => {
                    settings.pinned_extensions =
                        serde_json::from_str::<Vec<String>>(&item.1).unwrap_or_default();
                }
                "last_filter_update" => {
                    settings.last_filter_update = if item.1.is_empty() { None } else { Some(item.1) }
                }
                "google_drive_sync" => {
                    settings.google_drive_sync =
                        serde_json::from_str::<GoogleDriveSyncConfig>(&item.1).unwrap_or_default();
                }
                "download_accelerator_enabled" => {
                    settings.download_accelerator_enabled = item.1 != "false";
                }
                "download_accelerator_connections" => {
                    if let Ok(n) = item.1.parse::<u8>() {
                        settings.download_accelerator_connections = n.clamp(2, 16);
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn save_settings(&self, settings: &BrowserSettings) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let pairs = [
            ("search_engine", settings.search_engine.as_str().to_string()),
            ("https_only", settings.https_only.to_string()),
            ("fingerprint_protection", settings.fingerprint_protection.to_string()),
            ("block_third_party_cookies", settings.block_third_party_cookies.to_string()),
            ("show_bookmarks_bar", settings.show_bookmarks_bar.to_string()),
            ("tab_sleep_minutes", settings.tab_sleep_minutes.to_string()),
            ("home_url", settings.home_url.clone()),
            ("theme_mode", settings.theme_mode.as_str().to_string()),
            ("restore_last_session", settings.restore_last_session.to_string()),
            (
                "pinned_extensions",
                serde_json::to_string(&settings.pinned_extensions).unwrap_or_else(|_| "[]".into()),
            ),
            (
                "last_filter_update",
                settings.last_filter_update.clone().unwrap_or_default(),
            ),
            (
                "google_drive_sync",
                serde_json::to_string(&settings.google_drive_sync).unwrap_or_else(|_| "{}".into()),
            ),
            (
                "download_accelerator_enabled",
                settings.download_accelerator_enabled.to_string(),
            ),
            (
                "download_accelerator_connections",
                settings
                    .download_accelerator_connections
                    .clamp(2, 16)
                    .to_string(),
            ),
        ];
        for (k, v) in pairs {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn save_session_tabs(&self, tabs: &[SessionTabRecord]) -> Result<(), String> {
        let json = serde_json::to_string(tabs).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params!["last_session_tabs", json],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_session_tabs(&self) -> Vec<SessionTabRecord> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'last_session_tabs'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(json) = raw else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<SessionTabRecord>>(&json)
            .unwrap_or_default()
            .into_iter()
            .filter(|rec| !rec.url.trim().is_empty())
            .collect()
    }

    pub fn export_profile_bundle(&self) -> ProfileSyncBundle {
        let shields: Vec<SiteShieldRule> = self.load_all_site_shields().into_values().collect();
        ProfileSyncBundle {
            exported_at: Utc::now().to_rfc3339(),
            settings: self.load_settings(),
            bookmarks: self.list_bookmarks(),
            site_shields: shields,
            custom_filters: self.list_custom_filters(),
            canvas_nodes: self.list_canvas_nodes(),
        }
    }

    pub fn import_profile_bundle(&self, json_str: &str) -> Result<(), String> {
        let bundle: ProfileSyncBundle =
            serde_json::from_str(json_str).map_err(|e| format!("Invalid sync JSON: {e}"))?;
        self.save_settings(&bundle.settings)?;
        for bm in &bundle.bookmarks {
            let _ = self.upsert_bookmark(&bm.title, &bm.url, &bm.folder);
        }
        for sh in &bundle.site_shields {
            let _ = self.save_site_shield(sh);
        }
        for cf in &bundle.custom_filters {
            let _ = self.add_custom_filter(&cf.rule);
        }
        for node in &bundle.canvas_nodes {
            let _ = self.upsert_canvas_node(node);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> Database {
        let dir = std::env::temp_dir().join(format!(
            "nodeflow_test_{tag}_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Database::open_in_dir(dir).expect("temp db should open")
    }

    #[test]
    fn bookmarks_history_downloads_and_shields_roundtrip() {
        let db = temp_db("roundtrip");
        db.upsert_bookmark("Example", "https://example.com", "Dev")
            .unwrap();
        assert!(db.is_bookmarked("https://example.com"));
        db.delete_bookmark_by_url("https://example.com").unwrap();
        assert!(!db.is_bookmarked("https://example.com"));

        db.record_history("Test Page", "https://example.org/docs").unwrap();
        db.record_history("Test Page Updated", "https://example.org/docs").unwrap();
        let hist = db.list_history("example.org", 20);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].visit_count, 2);
        assert_eq!(hist[0].title, "Test Page Updated");

        db.insert_download("archive.zip", "https://example.org/archive.zip", "C:\\Downloads\\archive.zip")
            .unwrap();
        db.complete_download("https://example.org/archive.zip", None, true)
            .unwrap();
        let dls = db.list_downloads();
        assert_eq!(dls.len(), 1);
        assert_eq!(dls[0].status, DownloadStatus::Completed);

        let mut shield = SiteShieldRule::default_for_host("news.site", &BrowserSettings::default());
        shield.block_scripts = true;
        db.save_site_shield(&shield).unwrap();
        let loaded = db.load_all_site_shields();
        assert!(loaded.get("news.site").unwrap().block_scripts);
    }

    #[test]
    fn profile_export_and_import_works() {
        let db1 = temp_db("sync1");
        db1.upsert_bookmark("Synced", "https://synced.example.com", "Sync")
            .unwrap();
        let json = serde_json::to_string_pretty(&db1.export_profile_bundle()).unwrap();

        let db2 = temp_db("sync2");
        db2.import_profile_bundle(&json).unwrap();
        assert!(db2.is_bookmarked("https://synced.example.com"));
    }

    #[test]
    fn theme_mode_and_google_home_settings_roundtrip() {
        let db = temp_db("theme_home");
        let mut settings = db.load_settings();
        assert_eq!(settings.home_url, DEFAULT_HOME_URL);
        assert_eq!(settings.theme_mode, ThemeMode::System);
        assert_eq!(settings.search_engine, SearchEngine::Google);
        assert_eq!(
            SearchEngine::Google.search_url("rust browser"),
            "https://www.google.co.id/search?q=rust+browser"
        );

        settings.theme_mode = ThemeMode::Light;
        db.save_settings(&settings).unwrap();
        let reloaded = db.load_settings();
        assert_eq!(reloaded.theme_mode, ThemeMode::Light);

        settings.theme_mode = ThemeMode::Dark;
        db.save_settings(&settings).unwrap();
        assert_eq!(db.load_settings().theme_mode, ThemeMode::Dark);
    }

    #[test]
    fn restore_last_session_and_session_tabs_roundtrip() {
        let db = temp_db("session_restore");
        let mut settings = db.load_settings();
        assert!(!settings.restore_last_session);

        settings.restore_last_session = true;
        db.save_settings(&settings).unwrap();
        assert!(db.load_settings().restore_last_session);

        let sample = vec![
            SessionTabRecord {
                url: "https://example.com".to_string(),
                title: "Example".to_string(),
                pinned: true,
                active: false,
                group_name: None,
                group_color: None,
                group_icon: None,
            },
            SessionTabRecord {
                url: "https://www.rust-lang.org/".to_string(),
                title: "Rust".to_string(),
                pinned: false,
                active: true,
                group_name: Some("Research".to_string()),
                group_color: Some("#3B82F6".to_string()),
                group_icon: Some("code".to_string()),
            },
        ];
        db.save_session_tabs(&sample).unwrap();

        // Saving unrelated settings must preserve last_session_tabs.
        settings.tab_sleep_minutes = 15;
        db.save_settings(&settings).unwrap();

        let loaded = db.load_session_tabs();
        assert_eq!(loaded, sample);
    }

    #[test]
    fn bookmarks_bar_hidden_migration_and_pinned_extensions_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "nodeflow_test_bm_hide_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let db = Database::open_in_dir(dir.clone()).unwrap();
            let mut s = db.load_settings();
            assert!(!s.show_bookmarks_bar);
            assert!(s.pinned_extensions.is_empty());

            // Simulate user re-enabling bookmarks bar and pinning an extension
            s.show_bookmarks_bar = true;
            s.pinned_extensions = vec!["securetunnel-vpn".to_string()];
            db.save_settings(&s).unwrap();
        }
        // Reopening must respect the user's choice now that migration has run
        let db2 = Database::open_in_dir(dir.clone()).unwrap();
        let s2 = db2.load_settings();
        assert!(s2.show_bookmarks_bar);
        assert_eq!(s2.pinned_extensions, vec!["securetunnel-vpn".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn google_drive_sync_config_roundtrips_in_settings() {
        let db = temp_db("drive_sync_cfg");
        let mut s = db.load_settings();
        assert_eq!(s.google_drive_sync.mode, DriveSyncMode::CloudApi);
        assert_eq!(s.google_drive_sync.effective_folder_name(), "RustBrowser");
        assert_eq!(
            s.google_drive_sync.effective_file_name(),
            "rustbrowser-tabs-sync.json"
        );

        s.google_drive_sync.mode = DriveSyncMode::DesktopFolder;
        s.google_drive_sync.oauth_client_id = "123.apps.googleusercontent.com".to_string();
        s.google_drive_sync.folder_name = "MyTabs".to_string();
        s.google_drive_sync.local_drive_dir = r"G:\My Drive\MyTabs".to_string();
        s.google_drive_sync.last_synced_tab_count = 12;
        s.google_drive_sync.last_synced_group_count = 3;
        db.save_settings(&s).unwrap();

        let loaded = db.load_settings();
        assert_eq!(loaded.google_drive_sync, s.google_drive_sync);
    }

    #[test]
    fn download_accelerator_settings_roundtrip() {
        let db = temp_db("dl_accel_cfg");
        let mut s = db.load_settings();
        assert!(s.download_accelerator_enabled);
        assert_eq!(s.download_accelerator_connections, 8);

        s.download_accelerator_enabled = false;
        s.download_accelerator_connections = 16;
        db.save_settings(&s).unwrap();

        let loaded = db.load_settings();
        assert!(!loaded.download_accelerator_enabled);
        assert_eq!(loaded.download_accelerator_connections, 16);
    }
}
