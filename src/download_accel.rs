//! Multi-connection segmented HTTP download accelerator (IDM/FDM-style):
//! - Probes target URLs with `GET Range: bytes=0-0` (preserving WebView2 cookies, Referer & User-Agent)
//! - Splits Range-capable downloads (`>= 1 MB`) into adaptive work-stealing chunks across `N` parallel
//!   HTTP/TLS Keep-Alive workers writing lock-free via positional I/O (`seek_write`)
//! - Supports live Pause, Resume (from exact byte offset), Cancel, retry with backoff, and atomic
//!   `.rbpart` -> final file verification so downloaded files are never corrupted or empty

use crate::webview_bridge::{BrowserEvent, release_reserved_download_path};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Minimum file size (1 MB) before spawning multi-connection acceleration; smaller files finish
/// faster directly on WebView2's already-open socket.
pub const MIN_ACCEL_BYTES: u64 = 1_048_576;
pub const DEFAULT_ACCEL_CONNECTIONS: u8 = 8;

/// Shared live configuration read by `attach_download_handler` whenever a new download begins.
#[derive(Clone)]
pub struct DownloadAccelConfig {
    enabled: Arc<AtomicBool>,
    connections: Arc<AtomicU8>,
}

impl DownloadAccelConfig {
    pub fn new(enabled: bool, connections: u8) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            connections: Arc::new(AtomicU8::new(sanitize_connections(connections))),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn connections(&self) -> u8 {
        sanitize_connections(self.connections.load(Ordering::Relaxed))
    }

    pub fn update(&self, enabled: bool, connections: u8) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.connections
            .store(sanitize_connections(connections), Ordering::Relaxed);
    }
}

pub fn sanitize_connections(n: u8) -> u8 {
    n.clamp(2, 16)
}

#[derive(Debug, Clone)]
pub struct AccelProbeRequest {
    pub uri: String,
    pub referer: Option<String>,
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
    pub expected_filename: String,
}

#[derive(Debug, Clone)]
pub struct AccelProbeSuccess {
    pub final_url: String,
    pub total_bytes: u64,
    pub cookie: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
}

struct AccelControl {
    paused: AtomicBool,
    canceled: AtomicBool,
    pause_mu: Mutex<bool>,
    pause_cv: Condvar,
    tab_id: u64,
    total_bytes: u64,
    bytes_received: Arc<AtomicU64>,
    tx: Sender<BrowserEvent>,
}

impl AccelControl {
    fn wait_if_paused(&self) -> bool {
        if self.canceled.load(Ordering::Acquire) {
            return false;
        }
        if !self.paused.load(Ordering::Acquire) {
            return true;
        }
        let mut guard = self.pause_mu.lock().unwrap_or_else(|e| e.into_inner());
        while *guard && !self.canceled.load(Ordering::Acquire) {
            guard = self.pause_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        !self.canceled.load(Ordering::Acquire)
    }
}

fn active_controls() -> &'static Mutex<HashMap<u64, Arc<AccelControl>>> {
    static CONTROLS: OnceLock<Mutex<HashMap<u64, Arc<AccelControl>>>> = OnceLock::new();
    CONTROLS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn pause_accelerated_download(download_id: u64) -> bool {
    let ctrl = active_controls()
        .lock()
        .ok()
        .and_then(|m| m.get(&download_id).cloned());
    let Some(ctrl) = ctrl else {
        return false;
    };
    ctrl.paused.store(true, Ordering::Release);
    if let Ok(mut guard) = ctrl.pause_mu.lock() {
        *guard = true;
    }
    let _ = ctrl.tx.send(BrowserEvent::DownloadProgress {
        download_id,
        tab_id: ctrl.tab_id,
        bytes_received: ctrl.bytes_received.load(Ordering::Relaxed),
        total_bytes: Some(ctrl.total_bytes),
        estimated_end_time: None,
        can_resume: true,
        paused: true,
    });
    true
}

pub fn resume_accelerated_download(download_id: u64) -> bool {
    let ctrl = active_controls()
        .lock()
        .ok()
        .and_then(|m| m.get(&download_id).cloned());
    let Some(ctrl) = ctrl else {
        return false;
    };
    ctrl.paused.store(false, Ordering::Release);
    if let Ok(mut guard) = ctrl.pause_mu.lock() {
        *guard = false;
    }
    ctrl.pause_cv.notify_all();
    let _ = ctrl.tx.send(BrowserEvent::DownloadProgress {
        download_id,
        tab_id: ctrl.tab_id,
        bytes_received: ctrl.bytes_received.load(Ordering::Relaxed),
        total_bytes: Some(ctrl.total_bytes),
        estimated_end_time: None,
        can_resume: true,
        paused: false,
    });
    true
}

pub fn cancel_accelerated_download(download_id: u64) -> bool {
    let ctrl = active_controls()
        .lock()
        .ok()
        .and_then(|m| m.get(&download_id).cloned());
    let Some(ctrl) = ctrl else {
        return false;
    };
    ctrl.canceled.store(true, Ordering::Release);
    ctrl.paused.store(false, Ordering::Release);
    if let Ok(mut guard) = ctrl.pause_mu.lock() {
        *guard = false;
    }
    ctrl.pause_cv.notify_all();
    true
}

/// Parses `Content-Range: bytes 0-0/82363337` -> `Some(82363337)`.
pub fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let trimmed = header_val.trim();
    let (_, total_part) = trimmed.rsplit_once('/')?;
    let total_str = total_part.trim();
    if total_str == "*" || total_str.is_empty() {
        return None;
    }
    total_str.parse::<u64>().ok().filter(|&n| n > 0)
}

