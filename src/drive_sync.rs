//! Manual Google Drive tab sync for RustBrowser.
//!
//! Supports two complementary sync backends sharing the same `rustbrowser-tabs-sync.json` format:
//! 1. **Google Drive API v3 (OAuth 2.0 + PKCE S256)**: RFC 8252 loopback sign-in with least-privilege
//!    `drive.file` scope, automatic token refresh, and OS-encrypted token storage via Windows
//!    Credential Manager (`keyring`).
//! 2. **Google Drive for Desktop Folder**: Zero-API-key manual sync directly to a mounted
//!    `My Drive` folder (e.g. `G:\My Drive\RustBrowser`).

use crate::storage::{DriveSyncMode, GoogleDriveSyncConfig, SessionTabRecord, TabSyncSnapshot};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

const DRIVE_KEYRING_SERVICE: &str = "RustBrowser.GoogleDrive";
const DRIVE_KEYRING_ACCOUNT: &str = "oauth_credentials";

const GOOGLE_AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_DRIVE_FILES_API: &str = "https://www.googleapis.com/drive/v3/files";
const GOOGLE_DRIVE_UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3/files";
const GOOGLE_DRIVE_ABOUT_API: &str = "https://www.googleapis.com/drive/v3/about";
const GOOGLE_DRIVE_FILE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

pub const GOOGLE_CLOUD_CREDENTIALS_URL: &str = "https://console.cloud.google.com/apis/credentials";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabRestoreStrategy {
    Merge,
    Replace,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DriveCredentials {
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_at_unix: i64,
}

impl DriveCredentials {
    pub fn has_tokens(&self) -> bool {
        !self.refresh_token.trim().is_empty() || !self.access_token.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct DriveUploadResult {
    pub folder_id: Option<String>,
    pub file_id: Option<String>,
    pub synced_at: String,
    pub tab_count: usize,
    pub group_count: usize,
    pub destination: String,
}

#[derive(Debug, Clone)]
pub struct DriveDownloadResult {
    pub folder_id: Option<String>,
    pub file_id: Option<String>,
    pub snapshot: TabSyncSnapshot,
    pub source: String,
}

pub enum DriveSyncOutcome {
    Connected {
        email: String,
        display_name: Option<String>,
    },
    Uploaded(DriveUploadResult),
    Downloaded {
        result: DriveDownloadResult,
        strategy: TabRestoreStrategy,
    },
    Error(String),
}

// --- Windows Credential Manager storage (`keyring`) ---

pub fn load_credentials() -> DriveCredentials {
    let Ok(entry) = keyring::Entry::new(DRIVE_KEYRING_SERVICE, DRIVE_KEYRING_ACCOUNT) else {
        return DriveCredentials::default();
    };
    let Ok(raw) = entry.get_password() else {
        return DriveCredentials::default();
    };
    serde_json::from_str::<DriveCredentials>(&raw).unwrap_or_default()
}

pub fn save_credentials(creds: &DriveCredentials) -> Result<(), String> {
    let entry = keyring::Entry::new(DRIVE_KEYRING_SERVICE, DRIVE_KEYRING_ACCOUNT)
        .map_err(|e| format!("Credential Manager init error: {e}"))?;
    let json = serde_json::to_string(creds)
        .map_err(|e| format!("Failed serializing OAuth credentials: {e}"))?;
    entry
        .set_password(&json)
        .map_err(|e| format!("Credential Manager save error: {e}"))
}

pub fn save_client_secret(secret: &str) -> Result<(), String> {
    let mut creds = load_credentials();
    creds.client_secret = secret.trim().to_string();
    save_credentials(&creds)
}

pub fn clear_oauth_tokens() -> Result<(), String> {
    let mut creds = load_credentials();
    creds.access_token.clear();
    creds.refresh_token.clear();
    creds.expires_at_unix = 0;
    if creds.client_secret.is_empty() {
        if let Ok(entry) = keyring::Entry::new(DRIVE_KEYRING_SERVICE, DRIVE_KEYRING_ACCOUNT) {
            let _ = entry.delete_credential();
        }
        Ok(())
    } else {
        save_credentials(&creds)
    }
}

pub fn has_stored_oauth_tokens() -> bool {
    load_credentials().has_tokens()
}

pub fn has_stored_client_secret() -> bool {
    !load_credentials().client_secret.trim().is_empty()
}

// --- Snapshot construction & parsing ---

pub fn build_tab_sync_snapshot(records: Vec<SessionTabRecord>) -> TabSyncSnapshot {
    let filtered: Vec<SessionTabRecord> = records
        .into_iter()
        .filter(|r| !r.url.trim().is_empty())
        .collect();
    let unique_groups: HashSet<String> = filtered
        .iter()
        .filter_map(|r| {
            r.group_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        })
        .collect();
    let device_name = std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Windows PC".to_string());
    TabSyncSnapshot {
        version: 1,
        synced_at: Utc::now().to_rfc3339(),
        device_name,
        tab_count: filtered.len(),
        group_count: unique_groups.len(),
        tabs: filtered,
    }
}

pub fn parse_tab_sync_snapshot(raw_json: &str) -> Result<TabSyncSnapshot, String> {
    if let Ok(mut snap) = serde_json::from_str::<TabSyncSnapshot>(raw_json) {
        snap.tabs.retain(|t| !t.url.trim().is_empty());
        snap.tab_count = snap.tabs.len();
        let groups: HashSet<&str> = snap
            .tabs
            .iter()
            .filter_map(|t| t.group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .collect();
        snap.group_count = groups.len();
        return Ok(snap);
    }
    if let Ok(records) = serde_json::from_str::<Vec<SessionTabRecord>>(raw_json) {
        return Ok(build_tab_sync_snapshot(records));
    }
    Err("Invalid tab sync JSON format".to_string())
}

// --- Google OAuth client JSON import ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedOAuthClient {
    pub client_id: String,
    pub client_secret: String,
}

pub fn parse_google_oauth_client_json(raw: &str) -> Result<ParsedOAuthClient, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid JSON file: {e}"))?;
    let section = val
        .get("installed")
        .or_else(|| val.get("web"))
        .unwrap_or(&val);
    let client_id = section
        .get("client_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if client_id.is_empty() {
        return Err(
            "JSON does not contain an OAuth `client_id` (download a Desktop app OAuth JSON from Google Cloud Console)"
                .to_string(),
        );
    }
    let client_secret = section
        .get("client_secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Ok(ParsedOAuthClient {
        client_id: client_id.to_string(),
        client_secret,
    })
}

// --- PKCE S256 & OAuth URL / Callback Helpers ---

pub fn generate_pkce_pair() -> Result<(String, String), String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("CSPRNG error: {e}"))?;
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = compute_pkce_s256_challenge(&verifier);
    Ok((verifier, challenge))
}

