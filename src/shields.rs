//! Brave `adblock-rust` engine wrapper with FlatBuffer `.dat` caching, per-site Shields,
//! cosmetic resource extraction, HTTPS upgrade, live blocked-request stream, and remote
//! filter-list updater.

use crate::builtin_filters::{
    BUILTIN_FILTER_LIST, BUILTIN_FILTER_VERSION, REMOTE_FILTER_LISTS, SHIELDS_DOCUMENT_START_JS,
};
use crate::storage::{BrowserSettings, CustomFilterRule, SiteShieldRule};
use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use chrono::Utc;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use url::Url;

const MAX_LOG_ENTRIES: usize = 250;

#[derive(Debug, Clone)]
pub struct BlockedLogEntry {
    pub timestamp: String,
    pub host: String,
    pub blocked_url: String,
    pub resource_type: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct BlockDecision {
    pub block: bool,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct FilterUpdateReport {
    pub updated_lists: usize,
    pub total_rules_bytes: usize,
    pub timestamp: String,
    pub error: Option<String>,
}

/// Thread-safe Shields & adblock coordinator shared across UI and WebView2 request callbacks.
#[derive(Clone)]
pub struct ShieldsEngine {
    engine: Arc<RwLock<Arc<Engine>>>,
    site_rules: Arc<RwLock<HashMap<String, SiteShieldRule>>>,
    settings: Arc<RwLock<BrowserSettings>>,
    custom_filters: Arc<RwLock<Vec<String>>>,
    blocked_log: Arc<RwLock<VecDeque<BlockedLogEntry>>>,
    per_host_counts: Arc<RwLock<HashMap<String, u64>>>,
    total_blocked: Arc<RwLock<u64>>,
    data_dir: PathBuf,
}

impl ShieldsEngine {
    pub fn new(
        data_dir: &Path,
        settings: BrowserSettings,
        site_rules: HashMap<String, SiteShieldRule>,
        custom_filters: Vec<CustomFilterRule>,
    ) -> Self {
        let dat_path = data_dir.join("adblock_engine.dat");
        let active_custom: Vec<String> = custom_filters
            .into_iter()
            .filter(|f| f.enabled)
            .map(|f| f.rule)
            .collect();

        let engine = Self::load_or_build_engine(&dat_path, data_dir, &active_custom);

        Self {
            engine: Arc::new(RwLock::new(Arc::new(engine))),
            site_rules: Arc::new(RwLock::new(site_rules)),
            settings: Arc::new(RwLock::new(settings)),
            custom_filters: Arc::new(RwLock::new(active_custom)),
            blocked_log: Arc::new(RwLock::new(VecDeque::with_capacity(MAX_LOG_ENTRIES))),
            per_host_counts: Arc::new(RwLock::new(HashMap::new())),
            total_blocked: Arc::new(RwLock::new(0)),
            data_dir: data_dir.to_path_buf(),
        }
    }

    fn engine_cache_stamp(data_dir: &Path, custom_rules: &[String]) -> String {
        let remote_len = std::fs::metadata(data_dir.join("remote_filters.txt"))
            .map(|m| m.len())
            .unwrap_or(0);
        format!(
            "{BUILTIN_FILTER_VERSION}:{remote_len}:{}",
            custom_rules.join("|")
        )
    }

    fn write_engine_cache(data_dir: &Path, engine: &Engine, custom_rules: &[String]) {
        let _ = std::fs::write(data_dir.join("adblock_engine.dat"), engine.serialize());
        let stamp = Self::engine_cache_stamp(data_dir, custom_rules);
        let _ = std::fs::write(data_dir.join("adblock_engine.ver"), stamp);
    }

    fn load_or_build_engine(
        dat_path: &Path,
        data_dir: &Path,
        custom_rules: &[String],
    ) -> Engine {
        let remote_lists_path = data_dir.join("remote_filters.txt");
        let ver_path = data_dir.join("adblock_engine.ver");
        let expected_stamp = Self::engine_cache_stamp(data_dir, custom_rules);

        if std::fs::read_to_string(&ver_path).ok().as_deref() == Some(expected_stamp.as_str()) {
            if let Ok(bytes) = std::fs::read(dat_path) {
                let mut eng = Engine::default();
                if eng.deserialize(&bytes).is_ok() {
                    return eng;
                }
            }
        }
        let remote_text = std::fs::read_to_string(&remote_lists_path).unwrap_or_default();
        let eng = Self::compile_engine(BUILTIN_FILTER_LIST, &remote_text, custom_rules);
        Self::write_engine_cache(data_dir, &eng, custom_rules);
        eng
    }

    pub fn has_remote_filters(&self) -> bool {
        self.data_dir
            .join("remote_filters.txt")
            .metadata()
            .map(|m| m.len() > 1024)
            .unwrap_or(false)
    }

    pub fn is_host_shields_enabled(&self, host: &str) -> bool {
        self.get_site_rule(host).shields_enabled
    }

    pub fn document_start_script(&self) -> String {
        let mut disabled_set: HashSet<String> = HashSet::new();
        if let Ok(guard) = self.site_rules.read() {
            for r in guard.values() {
                if !r.shields_enabled && !r.host.is_empty() {
                    let h = r.host.to_ascii_lowercase();
                    if let Some(stripped) = h.strip_prefix("www.") {
                        disabled_set.insert(stripped.to_string());
                    }
                    disabled_set.insert(h);
                }
            }
        }
        let disabled: Vec<String> = disabled_set.into_iter().collect();
        let json = serde_json::to_string(&disabled).unwrap_or_else(|_| "[]".to_string());
        SHIELDS_DOCUMENT_START_JS.replace("__RB_DISABLED_HOSTS__", &json)
    }

    fn sanitize_remote_filter_list(remote: &str) -> String {
        // Strip uBlock response-body modification rules (`$replace=`, `$jsonprune=`,
        // `$urltransform=`, `$removeparam=`) that require stream rewriting and must never
        // be turned into hard network blocks for sites like YouTube `/youtubei/v1/player`
        // or `/watch?`.
        let mut out = String::with_capacity(remote.len());
        for line in remote.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && !trimmed.starts_with('!')
                && !trimmed.contains("##")
                && !trimmed.contains("#@#")
                && let Some((_, opts)) = trimmed.split_once('$')
            {
                let lower = opts.to_ascii_lowercase();
                if lower.contains("replace=")
                    || lower.contains("jsonprune=")
                    || lower.contains("urltransform=")
                {
                    continue;
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    fn compile_engine(builtin: &str, remote: &str, custom_rules: &[String]) -> Engine {
        let mut set = FilterSet::new(false);
        set.add_filter_list(builtin.to_string(), ParseOptions::default());
        if !remote.is_empty() {
            let sanitized = Self::sanitize_remote_filter_list(remote);
            set.add_filter_list(sanitized, ParseOptions::default());
        }
        if !custom_rules.is_empty() {
            let joined = custom_rules.join("\n");
            set.add_filter_list(joined, ParseOptions::default());
        }
        Engine::new_with_filter_set(set)
    }

    /// Rebuilds the active `adblock::Engine` asynchronously without blocking callers.
    pub fn rebuild_with_custom_filters(&self, custom_filters: Vec<CustomFilterRule>) {
        let active: Vec<String> = custom_filters
            .into_iter()
            .filter(|f| f.enabled)
            .map(|f| f.rule)
            .collect();
        if let Ok(mut guard) = self.custom_filters.write() {
            *guard = active.clone();
        }
        let data_dir = self.data_dir.clone();
        let engine_lock = self.engine.clone();
        std::thread::spawn(move || {
            let remote_text =
                std::fs::read_to_string(data_dir.join("remote_filters.txt")).unwrap_or_default();
            let new_engine = Self::compile_engine(BUILTIN_FILTER_LIST, &remote_text, &active);
            Self::write_engine_cache(&data_dir, &new_engine, &active);
            if let Ok(mut guard) = engine_lock.write() {
                *guard = Arc::new(new_engine);
            }
        });
    }

    /// Downloads EasyList, EasyPrivacy, uBlock Filters, and Peter Lowe's list and updates the active engine.
    pub fn update_remote_lists_blocking(&self) -> FilterUpdateReport {
        let client = match reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("RustBrowser/0.1 (Windows)")
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                return FilterUpdateReport {
                    updated_lists: 0,
                    total_rules_bytes: 0,
                    timestamp: Utc::now().to_rfc3339(),
                    error: Some(format!("HTTP client error: {e}")),
                };
            }
        };

        let mut combined = String::new();
        let mut updated_lists = 0usize;
        let mut last_err: Option<String> = None;

        for (name, url) in REMOTE_FILTER_LISTS {
            match client.get(*url).send() {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(body) = resp.text() {
                        combined.push_str(&format!("\n! --- {name} ---\n"));
                        combined.push_str(&body);
                        updated_lists += 1;
                    }
                }
                Ok(resp) => {
                    last_err = Some(format!("{name} returned HTTP {}", resp.status()));
                }
                Err(e) => {
                    last_err = Some(format!("{name} fetch error: {e}"));
                }
            }
        }

        let timestamp = Utc::now().to_rfc3339();
        if updated_lists == 0 {
            return FilterUpdateReport {
                updated_lists: 0,
                total_rules_bytes: 0,
                timestamp,
                error: last_err.or_else(|| Some("No filter lists downloaded".to_string())),
            };
        }

        let total_rules_bytes = combined.len();
        let remote_path = self.data_dir.join("remote_filters.txt");
        if let Err(e) = std::fs::write(&remote_path, &combined) {
            return FilterUpdateReport {
                updated_lists,
                total_rules_bytes,
                timestamp,
                error: Some(format!("Failed writing remote_filters.txt: {e}")),
            };
        }

        let custom = self
            .custom_filters
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let new_engine = Self::compile_engine(BUILTIN_FILTER_LIST, &combined, &custom);
        Self::write_engine_cache(&self.data_dir, &new_engine, &custom);
        if let Ok(mut guard) = self.engine.write() {
            *guard = Arc::new(new_engine);
        }

        FilterUpdateReport {
            updated_lists,
            total_rules_bytes,
            timestamp,
            error: last_err,
        }
    }

    pub fn update_settings(&self, settings: BrowserSettings) {
        if let Ok(mut guard) = self.settings.write() {
            *guard = settings;
        }
    }

    pub fn update_site_rule(&self, rule: SiteShieldRule) {
        if let Ok(mut guard) = self.site_rules.write() {
            guard.insert(rule.host.clone(), rule);
        }
    }

    pub fn get_site_rule(&self, host: &str) -> SiteShieldRule {
        if !host.is_empty() {
            let lower = host.to_ascii_lowercase();
            if let Ok(guard) = self.site_rules.try_read() {
                if let Some(rule) = guard.get(&lower) {
                    return rule.clone();
                }
                if let Some(stripped) = lower.strip_prefix("www.") {
                    if let Some(rule) = guard.get(stripped) {
                        return rule.clone();
                    }
                } else {
                    let with_www = format!("www.{lower}");
                    if let Some(rule) = guard.get(&with_www) {
                        return rule.clone();
                    }
                }
            }
        }
        if let Ok(settings) = self.settings.try_read() {
            return SiteShieldRule::default_for_host(host, &settings);
        }
        SiteShieldRule {
            host: host.to_string(),
            shields_enabled: true,
            block_scripts: false,
            block_third_party_scripts: false,
            block_third_party_cookies: true,
            https_upgrade: true,
            fingerprint_protection: true,
        }
    }

    /// Hot-path request evaluation invoked inside WebView2 `WebResourceRequested`.
    /// Uses `try_read` to guarantee zero lock contention on UI/COM threads.
    pub fn evaluate_request(
        &self,
        url: &str,
        source_url: &str,
        resource_type: &str,
        method: &str,
    ) -> (BlockDecision, bool /* strip_third_party_cookies */, bool /* is_third_party */) {
        let effective_source = if resource_type == "document" || source_url.is_empty() {
            url
        } else {
            source_url
        };
        let host = extract_host(effective_source);
        let rule = self.get_site_rule(&host);

        let is_third_party =
            resource_type != "document" && is_third_party_urls(url, effective_source);

        if !rule.shields_enabled {
            return (
                BlockDecision {
                    block: false,
                    reason: String::new(),
                },
                false,
                is_third_party,
            );
        }

        let same_ecosystem = is_same_first_party_ecosystem(&extract_host(url), &host);
        let strip_cookies = resource_type != "document"
            && rule.block_third_party_cookies
            && is_third_party
            && !same_ecosystem;

        if resource_type == "script" {
            if rule.block_scripts {
                return (
                    BlockDecision {
                        block: true,
                        reason: "Per-site JS disabled".to_string(),
                    },
                    strip_cookies,
                    is_third_party,
                );
            }
            if rule.block_third_party_scripts && is_third_party {
                return (
                    BlockDecision {
                        block: true,
                        reason: "3rd-party script blocked".to_string(),
                    },
                    strip_cookies,
                    is_third_party,
                );
            }
        }

        let engine_arc = match self.engine.try_read() {
            Ok(guard) => Arc::clone(&guard),
            Err(_) => {
                return (
                    BlockDecision {
                        block: false,
                        reason: String::new(),
                    },
                    strip_cookies,
                    is_third_party,
                );
            }
        };

        if let Ok(req) = Request::new(url, effective_source, resource_type, method) {
            let res = engine_arc.check_network_request(&req);
            if res.should_block() {
                return (
                    BlockDecision {
                        block: true,
                        reason: "adblock-rust network rule".to_string(),
                    },
                    strip_cookies,
                    is_third_party,
                );
            }
        }

        (
            BlockDecision {
                block: false,
                reason: String::new(),
            },
            strip_cookies,
            is_third_party,
        )
    }

    pub fn record_blocked(&self, host: &str, blocked_url: &str, resource_type: &str, reason: &str) {
        if let Ok(mut total) = self.total_blocked.try_write() {
            *total += 1;
        }
        if !host.is_empty() {
            if let Ok(mut map) = self.per_host_counts.try_write() {
                *map.entry(host.to_string()).or_insert(0) += 1;
            }
        }
        if let Ok(mut log) = self.blocked_log.try_write() {
            if log.len() >= MAX_LOG_ENTRIES {
                log.pop_back();
            }
            log.push_front(BlockedLogEntry {
                timestamp: Utc::now().format("%H:%M:%S").to_string(),
                host: host.to_string(),
                blocked_url: blocked_url.to_string(),
                resource_type: resource_type.to_string(),
                reason: reason.to_string(),
            });
        }
    }

    pub fn total_blocked_count(&self) -> u64 {
        self.total_blocked.read().map(|g| *g).unwrap_or(0)
    }

    pub fn host_blocked_count(&self, host: &str) -> u64 {
        if host.is_empty() {
            return 0;
        }
        self.per_host_counts
            .read()
            .ok()
            .and_then(|m| m.get(host).copied())
            .unwrap_or(0)
    }

    pub fn recent_blocked_log(&self) -> Vec<BlockedLogEntry> {
        self.blocked_log
            .read()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn should_block_popup(
        &self,
        target_url: &str,
        opener_url: &str,
        has_window_features: bool,
    ) -> (bool, String) {
        let host = extract_host(opener_url);
        let rule = self.get_site_rule(&host);
        if !rule.shields_enabled {
            return (false, String::new());
        }
        for res_type in ["sub_frame", "script", "other"] {
            let (decision, _, _) =
                self.evaluate_request(target_url, opener_url, res_type, "GET");
            if decision.block {
                return (true, "Blocked ad popup URL".to_string());
            }
        }
        if has_window_features && is_third_party_urls(target_url, opener_url) {
            return (true, "Blocked cross-origin scripted popunder".to_string());
        }
        (false, String::new())
    }

    /// Generates CSS hiding + scriptlet injection JS for a specific page URL.
    pub fn cosmetic_script_for_url(&self, page_url: &str) -> Option<String> {
        let host = extract_host(page_url);
        let rule = self.get_site_rule(&host);
        if !rule.shields_enabled {
            return None;
        }

        let engine_arc = self.engine.try_read().ok()?.clone();
        let res = engine_arc.url_cosmetic_resources(page_url);
        if res.hide_selectors.is_empty() && res.injected_script.is_empty() {
            return None;
        }

        let mut js = String::new();
        if !res.hide_selectors.is_empty() {
            let selectors: Vec<&str> = res
                .hide_selectors
                .iter()
                .map(String::as_str)
                .filter(|sel| !is_nonstandard_procedural_selector(sel))
                .collect();
            if !selectors.is_empty() {
                let css_blob: String = selectors
                    .chunks(250)
                    .map(|chunk| format!("{} {{ display: none !important; }}", chunk.join(", ")))
                    .collect::<Vec<_>>()
                    .join("\n");
                js.push_str(&cosmetic_css_injection_js("__rb_cosmetic_css", &css_blob));
            }
        }

        if !res.injected_script.is_empty() {
            js.push_str(&res.injected_script);
        }

        Some(js)
    }

    /// Evaluates generic class/ID cosmetic rules dynamically observed by the DOM probe.
    pub fn dynamic_cosmetic_script(
        &self,
        page_url: &str,
        classes: &[String],
        ids: &[String],
    ) -> Option<String> {
        if classes.is_empty() && ids.is_empty() {
            return None;
        }
        let host = extract_host(page_url);
        let rule = self.get_site_rule(&host);
        if !rule.shields_enabled {
            return None;
        }

        let engine_arc = self.engine.try_read().ok()?.clone();
        let res = engine_arc.url_cosmetic_resources(page_url);
        if res.generichide {
            return None;
        }
        let empty_exceptions = HashSet::new();
        let exceptions = if res.exceptions.is_empty() {
            &empty_exceptions
        } else {
            &res.exceptions
        };
        let matched = engine_arc.hidden_class_id_selectors(classes, ids, exceptions);
        if matched.is_empty() {
            return None;
        }

        let css_blob: String = matched
            .chunks(200)
            .map(|chunk| format!("{} {{ display: none !important; }}", chunk.join(", ")))
            .collect::<Vec<_>>()
            .join("\n");
        Some(cosmetic_css_injection_js("__rb_dyn_cosmetic_css", &css_blob))
    }

    /// Upgrades `http://` URLs to `https://` when HTTPS-Only is enabled for the host,
    /// leaving `localhost`, `127.0.0.1`, `[::1]`, and LAN IP literals untouched.
    pub fn maybe_upgrade_https(&self, raw_url: &str) -> String {
        let Ok(mut parsed) = Url::parse(raw_url) else {
            return raw_url.to_string();
        };
        if parsed.scheme() != "http" {
            return raw_url.to_string();
        }
        let host = parsed.host_str().unwrap_or_default();
        if is_local_or_ip_host(host) {
            return raw_url.to_string();
        }
        let rule = self.get_site_rule(host);
        if rule.shields_enabled && rule.https_upgrade {
            let _ = parsed.set_scheme("https");
            return parsed.to_string();
        }
        raw_url.to_string()
    }
}

fn is_nonstandard_procedural_selector(sel: &str) -> bool {
    sel.contains(":has-text(")
        || sel.contains(":-abp-contains(")
        || sel.contains(":xpath(")
        || sel.contains(":matches-css(")
        || sel.contains(":upward(")
        || sel.contains(":remove(")
        || sel.contains(":style(")
}

fn cosmetic_css_injection_js(style_id: &str, css_blob: &str) -> String {
    let id_json = serde_json::to_string(style_id).unwrap_or_else(|_| "\"__rb_css\"".to_string());
    let css_json = serde_json::to_string(css_blob).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "(function(){{try{{const id={id_json};let el=document.getElementById(id);if(!el){{el=document.createElement('style');el.id=id;(document.head||document.documentElement).appendChild(el);}}el.textContent={css_json};}}catch(_){{}}}})();\n"
    )
}

pub fn is_oauth_or_auth_popup(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let host = extract_host(&lower);
    matches!(
        host.as_str(),
        "accounts.google.com"
            | "login.microsoftonline.com"
            | "login.live.com"
            | "appleid.apple.com"
            | "auth0.com"
    ) || host.ends_with(".auth0.com")
        || (host == "github.com" && lower.contains("/login"))
        || (host == "discord.com" && lower.contains("/oauth2"))
        || (host == "www.facebook.com" && lower.contains("/dialog/oauth"))
}

pub fn extract_host(raw_url: &str) -> String {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn is_local_or_ip_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "::1"
        || h.starts_with('[')
        || h.parse::<std::net::IpAddr>().is_ok()
}

pub fn is_third_party_urls(url: &str, source_url: &str) -> bool {
    let h1 = extract_host(url);
    let h2 = extract_host(source_url);
    if h1.is_empty() || h2.is_empty() {
        return false;
    }
    base_domain(&h1) != base_domain(&h2)
}

fn is_google_youtube_core_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    let h = host.to_ascii_lowercase();
    if h.contains("doubleclick")
        || h.contains("googlesyndication")
        || h.contains("googleadservices")
        || h.starts_with("adservice.")
        || h.starts_with("ads.")
        || h.starts_with("pagead")
    {
        return false;
    }
    if h == "google.co.id" || h.ends_with(".google.co.id") {
        return true;
    }
    matches!(
        base_domain(&h),
        "youtube.com"
            | "youtu.be"
            | "youtube-nocookie.com"
            | "googlevideo.com"
            | "ytimg.com"
            | "ggpht.com"
            | "googleusercontent.com"
            | "googleapis.com"
            | "gstatic.com"
            | "google.com"
    )
}

fn is_same_first_party_ecosystem(req_host: &str, source_host: &str) -> bool {
    is_google_youtube_core_host(req_host) && is_google_youtube_core_host(source_host)
}

fn base_domain(host: &str) -> &str {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() <= 2 {
        host
    } else {
        // Return last two labels for lightweight fast third-party checks.
        let idx = host.len() - parts[parts.len() - 1].len() - parts[parts.len() - 2].len() - 1;
        &host[idx..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_shields(tag: &str) -> ShieldsEngine {
        let dir = std::env::temp_dir().join(format!(
            "nodeflow_shields_{tag}_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        ShieldsEngine::new(&dir, BrowserSettings::default(), HashMap::new(), Vec::new())
    }

    #[test]
    fn adblock_blocks_known_ad_and_tracker_requests() {
        let shields = temp_shields("block");
        let (decision, strip_cookies, third_party) = shields.evaluate_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://news.example.com/article",
            "script",
            "GET",
        );
        assert!(decision.block, "expected ad script to be blocked");
        assert!(strip_cookies);
        assert!(third_party);

        let (ok_decision, _, _) = shields.evaluate_request(
            "https://news.example.com/assets/app.js",
            "https://news.example.com/article",
            "script",
            "GET",
        );
        assert!(!ok_decision.block, "first-party app script must be allowed");
    }

    #[test]
    fn shields_off_allows_everything_and_cosmetic_hides_ads() {
        let shields = temp_shields("cosmetic");
        let cosmetic = shields
            .cosmetic_script_for_url("https://news.example.com/post")
            .expect("cosmetic selectors should be generated");
        assert!(cosmetic.contains("adsbygoogle"));

        let mut rule = SiteShieldRule::default_for_host("news.example.com", &BrowserSettings::default());
        rule.shields_enabled = false;
        shields.update_site_rule(rule);

        let (decision, strip_cookies, _) = shields.evaluate_request(
            "https://doubleclick.net/pixel.gif",
            "https://news.example.com/article",
            "image",
            "GET",
        );
        assert!(!decision.block);
        assert!(!strip_cookies);
    }

    #[test]
    fn https_upgrade_skips_localhost_and_upgrades_public_hosts() {
        let shields = temp_shields("https");
        assert_eq!(
            shields.maybe_upgrade_https("http://example.com/login"),
            "https://example.com/login"
        );
        assert_eq!(
            shields.maybe_upgrade_https("http://localhost:5678/workflow"),
            "http://localhost:5678/workflow"
        );
        assert_eq!(
            shields.maybe_upgrade_https("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn streaming_ad_scripts_subframes_and_popunders_are_blocked() {
        let shields = temp_shields("streaming");

        let (script_dec, _, _) = shields.evaluate_request(
            "https://highperformanceformat.com/9f2a1/invoke.js",
            "https://stream.example.com/watch",
            "script",
            "GET",
        );
        assert!(script_dec.block, "rotating ad script should be blocked");

        let (subframe_dec, _, _) = shields.evaluate_request(
            "https://syndication.realsrv.com/iframe.php?id=1",
            "https://stream.example.com/watch",
            "sub_frame",
            "GET",
        );
        assert!(subframe_dec.block, "third-party ad sub_frame should be blocked");

        let (popup_ad, _) = shields.should_block_popup(
            "https://alwingulla.com/88/tag.min.js",
            "https://stream.example.com/watch",
            false,
        );
        assert!(popup_ad, "ad-network popup URL should be blocked");

        let (popup_cross_feat, _) = shields.should_block_popup(
            "https://unknown-redirect.example/landing",
            "https://stream.example.com/watch",
            true,
        );
        assert!(popup_cross_feat, "cross-origin featured popunder should be blocked");

        let dyn_css = shields
            .dynamic_cosmetic_script(
                "https://stream.example.com/watch",
                &["adsbox".to_string()],
                &[],
            )
            .expect("dynamic cosmetic rule should match generic adsbox class");
        assert!(dyn_css.contains("adsbox"));
    }

    #[test]
    fn youtube_ad_endpoints_and_cosmetic_rules_are_blocked() {
        let shields = temp_shields("youtube");
        let watch_url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";

        for (ad_url, res_type) in [
            ("https://www.youtube.com/pagead/adview?ai=123", "xmlhttprequest"),
            ("https://www.youtube.com/youtubei/v1/ad_break?key=test", "fetch"),
            ("https://www.youtube.com/api/stats/ads?adformat=1", "ping"),
            ("https://googleads.g.doubleclick.net/pagead/id", "xmlhttprequest"),
        ] {
            let (dec, _, _) = shields.evaluate_request(ad_url, watch_url, res_type, "POST");
            assert!(dec.block, "expected YouTube ad endpoint to be blocked: {ad_url}");
        }

        // Real YouTube watch/player/video requests must NOT be blocked — even when remote
        // uBlock filter lists include `$replace=...` rules targeting those endpoints.
        let remote_ublock_sample = "\
||www.youtube.com/watch?$xhr,1p,replace=/\"adPlacements\"/\"no_ads\"/\n\
||www.youtube.com/playlist?list=$xhr,1p,replace=/\"adSlots\"/\"no_ads\"/\n\
||www.youtube.com/youtubei/v1/player?$xhr,1p,replace=/\"adPlacements\"/\"no_ads\"/\n\
||youtube.com/youtubei/v1/get_watch?$xhr,1p,replace=/\"adSlots\"/\"no_ads\"/\n\
||youtube.com/youtubei/v1/player/ad_break\n";
        let eng_with_remote =
            ShieldsEngine::compile_engine(BUILTIN_FILTER_LIST, remote_ublock_sample, &[]);
        if let Ok(mut guard) = shields.engine.write() {
            *guard = Arc::new(eng_with_remote);
        }

        for (ok_url, res_type) in [
            (
                "https://www.youtube.com/watch?v=3twtQyR64HA&list=RD3twtQyR64HA&start_radio=1",
                "xmlhttprequest",
            ),
            ("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", "fetch"),
            (
                "https://www.youtube.com/youtubei/v1/get_watch?prettyPrint=false",
                "xmlhttprequest",
            ),
            ("https://www.youtube.com/youtubei/v1/next?prettyPrint=false", "fetch"),
            (
                "https://jnn-pa.googleapis.com/$rpc/google.internal.waa.v1.Waa/Create",
                "fetch",
            ),
            ("https://rr1---sn-abc.googlevideo.com/videoplayback?id=123", "media"),
        ] {
            let (dec, strip_cookies, _) =
                shields.evaluate_request(ok_url, watch_url, res_type, "POST");
            assert!(!dec.block, "expected YouTube video playback request to pass: {ok_url}");
            assert!(
                !strip_cookies,
                "expected YouTube sibling endpoint cookies to stay intact: {ok_url}"
            );
        }

        let yt_css = shields
            .cosmetic_script_for_url(watch_url)
            .expect("YouTube cosmetic selectors should be generated");
        assert!(yt_css.contains("ytd-ad-slot-renderer"));
        assert!(yt_css.contains("#player-ads"));

        let doc_start = shields.document_start_script();
        assert!(doc_start.contains("ytInitialPlayerResponse"));
        assert!(doc_start.contains("adPlacements"));
    }

    #[test]
    fn top_level_cross_site_document_never_strips_cookies() {
        let shields = temp_shields("doc_cookies");
        let (dec, strip_cookies, is_third_party) = shields.evaluate_request(
            "https://www.youtube.com/",
            "https://www.google.co.id/",
            "document",
            "GET",
        );
        assert!(!dec.block, "top-level YouTube navigation must not be blocked");
        assert!(
            !strip_cookies,
            "top-level cross-site document navigation must keep first-party cookies"
        );
        assert!(!is_third_party);
    }

    #[test]
    fn shields_document_start_script_respects_global_and_site_disable_and_allows_downloads() {
        let shields = temp_shields("dl_shields");
        let default_js = shields.document_start_script();
        assert!(default_js.contains("isDownloadOrSpecialAnchor"));
        assert!(default_js.contains("hasRecentUserGesture"));
        assert!(default_js.contains("isHostDisabled"));

        // Per-site disable on www.example.com must also cover example.com
        let mut rule =
            SiteShieldRule::default_for_host("www.example.com", &BrowserSettings::default());
        rule.shields_enabled = false;
        shields.update_site_rule(rule);
        assert!(!shields.get_site_rule("www.example.com").shields_enabled);
        assert!(!shields.get_site_rule("example.com").shields_enabled);
        let site_js = shields.document_start_script();
        assert!(site_js.contains("example.com"));
        assert!(site_js.contains("www.example.com"));
        assert!(!shields.is_host_shields_enabled("example.com"));
        assert!(shields.is_host_shields_enabled("other.example.org"));
    }
}