/// Plans adaptive contiguous inclusive `[start, end]` chunks for dynamic work-stealing across
/// `connections` parallel worker threads.
pub fn plan_chunks(total_bytes: u64, connections: u8) -> VecDeque<(u64, u64)> {
    let mut out = VecDeque::new();
    if total_bytes == 0 {
        return out;
    }
    let conns = u64::from(sanitize_connections(connections));
    let ideal = total_bytes / (conns * 4);
    let min_chunk = (total_bytes / conns).clamp(64 * 1024, 256 * 1024);
    let chunk_size = ideal.clamp(min_chunk, 4 * 1024 * 1024);

    let mut offset = 0u64;
    while offset < total_bytes {
        let end = (offset + chunk_size - 1).min(total_bytes - 1);
        out.push_back((offset, end));
        offset = end + 1;
    }
    out
}

fn host_of_url(u: &str) -> String {
    url::Url::parse(u)
        .ok()
        .and_then(|parsed| parsed.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn filename_looks_html(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".xhtml")
}

/// Performs a lightweight `GET Range: bytes=0-0` probe to verify that the remote server supports
/// HTTP byte ranges and reports a total size `>= MIN_ACCEL_BYTES` before cancelling WebView2.
pub fn probe_range_support(req: &AccelProbeRequest) -> Result<AccelProbeSuccess, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(4))
        .no_gzip()
        .no_deflate()
        .build()
        .map_err(|e| format!("probe client init failed: {e}"))?;

    let mut rb = client
        .get(&req.uri)
        .header("Range", "bytes=0-0")
        .header("Accept-Encoding", "identity");
    if let Some(ua) = req.user_agent.as_deref().filter(|s| !s.is_empty()) {
        rb = rb.header("User-Agent", ua);
    }
    if let Some(ref_url) = req.referer.as_deref().filter(|s| !s.is_empty()) {
        rb = rb.header("Referer", ref_url);
    }
    if let Some(cookie) = req.cookie.as_deref().filter(|s| !s.is_empty()) {
        rb = rb.header("Cookie", cookie);
    }

    let resp = rb.send().map_err(|e| format!("probe failed: {e}"))?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("server returned HTTP {}", resp.status().as_u16()));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.starts_with("text/html") && !filename_looks_html(&req.expected_filename) {
        return Err("probe returned HTML instead of downloadable payload".to_string());
    }

    let content_range = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "missing Content-Range header".to_string())?;
    let total_bytes = parse_content_range_total(content_range)
        .ok_or_else(|| format!("unparseable Content-Range: {content_range}"))?;
    if total_bytes < MIN_ACCEL_BYTES {
        return Err(format!(
            "file below acceleration threshold ({total_bytes} B)"
        ));
    }

    let final_url = resp.url().to_string();
    let orig_host = host_of_url(&req.uri);
    let final_host = host_of_url(&final_url);
    // Only forward site cookies if the final URL stays on the same origin; presigned CDN URLs
    // (GitHub release-assets, S3, Azure Blob) carry auth in query params and may reject cookies.
    let forwarded_cookie = if !orig_host.is_empty() && orig_host == final_host {
        req.cookie.clone()
    } else {
        None
    };

    Ok(AccelProbeSuccess {
        final_url,
        total_bytes,
        cookie: forwarded_cookie,
        referer: req.referer.clone(),
        user_agent: req.user_agent.clone(),
    })
}