pub fn compute_pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn generate_oauth_state() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("CSPRNG error: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn build_google_auth_url(
    client_id: &str,
    redirect_uri: &str,
    code_challenge: &str,
    state: &str,
) -> Result<String, String> {
    let url = Url::parse_with_params(
        GOOGLE_AUTH_ENDPOINT,
        &[
            ("client_id", client_id.trim()),
            ("redirect_uri", redirect_uri),
            ("response_type", "code"),
            ("scope", GOOGLE_DRIVE_FILE_SCOPE),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("code_challenge", code_challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
        ],
    )
    .map_err(|e| format!("Failed building OAuth URL: {e}"))?;
    Ok(url.into())
}

pub fn parse_oauth_callback_request(http_request: &str) -> Result<(String, String), String> {
    let first_line = http_request.lines().next().unwrap_or("");
    let target = first_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "Malformed OAuth callback HTTP request".to_string())?;
    let parsed = Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|e| format!("Malformed OAuth callback URI: {e}"))?;

    let mut code = None;
    let mut state = None;
    let mut error = None;
    let mut error_desc = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => error_desc = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = error {
        return Err(match error_desc {
            Some(desc) if !desc.is_empty() => format!("Google sign-in denied: {err} ({desc})"),
            _ => format!("Google sign-in denied: {err}"),
        });
    }
    match (code, state) {
        (Some(c), Some(s)) if !c.is_empty() && !s.is_empty() => Ok((c, s)),
        _ => Err("OAuth callback did not include authorization code and state".to_string()),
    }
}