fn part_file_path(target_path: &Path) -> PathBuf {
    let mut os = target_path.as_os_str().to_os_string();
    os.push(".rbpart");
    PathBuf::from(os)
}

#[cfg(target_os = "windows")]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_write(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "seek_write wrote 0 bytes",
            ));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.write_at(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write_at wrote 0 bytes",
            ));
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

/// Launches a multi-connection parallel segmented download on background threads, emitting the
/// exact same `BrowserEvent::DownloadStarted` / `DownloadProgress` / `DownloadCompleted` stream
/// as WebView2 downloads.
#[allow(clippy::too_many_arguments)]
pub fn start_accelerated_download(
    download_id: u64,
    tab_id: u64,
    original_uri: String,
    filename: String,
    target_path: PathBuf,
    probe: AccelProbeSuccess,
    connections: u8,
    tx: Sender<BrowserEvent>,
) {
    let worker_count = sanitize_connections(connections);
    let total_bytes = probe.total_bytes;
    let target_str = target_path.display().to_string();

    let _ = tx.send(BrowserEvent::DownloadStarted {
        download_id,
        tab_id,
        url: original_uri.clone(),
        filename: filename.clone(),
        path: target_str.clone(),
        total_bytes: Some(total_bytes),
        accelerated_streams: Some(worker_count),
    });

    let bytes_received = Arc::new(AtomicU64::new(0));
    let control = Arc::new(AccelControl {
        paused: AtomicBool::new(false),
        canceled: AtomicBool::new(false),
        pause_mu: Mutex::new(false),
        pause_cv: Condvar::new(),
        tab_id,
        total_bytes,
        bytes_received: bytes_received.clone(),
        tx: tx.clone(),
    });
    if let Ok(mut guard) = active_controls().lock() {
        guard.insert(download_id, control.clone());
    }

    std::thread::spawn(move || {
        let part_path = part_file_path(&target_path);
        let outcome: Result<(), String> = (|| {
            if let Some(parent) = target_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed creating download folder: {e}"))?;
            }
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .read(true)
                .truncate(true)
                .open(&part_path)
                .map_err(|e| format!("Failed creating part file: {e}"))?;
            file.set_len(total_bytes)
                .map_err(|e| format!("Insufficient disk space: {e}"))?;
            let shared_file = Arc::new(file);

            let chunks = plan_chunks(total_bytes, worker_count);
            let actual_workers = (worker_count as usize).min(chunks.len().max(1));
            let queue = Arc::new(Mutex::new(chunks));
            let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let last_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));

            let mut handles = Vec::with_capacity(actual_workers);
            for _ in 0..actual_workers {
                let q = queue.clone();
                let f = shared_file.clone();
                let ctrl = control.clone();
                let err_slot = first_err.clone();
                let emit_gate = last_emit.clone();
                let progress_tx = tx.clone();
                let url = probe.final_url.clone();
                let cookie = probe.cookie.clone();
                let referer = probe.referer.clone();
                let ua = probe.user_agent.clone();

                handles.push(std::thread::spawn(move || {
                    let client = match reqwest::blocking::Client::builder()
                        .connect_timeout(Duration::from_secs(15))
                        .timeout(Duration::from_secs(180))
                        .no_gzip()
                        .no_deflate()
                        .build()
                    {
                        Ok(c) => c,
                        Err(e) => {
                            set_first_error(&err_slot, format!("HTTP client error: {e}"));
                            return;
                        }
                    };

                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        if !ctrl.wait_if_paused() {
                            return;
                        }
                        if err_slot.lock().ok().is_some_and(|g| g.is_some()) {
                            return;
                        }
                        let next_chunk = {
                            let mut guard = q.lock().unwrap_or_else(|e| e.into_inner());
                            guard.pop_front()
                        };
                        let Some((mut cur, end)) = next_chunk else {
                            return;
                        };

                        let mut attempts = 0u32;
                        let mut requeued_on_pause = false;
                        while cur <= end {
                            if ctrl.canceled.load(Ordering::Acquire) {
                                return;
                            }
                            if ctrl.paused.load(Ordering::Acquire) {
                                if let Ok(mut guard) = q.lock() {
                                    guard.push_front((cur, end));
                                }
                                requeued_on_pause = true;
                                break;
                            }
                            if err_slot.lock().ok().is_some_and(|g| g.is_some()) {
                                return;
                            }

                            let range_hdr = format!("bytes={cur}-{end}");
                            let mut rb = client
                                .get(&url)
                                .header("Range", &range_hdr)
                                .header("Accept-Encoding", "identity");
                            if let Some(u) = ua.as_deref().filter(|s| !s.is_empty()) {
                                rb = rb.header("User-Agent", u);
                            }
                            if let Some(r) = referer.as_deref().filter(|s| !s.is_empty()) {
                                rb = rb.header("Referer", r);
                            }
                            if let Some(c) = cookie.as_deref().filter(|s| !s.is_empty()) {
                                rb = rb.header("Cookie", c);
                            }

                            let chunk_res: Result<bool, String> = (|| {
                                let mut resp = rb.send().map_err(|e| format!("Network error: {e}"))?;
                                if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                                    return Err(format!(
                                        "Server rejected Range request (HTTP {})",
                                        resp.status().as_u16()
                                    ));
                                }
                                loop {
                                    if ctrl.canceled.load(Ordering::Acquire) {
                                        return Ok(false);
                                    }
                                    if ctrl.paused.load(Ordering::Acquire) {
                                        if cur <= end {
                                            if let Ok(mut guard) = q.lock() {
                                                guard.push_front((cur, end));
                                            }
                                        }
                                        return Ok(true);
                                    }
                                    let remain = (end - cur + 1) as usize;
                                    let want = remain.min(buf.len());
                                    match resp.read(&mut buf[..want]) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            write_all_at(&f, &buf[..n], cur)
                                                .map_err(|e| format!("Disk write failed: {e}"))?;
                                            cur += n as u64;
                                            let total_done = ctrl
                                                .bytes_received
                                                .fetch_add(n as u64, Ordering::Relaxed)
                                                + n as u64;
                                            let should_emit = emit_gate
                                                .lock()
                                                .map(|mut t| {
                                                    if t.elapsed() >= Duration::from_millis(100)
                                                        || total_done >= total_bytes
                                                    {
                                                        *t = Instant::now();
                                                        true
                                                    } else {
                                                        false
                                                    }
                                                })
                                                .unwrap_or(false);
                                            if should_emit {
                                                let _ = progress_tx.send(
                                                    BrowserEvent::DownloadProgress {
                                                        download_id,
                                                        tab_id,
                                                        bytes_received: total_done,
                                                        total_bytes: Some(total_bytes),
                                                        estimated_end_time: None,
                                                        can_resume: true,
                                                        paused: false,
                                                    },
                                                );
                                            }
                                            if cur > end {
                                                break;
                                            }
                                        }
                                        Err(e) => return Err(format!("Stream read error: {e}")),
                                    }
                                }
                                if cur <= end {
                                    Err("Connection closed before chunk finished".to_string())
                                } else {
                                    Ok(false)
                                }
                            })();

                            match chunk_res {
                                Ok(paused_now) => {
                                    if paused_now {
                                        requeued_on_pause = true;
                                    }
                                    break;
                                }
                                Err(err) => {
                                    attempts += 1;
                                    if attempts >= 4 || ctrl.canceled.load(Ordering::Acquire) {
                                        set_first_error(&err_slot, err);
                                        return;
                                    }
                                    let backoff_ms = 300 * u64::from(attempts);
                                    std::thread::sleep(Duration::from_millis(backoff_ms));
                                }
                            }
                        }
                        if requeued_on_pause {
                            continue;
                        }
                    }
                }));
            }

            for h in handles {
                let _ = h.join();
            }

            // Close file handle before renaming `.rbpart` -> final destination.
            let _ = shared_file.sync_data();
            drop(shared_file);

            if control.canceled.load(Ordering::Acquire) {
                return Err("Cancelled".to_string());
            }
            if let Some(err) = first_err.lock().ok().and_then(|mut g| g.take()) {
                return Err(err);
            }
            let got = bytes_received.load(Ordering::Acquire);
            if got != total_bytes {
                return Err(format!(
                    "Incomplete transfer ({got} of {total_bytes} bytes received)"
                ));
            }
            if let Err(rename_err) = std::fs::rename(&part_path, &target_path) {
                std::fs::copy(&part_path, &target_path)
                    .map_err(|copy_err| format!("Failed finalizing download: {rename_err}; {copy_err}"))?;
                let _ = std::fs::remove_file(&part_path);
            }
            match std::fs::metadata(&target_path) {
                Ok(meta) if meta.len() == total_bytes && meta.len() > 0 => Ok(()),
                Ok(meta) => Err(format!(
                    "Saved file size mismatch ({} of {total_bytes} bytes)",
                    meta.len()
                )),
                Err(e) => Err(format!("Saved file missing on disk: {e}")),
            }
        })();

        if let Ok(mut guard) = active_controls().lock() {
            guard.remove(&download_id);
        }
        release_reserved_download_path(&target_str);

        let canceled = control.canceled.load(Ordering::Acquire);
        match outcome {
            Ok(()) => {
                let _ = tx.send(BrowserEvent::DownloadCompleted {
                    download_id,
                    tab_id,
                    url: original_uri,
                    path: Some(target_str),
                    bytes_received: total_bytes,
                    total_bytes: Some(total_bytes),
                    success: true,
                    canceled: false,
                    error_reason: None,
                });
            }
            Err(err) => {
                let _ = std::fs::remove_file(&part_path);
                let _ = tx.send(BrowserEvent::DownloadCompleted {
                    download_id,
                    tab_id,
                    url: original_uri,
                    path: None,
                    bytes_received: bytes_received.load(Ordering::Relaxed),
                    total_bytes: Some(total_bytes),
                    success: false,
                    canceled,
                    error_reason: Some(if canceled {
                        "Cancelled".to_string()
                    } else {
                        err
                    }),
                });
            }
        }
    });
}

fn set_first_error(slot: &Mutex<Option<String>>, msg: String) {
    if let Ok(mut guard) = slot.lock() {
        if guard.is_none() {
            *guard = Some(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_ACCEL_CONNECTIONS, MIN_ACCEL_BYTES, parse_content_range_total, plan_chunks,
        sanitize_connections,
    };

    #[test]
    fn content_range_parser_handles_valid_and_unknown_totals() {
        assert_eq!(parse_content_range_total("bytes 0-0/82363337"), Some(82_363_337));
        assert_eq!(parse_content_range_total("bytes 0-1023/2097152"), Some(2_097_152));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("bytes 0-0/0"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }

    #[test]
    fn chunk_planner_covers_entire_file_without_gaps_or_overlaps() {
        for total in [MIN_ACCEL_BYTES, 6 * 1024 * 1024, 82_363_337, 250 * 1024 * 1024] {
            for conns in [2u8, 4, DEFAULT_ACCEL_CONNECTIONS, 16] {
                let chunks = plan_chunks(total, conns);
                assert!(!chunks.is_empty());
                assert!(chunks.len() >= usize::from(conns));
                let mut expected_start = 0u64;
                for (start, end) in chunks {
                    assert_eq!(start, expected_start);
                    assert!(end >= start);
                    expected_start = end + 1;
                }
                assert_eq!(expected_start, total);
            }
        }
        assert_eq!(sanitize_connections(0), 2);
        assert_eq!(sanitize_connections(99), 16);
    }
}