pub fn escape_drive_query_literal(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

pub fn build_drive_multipart_body(
    metadata_json: &str,
    content_json: &str,
    boundary: &str,
) -> String {
    format!(
        "--{boundary}\r\n\
         Content-Type: application/json; charset=UTF-8\r\n\r\n\
         {metadata_json}\r\n\
         --{boundary}\r\n\
         Content-Type: application/json; charset=UTF-8\r\n\r\n\
         {content_json}\r\n\
         --{boundary}--\r\n"
    )
}

// --- Google Drive API v3 HTTP Client ---

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("RustBrowser/0.1 (GoogleDriveSync)")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

#[derive(Deserialize)]
struct GoogleTokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct DriveAboutResponse {
    user: Option<DriveAboutUser>,
}

#[derive(Deserialize)]
struct DriveAboutUser {
    #[serde(rename = "emailAddress", default)]
    email_address: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct DriveFileRef {
    id: String,
    #[serde(default)]
    trashed: bool,
}

#[derive(Deserialize)]
struct DriveFileList {
    #[serde(default)]
    files: Vec<DriveFileRef>,
}

fn summarize_google_http_error(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = v
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(|m| m.as_str())
        {
            if let Some(desc) = v.get("error_description").and_then(|d| d.as_str()) {
                return format!("Google API {status}: {msg} ({desc})");
            }
            return format!("Google API {status}: {msg}");
        }
    }
    let snippet: String = body.trim().chars().take(180).collect();
    if snippet.is_empty() {
        format!("Google API returned HTTP {status}")
    } else {
        format!("Google API {status}: {snippet}")
    }
}

/// Runs the interactive loopback OAuth 2.0 + PKCE flow in the system browser,
/// saves encrypted tokens to Windows Credential Manager, and returns the connected account info.
pub fn run_google_oauth_connect(
    client_id: &str,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(String, Option<String>), String> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err(
            "Enter your Google OAuth Client ID (or import credentials.json) first.".to_string(),
        );
    }

    let (code_verifier, code_challenge) = generate_pkce_pair()?;
    let expected_state = generate_oauth_state()?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed starting local OAuth callback server: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Failed configuring OAuth listener: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading local OAuth port: {e}"))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let auth_url = build_google_auth_url(client_id, &redirect_uri, &code_challenge, &expected_state)?;

    open::that(&auth_url)
        .map_err(|e| format!("Failed launching browser for Google sign-in: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(180);
    let (auth_code, received_state) = loop {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err("Google sign-in cancelled.".to_string());
        }
        if Instant::now() >= deadline {
            return Err("Google sign-in timed out after 3 minutes. Please try again.".to_string());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                // Ignore browser favicon requests while waiting for `/callback`.
                if req.starts_with("GET /favicon") {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let parsed = parse_oauth_callback_request(&req);
                let (status_line, page_title, page_msg, accent) = match &parsed {
                    Ok((_, st)) if st == &expected_state => (
                        "HTTP/1.1 200 OK",
                        "Connected to Google Drive",
                        "RustBrowser is now linked to your Google Drive. You can close this tab and return to RustBrowser.",
                        "#10B981",
                    ),
                    Ok(_) => (
                        "HTTP/1.1 400 Bad Request",
                        "Security Check Failed",
                        "OAuth state mismatch. Please retry sign-in from RustBrowser.",
                        "#EF4444",
                    ),
                    Err(msg) => (
                        "HTTP/1.1 400 Bad Request",
                        "Sign-In Not Completed",
                        msg.as_str(),
                        "#EF4444",
                    ),
                };
                let html = format!(
                    "<!doctype html><html><head><meta charset='utf-8'><title>{page_title}</title>\
                     <style>body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
                     background:#0F0C19;color:#F5F4F8;font-family:'Segoe UI',system-ui,sans-serif;}}\
                     .card{{max-width:440px;padding:28px 32px;border-radius:14px;background:#1A142B;\
                     border:1px solid #31294B;box-shadow:0 20px 50px rgba(0,0,0,0.45);text-align:center;}}\
                     .dot{{width:14px;height:14px;border-radius:50%;background:{accent};margin:0 auto 14px;}}\
                     h1{{font-size:19px;margin:0 0 10px;}}p{{font-size:13.5px;color:#B8B2CA;line-height:1.5;margin:0;}}\
                     </style></head><body><div class='card'><div class='dot'></div><h1>{page_title}</h1>\
                     <p>{page_msg}</p></div></body></html>"
                );
                let resp = format!(
                    "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                    html.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();

                let (code, state) = parsed?;
                break (code, state);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("Local OAuth callback error: {e}")),
        }
    };

    if received_state != expected_state {
        return Err("OAuth CSRF state mismatch — please try connecting again.".to_string());
    }

    let mut creds = load_credentials();
    let client = http_client()?;
    let mut form: Vec<(&str, &str)> = vec![
        ("code", &auth_code),
        ("client_id", client_id),
        ("redirect_uri", &redirect_uri),
        ("grant_type", "authorization_code"),
        ("code_verifier", &code_verifier),
    ];
    let secret_trimmed = creds.client_secret.trim().to_string();
    if !secret_trimmed.is_empty() {
        form.push(("client_secret", &secret_trimmed));
    }

    let resp = client
        .post(GOOGLE_TOKEN_ENDPOINT)
        .form(&form)
        .send()
        .map_err(|e| format!("Token exchange network error: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .map_err(|e| format!("Token exchange read error: {e}"))?;
    if !status.is_success() {
        return Err(summarize_google_http_error(status, &body));
    }

    let tok: GoogleTokenResponse =
        serde_json::from_str(&body).map_err(|e| format!("Invalid token JSON: {e}"))?;
    creds.access_token = tok.access_token.clone();
    if let Some(rt) = tok.refresh_token.filter(|s| !s.trim().is_empty()) {
        creds.refresh_token = rt;
    }
    creds.expires_at_unix = Utc::now().timestamp() + tok.expires_in.max(60);
    save_credentials(&creds)?;

    // Fetch signed-in user info using the drive.file scope
    let about_resp = client
        .get(GOOGLE_DRIVE_ABOUT_API)
        .query(&[("fields", "user(emailAddress,displayName)")])
        .bearer_auth(&creds.access_token)
        .send();

    let (email, display_name) = match about_resp {
        Ok(r) if r.status().is_success() => r
            .text()
            .ok()
            .and_then(|t| serde_json::from_str::<DriveAboutResponse>(&t).ok())
            .and_then(|a| a.user)
            .map(|u| (u.email_address, u.display_name))
            .unwrap_or_else(|| ("Google Account Connected".to_string(), None)),
        _ => ("Google Account Connected".to_string(), None),
    };

    Ok((email, display_name))
}

fn ensure_valid_access_token(
    client: &reqwest::blocking::Client,
    client_id: &str,
) -> Result<String, String> {
    let mut creds = load_credentials();
    let now = Utc::now().timestamp();
    if !creds.access_token.trim().is_empty() && now < creds.expires_at_unix.saturating_sub(60) {
        return Ok(creds.access_token);
    }
    if creds.refresh_token.trim().is_empty() {
        return Err("Not connected to Google Drive. Click 'Connect Google Drive' first.".to_string());
    }
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err("Google OAuth Client ID is missing.".to_string());
    }

    let refresh_tok = creds.refresh_token.trim().to_string();
    let secret = creds.client_secret.trim().to_string();
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", client_id),
        ("refresh_token", &refresh_tok),
        ("grant_type", "refresh_token"),
    ];
    if !secret.is_empty() {
        form.push(("client_secret", &secret));
    }

    let resp = client
        .post(GOOGLE_TOKEN_ENDPOINT)
        .form(&form)
        .send()
        .map_err(|e| format!("Token refresh network error: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .map_err(|e| format!("Token refresh read error: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "Session expired — reconnect Google Drive ({})",
            summarize_google_http_error(status, &body)
        ));
    }
    let tok: GoogleTokenResponse =
        serde_json::from_str(&body).map_err(|e| format!("Invalid refresh token JSON: {e}"))?;
    creds.access_token = tok.access_token.clone();
    if let Some(rt) = tok.refresh_token.filter(|s| !s.trim().is_empty()) {
        creds.refresh_token = rt;
    }
    creds.expires_at_unix = Utc::now().timestamp() + tok.expires_in.max(60);
    let _ = save_credentials(&creds);
    Ok(creds.access_token)
}

fn verify_drive_file_exists(
    client: &reqwest::blocking::Client,
    token: &str,
    file_id: &str,
) -> bool {
    let url = format!("{GOOGLE_DRIVE_FILES_API}/{file_id}");
    match client
        .get(&url)
        .query(&[("fields", "id,trashed")])
        .bearer_auth(token)
        .send()
    {
        Ok(resp) if resp.status().is_success() => resp
            .text()
            .ok()
            .and_then(|t| serde_json::from_str::<DriveFileRef>(&t).ok())
            .is_some_and(|f| !f.trashed && !f.id.is_empty()),
        _ => false,
    }
}

fn find_drive_folder(
    client: &reqwest::blocking::Client,
    token: &str,
    folder_name: &str,
    cached_id: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(id) = cached_id.map(str::trim).filter(|s| !s.is_empty()) {
        if verify_drive_file_exists(client, token, id) {
            return Ok(Some(id.to_string()));
        }
    }
    let escaped = escape_drive_query_literal(folder_name);
    let query = format!(
        "name = '{escaped}' and mimeType = 'application/vnd.google-apps.folder' and trashed = false"
    );
    let resp = client
        .get(GOOGLE_DRIVE_FILES_API)
        .query(&[
            ("q", query.as_str()),
            ("spaces", "drive"),
            ("fields", "files(id,trashed)"),
            ("pageSize", "5"),
        ])
        .bearer_auth(token)
        .send()
        .map_err(|e| format!("Google Drive search failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
    if !status.is_success() {
        return Err(summarize_google_http_error(status, &body));
    }
    let list: DriveFileList =
        serde_json::from_str(&body).map_err(|e| format!("Invalid Drive list JSON: {e}"))?;
    Ok(list.files.into_iter().find(|f| !f.trashed).map(|f| f.id))
}

fn ensure_drive_folder(
    client: &reqwest::blocking::Client,
    token: &str,
    folder_name: &str,
    cached_id: Option<&str>,
) -> Result<String, String> {
    if let Some(id) = find_drive_folder(client, token, folder_name, cached_id)? {
        return Ok(id);
    }
    let payload = serde_json::json!({
        "name": folder_name,
        "mimeType": "application/vnd.google-apps.folder"
    });
    let resp = client
        .post(GOOGLE_DRIVE_FILES_API)
        .query(&[("fields", "id")])
        .bearer_auth(token)
        .header("Content-Type", "application/json; charset=UTF-8")
        .body(payload.to_string())
        .send()
        .map_err(|e| format!("Failed creating Google Drive folder: {e}"))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
    if !status.is_success() {
        return Err(summarize_google_http_error(status, &body));
    }
    let created: DriveFileRef =
        serde_json::from_str(&body).map_err(|e| format!("Invalid folder response JSON: {e}"))?;
    Ok(created.id)
}

fn find_drive_sync_file(
    client: &reqwest::blocking::Client,
    token: &str,
    folder_id: &str,
    file_name: &str,
    cached_file_id: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(id) = cached_file_id.map(str::trim).filter(|s| !s.is_empty()) {
        if verify_drive_file_exists(client, token, id) {
            return Ok(Some(id.to_string()));
        }
    }
    let escaped_name = escape_drive_query_literal(file_name);
    let escaped_folder = escape_drive_query_literal(folder_id);
    let query = format!(
        "name = '{escaped_name}' and '{escaped_folder}' in parents and trashed = false"
    );
    let resp = client
        .get(GOOGLE_DRIVE_FILES_API)
        .query(&[
            ("q", query.as_str()),
            ("spaces", "drive"),
            ("fields", "files(id,trashed)"),
            ("orderBy", "modifiedTime desc"),
            ("pageSize", "5"),
        ])
        .bearer_auth(token)
        .send()
        .map_err(|e| format!("Google Drive file lookup failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
    if !status.is_success() {
        return Err(summarize_google_http_error(status, &body));
    }
    let list: DriveFileList =
        serde_json::from_str(&body).map_err(|e| format!("Invalid Drive file list JSON: {e}"))?;
    Ok(list.files.into_iter().find(|f| !f.trashed).map(|f| f.id))
}

// --- Google Drive for Desktop Local Folder Helpers ---

pub fn detect_google_drive_desktop_dir(folder_name: &str) -> Option<PathBuf> {
    let sub = if folder_name.trim().is_empty() {
        "RustBrowser"
    } else {
        folder_name.trim()
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    for drive in ['G', 'H', 'I', 'F', 'E', 'D'] {
        candidates.push(PathBuf::from(format!("{drive}:\\My Drive")));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(profile);
        candidates.push(base.join("Google Drive").join("My Drive"));
        candidates.push(base.join("Google Drive"));
    }
    for letter in 'J'..='Z' {
        candidates.push(PathBuf::from(format!("{letter}:\\My Drive")));
    }
    candidates
        .into_iter()
        .find(|p| p.is_dir())
        .map(|p| p.join(sub))
}

fn save_snapshot_to_local_drive_folder(
    config: &GoogleDriveSyncConfig,
    snapshot: &TabSyncSnapshot,
) -> Result<DriveUploadResult, String> {
    let dir_str = config.local_drive_dir.trim();
    if dir_str.is_empty() {
        return Err(
            "Choose your Google Drive folder first (e.g. G:\\My Drive\\RustBrowser).".to_string(),
        );
    }
    let dir = Path::new(dir_str);
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed creating folder '{}': {e}", dir.display()))?;
    let file_name = config.effective_file_name();
    let target = dir.join(&file_name);
    let tmp = dir.join(format!("{file_name}.tmp"));
    let json = serde_json::to_string_pretty(snapshot)
        .map_err(|e| format!("Failed encoding tab snapshot JSON: {e}"))?;
    std::fs::write(&tmp, json.as_bytes())
        .map_err(|e| format!("Failed writing temporary sync file: {e}"))?;
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&tmp, &target).or_else(|_| {
        std::fs::copy(&tmp, &target)
            .map(|_| ())
            .and_then(|_| std::fs::remove_file(&tmp))
    })
    .map_err(|e| format!("Failed saving sync file '{}': {e}", target.display()))?;

    Ok(DriveUploadResult {
        folder_id: None,
        file_id: None,
        synced_at: snapshot.synced_at.clone(),
        tab_count: snapshot.tab_count,
        group_count: snapshot.group_count,
        destination: target.display().to_string(),
    })
}

fn load_snapshot_from_local_drive_folder(
    config: &GoogleDriveSyncConfig,
) -> Result<DriveDownloadResult, String> {
    let dir_str = config.local_drive_dir.trim();
    if dir_str.is_empty() {
        return Err("Choose your Google Drive folder first.".to_string());
    }
    let target = Path::new(dir_str).join(config.effective_file_name());
    if !target.exists() {
        return Err(format!(
            "No tab backup found at '{}'. Click 'Save Opened Tabs' first.",
            target.display()
        ));
    }
    let raw = std::fs::read_to_string(&target)
        .map_err(|e| format!("Failed reading '{}': {e}", target.display()))?;
    let snapshot = parse_tab_sync_snapshot(&raw)?;
    Ok(DriveDownloadResult {
        folder_id: None,
        file_id: None,
        snapshot,
        source: target.display().to_string(),
    })
}

// --- Unified Manual Save & Restore Entrypoints (called on background thread) ---

pub fn save_tabs_to_google_drive(
    config: &GoogleDriveSyncConfig,
    snapshot: &TabSyncSnapshot,
) -> Result<DriveUploadResult, String> {
    match config.mode {
        DriveSyncMode::DesktopFolder => save_snapshot_to_local_drive_folder(config, snapshot),
        DriveSyncMode::CloudApi => {
            let client = http_client()?;
            let token = ensure_valid_access_token(&client, &config.oauth_client_id)?;
            let folder_name = config.effective_folder_name();
            let file_name = config.effective_file_name();
            let folder_id = ensure_drive_folder(
                &client,
                &token,
                &folder_name,
                config.remote_folder_id.as_deref(),
            )?;
            let existing_file = find_drive_sync_file(
                &client,
                &token,
                &folder_id,
                &file_name,
                config.remote_file_id.as_deref(),
            )?;
            let json = serde_json::to_string_pretty(snapshot)
                .map_err(|e| format!("Failed encoding tab snapshot JSON: {e}"))?;

            let file_id = if let Some(fid) = existing_file {
                let url = format!("{GOOGLE_DRIVE_UPLOAD_API}/{fid}");
                let resp = client
                    .patch(&url)
                    .query(&[("uploadType", "media"), ("fields", "id")])
                    .bearer_auth(&token)
                    .header("Content-Type", "application/json; charset=UTF-8")
                    .body(json)
                    .send()
                    .map_err(|e| format!("Google Drive upload error: {e}"))?;
                let status = resp.status();
                let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
                if !status.is_success() {
                    return Err(summarize_google_http_error(status, &body));
                }
                serde_json::from_str::<DriveFileRef>(&body)
                    .map(|f| f.id)
                    .unwrap_or(fid)
            } else {
                let metadata = serde_json::json!({
                    "name": file_name,
                    "parents": [folder_id],
                    "mimeType": "application/json"
                });
                let boundary = "rustbrowser_drive_sync_boundary_v1";
                let multipart = build_drive_multipart_body(&metadata.to_string(), &json, boundary);
                let resp = client
                    .post(GOOGLE_DRIVE_UPLOAD_API)
                    .query(&[("uploadType", "multipart"), ("fields", "id")])
                    .bearer_auth(&token)
                    .header(
                        "Content-Type",
                        format!("multipart/related; boundary={boundary}"),
                    )
                    .body(multipart)
                    .send()
                    .map_err(|e| format!("Google Drive create file error: {e}"))?;
                let status = resp.status();
                let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
                if !status.is_success() {
                    return Err(summarize_google_http_error(status, &body));
                }
                let created: DriveFileRef = serde_json::from_str(&body)
                    .map_err(|e| format!("Invalid Drive create response JSON: {e}"))?;
                created.id
            };

            Ok(DriveUploadResult {
                folder_id: Some(folder_id),
                file_id: Some(file_id),
                synced_at: snapshot.synced_at.clone(),
                tab_count: snapshot.tab_count,
                group_count: snapshot.group_count,
                destination: format!("Google Drive / {folder_name} / {file_name}"),
            })
        }
    }
}

pub fn load_tabs_from_google_drive(
    config: &GoogleDriveSyncConfig,
) -> Result<DriveDownloadResult, String> {
    match config.mode {
        DriveSyncMode::DesktopFolder => load_snapshot_from_local_drive_folder(config),
        DriveSyncMode::CloudApi => {
            let client = http_client()?;
            let token = ensure_valid_access_token(&client, &config.oauth_client_id)?;
            let folder_name = config.effective_folder_name();
            let file_name = config.effective_file_name();
            let Some(folder_id) = find_drive_folder(
                &client,
                &token,
                &folder_name,
                config.remote_folder_id.as_deref(),
            )?
            else {
                return Err(format!(
                    "Folder '{folder_name}' not found in Google Drive yet. Save your opened tabs first."
                ));
            };
            let Some(file_id) = find_drive_sync_file(
                &client,
                &token,
                &folder_id,
                &file_name,
                config.remote_file_id.as_deref(),
            )?
            else {
                return Err(format!(
                    "No '{file_name}' backup found in Google Drive/{folder_name}. Save your opened tabs first."
                ));
            };

            let url = format!("{GOOGLE_DRIVE_FILES_API}/{file_id}");
            let resp = client
                .get(&url)
                .query(&[("alt", "media")])
                .bearer_auth(&token)
                .send()
                .map_err(|e| format!("Google Drive download error: {e}"))?;
            let status = resp.status();
            let body = resp.text().map_err(|e| format!("Read error: {e}"))?;
            if !status.is_success() {
                return Err(summarize_google_http_error(status, &body));
            }
            let snapshot = parse_tab_sync_snapshot(&body)?;
            Ok(DriveDownloadResult {
                folder_id: Some(folder_id),
                file_id: Some(file_id),
                snapshot,
                source: format!("Google Drive / {folder_name} / {file_name}"),
            })
        }
    }
}

pub fn drive_web_url(config: &GoogleDriveSyncConfig) -> String {
    if let Some(folder_id) = config
        .remote_folder_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        format!("https://drive.google.com/drive/folders/{folder_id}")
    } else {
        "https://drive.google.com/drive/my-drive".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_matches_rfc7636_test_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(compute_pkce_s256_challenge(verifier), expected);

        let (v, c) = generate_pkce_pair().expect("pkce generation should succeed");
        assert!(v.len() >= 43);
        assert_eq!(c, compute_pkce_s256_challenge(&v));
    }

    #[test]
    fn google_oauth_client_json_parses_installed_and_web_formats() {
        let installed = r#"{
            "installed": {
                "client_id": "12345.apps.googleusercontent.com",
                "client_secret": "GOCSPX-secret-val"
            }
        }"#;
        let parsed = parse_google_oauth_client_json(installed).unwrap();
        assert_eq!(parsed.client_id, "12345.apps.googleusercontent.com");
        assert_eq!(parsed.client_secret, "GOCSPX-secret-val");

        let web = r#"{"web":{"client_id":"999.apps.googleusercontent.com"}}"#;
        let parsed_web = parse_google_oauth_client_json(web).unwrap();
        assert_eq!(parsed_web.client_id, "999.apps.googleusercontent.com");
        assert_eq!(parsed_web.client_secret, "");

        assert!(parse_google_oauth_client_json(r#"{"foo":"bar"}"#).is_err());
    }

    #[test]
    fn oauth_auth_url_and_callback_request_roundtrip() {
        let url = build_google_auth_url(
            "abc.apps.googleusercontent.com",
            "http://127.0.0.1:54321/callback",
            "challenge123",
            "stateXYZ",
        )
        .unwrap();
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        assert!(url.contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fdrive.file"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("access_type=offline"));

        let ok_req = "GET /callback?code=4%2F0AfJoh&state=stateXYZ HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let (code, state) = parse_oauth_callback_request(ok_req).unwrap();
        assert_eq!(code, "4/0AfJoh");
        assert_eq!(state, "stateXYZ");

        let err_req = "GET /callback?error=access_denied HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let err = parse_oauth_callback_request(err_req).unwrap_err();
        assert!(err.contains("access_denied"));
    }

    #[test]
    fn drive_query_escaping_and_multipart_body_format() {
        assert_eq!(escape_drive_query_literal("My 'Work' \\ Tabs"), r"My \'Work\' \\ Tabs");

        let body = build_drive_multipart_body(r#"{"name":"tabs.json"}"#, r#"{"tabs":[]}"#, "b123");
        assert!(body.contains("--b123\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n"));
        assert!(body.contains(r#"{"name":"tabs.json"}"#));
        assert!(body.contains(r#"{"tabs":[]}"#));
        assert!(body.ends_with("--b123--\r\n"));
    }

    #[test]
    fn desktop_folder_sync_saves_and_restores_tabs_and_groups() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "rustbrowser_drive_sync_test_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let cfg = GoogleDriveSyncConfig {
            mode: DriveSyncMode::DesktopFolder,
            local_drive_dir: tmp_dir.display().to_string(),
            file_name: "my-tabs".to_string(),
            ..Default::default()
        };
        let snap = build_tab_sync_snapshot(vec![
            SessionTabRecord {
                url: "https://gpui.rs/".to_string(),
                title: "GPUI".to_string(),
                pinned: true,
                active: false,
                group_name: None,
                group_color: None,
                group_icon: None,
            },
            SessionTabRecord {
                url: "https://github.com/".to_string(),
                title: "GitHub".to_string(),
                pinned: false,
                active: true,
                group_name: Some("Dev".to_string()),
                group_color: Some("#3B82F6".to_string()),
                group_icon: Some("code".to_string()),
            },
        ]);
        assert_eq!(snap.tab_count, 2);
        assert_eq!(snap.group_count, 1);

        let uploaded = save_tabs_to_google_drive(&cfg, &snap).unwrap();
        assert_eq!(uploaded.tab_count, 2);
        assert_eq!(uploaded.group_count, 1);
        assert!(tmp_dir.join("my-tabs.json").exists());

        let downloaded = load_tabs_from_google_drive(&cfg).unwrap();
        assert_eq!(downloaded.snapshot.tabs.len(), 2);
        assert_eq!(downloaded.snapshot.tabs[0].url, "https://gpui.rs/");
        assert!(downloaded.snapshot.tabs[0].pinned);
        assert_eq!(downloaded.snapshot.tabs[1].group_name.as_deref(), Some("Dev"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
