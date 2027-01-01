use crate::db::{now_iso, AppDatabase};
use crate::native_vod;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Mutex;

type HmacSha256 = Hmac<Sha256>;
const STREAM_TICKET_CONTEXT: &[u8] = b"fnd-stream-ticket-v1";

#[derive(Debug, Clone)]
pub struct CompanionConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub token: String,
}

pub fn derive_stream_ticket(master_token: &str) -> String {
    let trimmed = master_token.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(mut mac) = HmacSha256::new_from_slice(trimmed.as_bytes()) else {
        return String::new();
    };
    mac.update(STREAM_TICKET_CONTEXT);
    let digest = mac.finalize().into_bytes();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

impl CompanionConfig {
    pub fn stream_ticket(&self) -> String {
        derive_stream_ticket(&self.token)
    }
}

pub struct NativeCompanionService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    resource_dir: PathBuf,
    initialized_spiders: Arc<Mutex<HashMap<String, String>>>,
}

fn proxy_scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)proxy://\??([^\s"'<>\\]+)"#).expect("proxy scheme regex"))
}

fn loopback_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(https?:(?://|\\\/\\\/))(?:127\.0\.0\.1|localhost)(:\d{2,5})")
            .expect("loopback regex")
    })
}

fn emu_nat_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(https?:(?://|\\\/\\\/))10\.0\.2\.(?:15|16)(:\d{2,5})?")
            .expect("emu nat regex")
    })
}

fn local_proxy_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^https?://(?:127\.0\.0\.1|localhost|10\.0\.2\.15|10\.0\.2\.16)(?::\d+)?/proxy(?:/[^?]*)?(?:\?(.*))?$")
            .expect("local proxy regex")
    })
}

fn local_loopback_forward_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^https?://(?:127\.0\.0\.1|localhost|10\.0\.2\.15|10\.0\.2\.16):(\d+)(/.*)?$")
            .expect("local forward regex")
    })
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

pub fn normalize_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let with_scheme = if trimmed.to_ascii_lowercase().starts_with("http://")
        || trimmed.to_ascii_lowercase().starts_with("https://")
    {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|e| format!("无效的 Android Companion 地址: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Android Companion 地址必须使用 http:// 或 https://".into());
    }
    Ok(parsed.to_string().trim_end_matches('/').to_string())
}

pub fn unwrap_local_proxy_direct_url(raw_url: &str) -> Option<String> {
    let value = raw_url.trim();
    let lower = value.to_ascii_lowercase();
    if !(lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://localhost:")
        || lower.starts_with("https://127.0.0.1:")
        || lower.starts_with("https://localhost:"))
    {
        return None;
    }
    let parsed = url::Url::parse(value).ok()?;
    if parsed.path() == "/proxy" {
        return None;
    }
    for (k, v) in parsed.query_pairs() {
        if k == "url" {
            let inner = v.trim();
            if inner.to_ascii_lowercase().starts_with("http://")
                || inner.to_ascii_lowercase().starts_with("https://")
            {
                let inner_parsed = url::Url::parse(inner).ok()?;
                let host = inner_parsed.host_str().unwrap_or("");
                if host != "127.0.0.1" && host != "localhost" {
                    return Some(inner_parsed.to_string());
                }
            }
        }
    }
    None
}

pub fn rewrite_companion_proxy_url(
    raw_url: &str,
    cfg: &CompanionConfig,
    source_id: &str,
    format_hint: &str,
) -> String {
    let value = raw_url.trim();
    if value.is_empty() {
        return String::new();
    }
    let Ok(endpoint) = normalize_endpoint(&cfg.endpoint) else {
        return value.to_string();
    };
    if endpoint.is_empty() {
        return value.to_string();
    }
    let ticket = cfg.stream_ticket();
    let hint_lower = format_hint.to_ascii_lowercase();
    let ext_suffix = if hint_lower.contains("dash") || hint_lower.contains("mpd") {
        "/stream.mpd"
    } else if hint_lower.contains("mpegurl") || hint_lower.contains("m3u8") {
        "/stream.m3u8"
    } else {
        ""
    };

    if value.len() >= 8 && value[..8].eq_ignore_ascii_case("proxy://") {
        let query = value[8..].trim_start_matches('?');
        let sep = if query.is_empty() { "" } else { "&" };
        return format!(
            "{endpoint}/proxy{ext_suffix}?{query}{sep}_fnd_source={}&_fnd_ticket={}",
            encode_uri_component(source_id),
            encode_uri_component(&ticket)
        );
    }
    if let Some(cap) = local_proxy_re().captures(value) {
        let query = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let sep = if query.is_empty() { "" } else { "&" };
        return format!(
            "{endpoint}/proxy{ext_suffix}?{query}{sep}_fnd_source={}&_fnd_ticket={}",
            encode_uri_component(source_id),
            encode_uri_component(&ticket)
        );
    }
    if let Some(cap) = local_loopback_forward_re().captures(value) {
        let port = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let path_q = cap.get(2).map(|m| m.as_str()).unwrap_or("/");
        if let Ok(port_num) = port.parse::<u16>() {
            if port_num >= 1024 {
                let endpoint_port = url::Url::parse(&endpoint)
                    .ok()
                    .and_then(|u| u.port_or_known_default())
                    .unwrap_or(0);
                // Never double-wrap an already-forwarded or companion-owned /local-forward or /proxy URL.
                if port_num == endpoint_port
                    && (path_q.starts_with("/local-forward") || path_q.starts_with("/proxy"))
                {
                    if path_q.contains("_fnd_ticket=") {
                        return format!("{endpoint}{path_q}");
                    }
                    let sep = if path_q.contains('?') { "&" } else { "?" };
                    return format!("{endpoint}{path_q}{sep}_fnd_ticket={}", encode_uri_component(&ticket));
                }
                return format!(
                    "{endpoint}/local-forward{ext_suffix}?_fnd_port={}&_fnd_path={}&_fnd_ticket={}",
                    encode_uri_component(port),
                    encode_uri_component(path_q),
                    encode_uri_component(&ticket)
                );
            }
        }
    }
    value.to_string()
}

pub fn rewrite_companion_lan_urls_in_payload(raw_text: &str, cfg: &CompanionConfig, source_id: &str) -> String {
    if raw_text.is_empty() {
        return String::new();
    }
    let Ok(endpoint) = normalize_endpoint(&cfg.endpoint) else {
        return raw_text.to_string();
    };
    if endpoint.is_empty() {
        return raw_text.to_string();
    }
    let companion_host = url::Url::parse(&endpoint)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_default();

    let mut out = raw_text.to_string();
    if out.to_ascii_lowercase().contains("proxy://") {
        out = proxy_scheme_re()
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let q = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                rewrite_companion_proxy_url(&format!("proxy://{q}"), cfg, source_id, "")
            })
            .into_owned();
    }
    if !companion_host.is_empty() && companion_host != "127.0.0.1" && companion_host != "localhost" {
        out = loopback_url_re()
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let scheme = caps.get(1).map(|m| m.as_str()).unwrap_or("http://");
                let port = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                format!("{scheme}{companion_host}{port}")
            })
            .into_owned();
    } else if out.contains("10.0.2.15") || out.contains("10.0.2.16") {
        out = emu_nat_url_re()
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let scheme = caps.get(1).map(|m| m.as_str()).unwrap_or("http://");
                let port = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                format!("{scheme}127.0.0.1{port}")
            })
            .into_owned();
    }
    out
}

fn parse_jar_spec(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some((loc, rest)) = trimmed.split_once(";md5;") {
        let md5 = rest.split(';').next().unwrap_or("").trim().to_string();
        return (loc.trim().to_string(), md5);
    }
    (trimmed.split(';').next().unwrap_or("").trim().to_string(), String::new())
}

fn resolve_csp_class_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("csp_").or_else(|| trimmed.strip_prefix("CSP_")) {
        format!("com.github.catvod.spider.{rest}")
    } else if trimmed.contains('.') {
        trimmed.to_string()
    } else {
        format!("com.github.catvod.spider.{trimmed}")
    }
}

fn extract_source_class_name(source: &Value) -> Result<String, String> {
    let api = source.get("endpoint").and_then(Value::as_str).unwrap_or("").trim();
    if api.len() >= 4 && api[..4].eq_ignore_ascii_case("csp_") {
        return Ok(resolve_csp_class_name(api));
    }
    let ext = source.get("ext").and_then(Value::as_str).unwrap_or("");
    if let Ok(parsed) = serde_json::from_str::<Value>(ext) {
        if let Some(cls) = parsed.get("class").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(resolve_csp_class_name(cls));
        }
    }
    if let Some(rest) = ext.strip_prefix("class:") {
        let cls = rest.trim();
        if !cls.is_empty() {
            return Ok(resolve_csp_class_name(cls));
        }
    }
    Err("Android Companion JAR 来源缺少 csp_ClassName".into())
}

fn parse_dialog_snapshot(raw: Option<&Value>, cfg: &CompanionConfig) -> Value {
    let empty = || {
        json!({
            "open": false,
            "title": "",
            "texts": [],
            "items": [],
            "inputs": [],
            "toggles": [],
            "buttons": []
        })
    };
    let Some(obj) = raw.and_then(Value::as_object) else {
        return empty();
    };
    let rw = |s: &str| rewrite_companion_lan_urls_in_payload(s, cfg, "");
    let open = obj.get("open").and_then(Value::as_bool).unwrap_or(false);
    let title = rw(obj.get("title").and_then(Value::as_str).unwrap_or(""));
    let subtitle = obj
        .get("subtitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(&rw);
    let texts: Vec<Value> = obj
        .get("texts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| match v {
                    Value::String(s) if !s.is_empty() => Some(Value::String(rw(s))),
                    Value::Number(n) => Some(Value::String(n.to_string())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let items: Vec<Value> = obj
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let o = it.as_object()?;
                    let nid = o.get("nodeId").and_then(Value::as_str).unwrap_or("");
                    let t = o.get("title").and_then(Value::as_str).unwrap_or("");
                    if nid.is_empty() || t.is_empty() {
                        return None;
                    }
                    let mut m = Map::new();
                    m.insert("nodeId".into(), Value::String(nid.to_string()));
                    m.insert("title".into(), Value::String(rw(t)));
                    if let Some(sub) = o.get("subtitle").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        m.insert("subtitle".into(), Value::String(rw(sub)));
                    }
                    if let Some(en) = o.get("enabled").and_then(Value::as_bool) {
                        m.insert("enabled".into(), Value::Bool(en));
                    }
                    Some(Value::Object(m))
                })
                .collect()
        })
        .unwrap_or_default();
    let inputs: Vec<Value> = obj
        .get("inputs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let o = it.as_object()?;
                    let nid = o.get("nodeId").and_then(Value::as_str).unwrap_or("");
                    if nid.is_empty() {
                        return None;
                    }
                    let mut m = Map::new();
                    m.insert("nodeId".into(), Value::String(nid.to_string()));
                    m.insert("text".into(), Value::String(o.get("text").and_then(Value::as_str).unwrap_or("").to_string()));
                    if let Some(h) = o.get("hint").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        m.insert("hint".into(), Value::String(h.to_string()));
                    }
                    if let Some(ml) = o.get("multiline").and_then(Value::as_bool) {
                        m.insert("multiline".into(), Value::Bool(ml));
                    }
                    if let Some(pw) = o.get("password").and_then(Value::as_bool) {
                        m.insert("password".into(), Value::Bool(pw));
                    }
                    Some(Value::Object(m))
                })
                .collect()
        })
        .unwrap_or_default();
    let toggles: Vec<Value> = obj
        .get("toggles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let o = it.as_object()?;
                    let nid = o.get("nodeId").and_then(Value::as_str).unwrap_or("");
                    if nid.is_empty() {
                        return None;
                    }
                    let mut m = Map::new();
                    m.insert("nodeId".into(), Value::String(nid.to_string()));
                    m.insert("label".into(), Value::String(o.get("label").and_then(Value::as_str).unwrap_or("").to_string()));
                    m.insert("checked".into(), Value::Bool(o.get("checked").and_then(Value::as_bool).unwrap_or(false)));
                    if let Some(en) = o.get("enabled").and_then(Value::as_bool) {
                        m.insert("enabled".into(), Value::Bool(en));
                    }
                    Some(Value::Object(m))
                })
                .collect()
        })
        .unwrap_or_default();
    let buttons: Vec<Value> = obj
        .get("buttons")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let o = it.as_object()?;
                    let nid = o.get("nodeId").and_then(Value::as_str).unwrap_or("");
                    let txt = o.get("text").and_then(Value::as_str).unwrap_or("");
                    if nid.is_empty() || txt.is_empty() {
                        return None;
                    }
                    let role = match o.get("role").and_then(Value::as_str).unwrap_or("normal") {
                        "positive" | "negative" | "neutral" => o.get("role").and_then(Value::as_str).unwrap(),
                        _ => "normal",
                    };
                    let mut m = Map::new();
                    m.insert("nodeId".into(), Value::String(nid.to_string()));
                    m.insert("text".into(), Value::String(txt.to_string()));
                    m.insert("role".into(), Value::String(role.to_string()));
                    if let Some(en) = o.get("enabled").and_then(Value::as_bool) {
                        m.insert("enabled".into(), Value::Bool(en));
                    }
                    Some(Value::Object(m))
                })
                .collect()
        })
        .unwrap_or_default();
    let images: Vec<Value> = obj
        .get("images")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let o = it.as_object()?;
                    let du = o.get("dataUrl").and_then(Value::as_str)?;
                    if !du.starts_with("data:image/") {
                        return None;
                    }
                    let mut m = Map::new();
                    m.insert("dataUrl".into(), Value::String(du.to_string()));
                    if let Some(w) = o.get("width").and_then(Value::as_i64) {
                        m.insert("width".into(), json!(w));
                    }
                    if let Some(h) = o.get("height").and_then(Value::as_i64) {
                        m.insert("height".into(), json!(h));
                    }
                    Some(Value::Object(m))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut out = Map::new();
    out.insert("open".into(), Value::Bool(open));
    out.insert("title".into(), Value::String(title));
    if let Some(sub) = subtitle {
        out.insert("subtitle".into(), Value::String(sub));
    }
    out.insert("texts".into(), Value::Array(texts));
    out.insert("items".into(), Value::Array(items));
    out.insert("inputs".into(), Value::Array(inputs));
    out.insert("toggles".into(), Value::Array(toggles));
    out.insert("buttons".into(), Value::Array(buttons));
    if !images.is_empty() {
        out.insert("images".into(), Value::Array(images));
    }
    Value::Object(out)
}

fn score_folder_group(item: &Value) -> i32 {
    let label = format!(
        "{} {}",
        item.get("vod_name").and_then(Value::as_str).unwrap_or(""),
        item.get("name").and_then(Value::as_str).unwrap_or("")
    )
    .to_lowercase();
    if label.contains("磁力") || label.contains("magnet") || label.contains("bt") || label.contains("种子") || label.contains("电驴") {
        return -1;
    }
    if label.contains("夸克") || label.contains("quark") {
        return 100;
    }
    if label.contains("采集") || label.contains("在线") || label.contains("直连") || label.contains("线路") || label.contains("collect") {
        return 90;
    }
    if label.contains("移动")
        || label.contains("pan139")
        || label.contains("uc")
        || label.contains("百度")
        || label.contains("baidu")
        || label.contains("天翼")
        || label.contains("123")
        || label.contains("115")
        || label.contains("迅雷")
        || label.contains("光鸭")
    {
        return 50;
    }
    30
}

fn token_preview(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

impl NativeCompanionService {
    pub fn new(db: Arc<AppDatabase>, http: reqwest::Client, resource_dir: PathBuf) -> Self {
        Self {
            db,
            http,
            resource_dir,
            initialized_spiders: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn read_config(&self) -> CompanionConfig {
        let enabled = self
            .db
            .get_setting("androidCompanion.enabled")
            .ok()
            .flatten()
            .map(|v| v == "true")
            .unwrap_or(false);
        let endpoint = self
            .db
            .get_setting("androidCompanion.endpoint")
            .ok()
            .flatten()
            .unwrap_or_else(|| "http://127.0.0.1:18765".to_string());
        let token = self
            .db
            .get_setting("androidCompanion.token")
            .ok()
            .flatten()
            .unwrap_or_default();
        CompanionConfig {
            enabled,
            endpoint: endpoint.trim().trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
        }
    }

    pub fn is_active(&self) -> bool {
        let cfg = self.read_config();
        cfg.enabled && !cfg.endpoint.is_empty() && !cfg.token.is_empty()
    }

    pub fn find_apk_path(&self) -> PathBuf {
        let candidates = [
            self.resource_dir.join("companion").join("Free-New-Desk-Companion.apk"),
            self.resource_dir.join("Free-New-Desk-Companion.apk"),
            PathBuf::from("../../.packaging/companion/Free-New-Desk-Companion.apk"),
            PathBuf::from(".packaging/companion/Free-New-Desk-Companion.apk"),
        ];
        for c in &candidates {
            if c.is_file() {
                return c.clone();
            }
        }
        candidates[0].clone()
    }

    async fn run_cmd(cmd: &str, args: &[&str], timeout_ms: u64) -> Result<(i32, String, String), String> {
        let mut c = Command::new(cmd);
        c.args(args)
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let fut = c.output();
        let output = tokio::time::timeout(Duration::from_millis(timeout_ms), fut)
            .await
            .map_err(|_| format!("命令执行超时 ({timeout_ms}ms)"))?
            .map_err(|e| e.to_string())?;
        Ok((
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }

    async fn find_adb(&self) -> String {
        let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let mut candidates = vec!["adb".to_string()];
        if !local_app.is_empty() {
            candidates.push(format!("{local_app}\\Android\\Sdk\\platform-tools\\adb.exe"));
        }
        if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
            candidates.push(format!("{sdk}\\platform-tools\\adb.exe"));
        }
        for cand in candidates {
            if let Ok((0, _, _)) = Self::run_cmd(&cand, &["version"], 3_000).await {
                return cand;
            }
        }
        String::new()
    }

    async fn list_adb_devices(&self, adb_cmd: &str) -> Vec<Value> {
        if adb_cmd.is_empty() {
            return Vec::new();
        }
        let Ok((0, stdout, _)) = Self::run_cmd(adb_cmd, &["devices", "-l"], 4_000).await else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in stdout.lines().skip(1) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let Some(serial) = parts.next() else { continue };
            let Some(state) = parts.next() else { continue };
            let model = parts
                .find_map(|p| p.strip_prefix("model:"))
                .map(|m| m.replace('_', " "));
            let mut obj = Map::new();
            obj.insert("serial".into(), Value::String(serial.to_string()));
            obj.insert("state".into(), Value::String(state.to_string()));
            if let Some(m) = model {
                obj.insert("model".into(), Value::String(m));
            }
            out.push(Value::Object(obj));
        }
        out
    }

    pub(crate) async fn rpc(&self, cfg: &CompanionConfig, payload: Value, timeout_ms: u64) -> Result<Value, String> {
        let endpoint = normalize_endpoint(&cfg.endpoint)?;
        if endpoint.is_empty() {
            return Err("[ANDROID_COMPANION_UNCONFIGURED] 未配置 Android Companion 地址".into());
        }
        let token = cfg.token.trim();
        if token.is_empty() {
            return Err("[ANDROID_COMPANION_UNCONFIGURED] 未配置 Android Companion 配对令牌".into());
        }
        let resp = self
            .http
            .post(format!("{endpoint}/rpc"))
            .header("Content-Type", "application/json; charset=utf-8")
            .header("Authorization", format!("Bearer {token}"))
            .timeout(Duration::from_millis(timeout_ms.clamp(4_000, 90_000)))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("[ANDROID_COMPANION_UNREACHABLE] 无法连接 Android Companion ({endpoint})：{e}"))?;

        let status = resp.status().as_u16();
        if status == 401 {
            return Err("[ANDROID_COMPANION_UNAUTHORIZED] 配对令牌无效，请在伴侣端复制最新令牌".into());
        }
        if !resp.status().is_success() {
            return Err(format!("[ANDROID_COMPANION_HTTP_{status}] 伴侣端返回 HTTP {status}"));
        }
        let parsed: Value = resp
            .json()
            .await
            .map_err(|e| format!("[ANDROID_COMPANION_UNREACHABLE] 解析伴侣响应失败：{e}"))?;
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            let msg = parsed.get("error").and_then(Value::as_str).unwrap_or("伴侣端执行失败");
            return Err(format!("[ANDROID_COMPANION_EXEC_ERR] {msg}"));
        }
        Ok(parsed)
    }

    pub async fn clear_initialized_spiders(&self) {
        self.initialized_spiders.lock().await.clear();
    }

    pub async fn probe(&self, cfg: &CompanionConfig) -> Value {
        let started = Instant::now();
        let endpoint_norm = normalize_endpoint(&cfg.endpoint).unwrap_or_else(|_| cfg.endpoint.clone());
        match self.rpc(cfg, json!({ "method": "capabilities" }), 6_000).await {
            Ok(res) => {
                let mut obj = Map::new();
                obj.insert("ok".into(), Value::Bool(true));
                obj.insert("endpoint".into(), Value::String(endpoint_norm));
                obj.insert("latencyMs".into(), json!(started.elapsed().as_millis() as u64));
                for k in [
                    "protocol",
                    "runtime",
                    "apiLevel",
                    "device",
                    "abis",
                    "loadedJars",
                    "activeSpiders",
                    "nowEpochMs",
                ] {
                    if let Some(v) = res.get(k) {
                        if !v.is_null() {
                            obj.insert(k.into(), v.clone());
                        }
                    }
                }
                Value::Object(obj)
            }
            Err(err) => json!({
                "ok": false,
                "endpoint": endpoint_norm,
                "latencyMs": started.elapsed().as_millis() as u64,
                "error": err
            }),
        }
    }

    pub async fn status(&self) -> Value {
        let cfg = self.read_config();
        let probe_fut = async {
            if cfg.enabled && !cfg.endpoint.is_empty() && !cfg.token.is_empty() {
                Some(self.probe(&cfg).await)
            } else {
                None
            }
        };
        let (probe, adb_cmd) = tokio::join!(probe_fut, self.find_adb());
        let adb_devices = self.list_adb_devices(&adb_cmd).await;
        let apk_path = self.find_apk_path();
        let apk_exists = apk_path.is_file();
        json!({
            "config": {
                "enabled": cfg.enabled,
                "endpoint": cfg.endpoint,
                "tokenConfigured": !cfg.token.is_empty(),
                "tokenPreview": token_preview(&cfg.token)
            },
            "probe": probe,
            "adbAvailable": !adb_cmd.is_empty(),
            "adbCommand": adb_cmd,
            "adbDevices": adb_devices,
            "apkPath": apk_path.to_string_lossy(),
            "apkExists": apk_exists
        })
    }

    pub async fn save(&self, params: &Value) -> Result<Value, String> {
        let prev = self.read_config();
        let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let endpoint = params
            .get("endpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| {
                if prev.endpoint.is_empty() {
                    "http://127.0.0.1:18765".to_string()
                } else {
                    prev.endpoint.clone()
                }
            });
        let clear_token = params.get("clearToken").and_then(Value::as_bool).unwrap_or(false);
        let incoming = params.get("token").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let token = if clear_token {
            String::new()
        } else if !incoming.is_empty() {
            incoming.to_string()
        } else {
            prev.token.clone()
        };
        if !endpoint.is_empty()
            && !endpoint.to_ascii_lowercase().starts_with("http://")
            && !endpoint.to_ascii_lowercase().starts_with("https://")
        {
            return Err("Android Companion 地址必须以 http:// 或 https:// 开头".into());
        }
        let now = now_iso();
        self.db
            .set_setting("androidCompanion.enabled", if enabled { "true" } else { "false" }, &now)
            .map_err(|e| e.to_string())?;
        self.db
            .set_setting("androidCompanion.endpoint", &endpoint, &now)
            .map_err(|e| e.to_string())?;
        self.db
            .set_setting("androidCompanion.token", &token, &now)
            .map_err(|e| e.to_string())?;
        self.initialized_spiders.lock().await.clear();

        let next = CompanionConfig {
            enabled,
            endpoint: endpoint.clone(),
            token: token.clone(),
        };
        let probe = if enabled && !endpoint.is_empty() && !token.is_empty() {
            Some(self.probe(&next).await)
        } else {
            None
        };
        let mut cleared_health = 0usize;
        if enabled && probe.as_ref().and_then(|p| p.get("ok")).and_then(Value::as_bool) == Some(true) {
            cleared_health = self.db.clear_stale_companion_health().unwrap_or(0);
        }
        Ok(json!({
            "config": {
                "enabled": enabled,
                "endpoint": endpoint,
                "tokenConfigured": !token.is_empty(),
                "tokenPreview": token_preview(&token)
            },
            "probe": probe,
            "clearedHealth": cleared_health
        }))
    }

    pub fn apk_info(&self) -> Value {
        let apk_path = self.find_apk_path();
        let apk_dir = apk_path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        json!({
            "apkPath": apk_path.to_string_lossy(),
            "apkDir": apk_dir,
            "apkExists": apk_path.is_file()
        })
    }

    pub async fn adb_forward(&self, serial_opt: Option<&str>) -> Result<Value, String> {
        let adb = self.find_adb().await;
        if adb.is_empty() {
            return Err("未检测到 adb 工具，请安装 Android Platform-Tools 或连接安卓模拟器".into());
        }
        let devices = self.list_adb_devices(&adb).await;
        let online: Vec<String> = devices
            .iter()
            .filter(|d| d.get("state").and_then(Value::as_str) == Some("device"))
            .filter_map(|d| d.get("serial").and_then(Value::as_str).map(String::from))
            .collect();
        if online.is_empty() {
            return Err("未检测到已授权的 USB 真机或安卓模拟器（请确认已开启 USB 调试并允许本机调试）".into());
        }
        let serial = match serial_opt.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => {
                if s.starts_with('-') || !online.iter().any(|x| x == s) {
                    return Err("指定的 ADB 设备序列号不在当前在线设备列表中".into());
                }
                s.to_string()
            }
            None => online[0].clone(),
        };
        let (code, stdout, stderr) = Self::run_cmd(&adb, &["-s", &serial, "forward", "tcp:18765", "tcp:18765"], 10_000).await?;
        if code != 0 {
            let msg = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
            return Err(format!("ADB 端口转发失败：{msg}"));
        }
        Ok(json!({
            "ok": true,
            "serial": serial,
            "port": 18765,
            "endpoint": "http://127.0.0.1:18765",
            "message": format!("已为设备 {serial} 建立端口转发 127.0.0.1:18765 -> device:18765")
        }))
    }

    pub async fn adb_install(&self, serial_opt: Option<&str>) -> Result<Value, String> {
        let adb = self.find_adb().await;
        if adb.is_empty() {
            return Err("未检测到 adb 工具，请安装 Android Platform-Tools".into());
        }
        let devices = self.list_adb_devices(&adb).await;
        let online: Vec<String> = devices
            .iter()
            .filter(|d| d.get("state").and_then(Value::as_str) == Some("device"))
            .filter_map(|d| d.get("serial").and_then(Value::as_str).map(String::from))
            .collect();
        if online.is_empty() {
            return Err("未检测到已授权的 Android 设备或模拟器".into());
        }
        let serial = match serial_opt.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => {
                if s.starts_with('-') || !online.iter().any(|x| x == s) {
                    return Err("指定的 ADB 设备序列号不在当前在线设备列表中".into());
                }
                s.to_string()
            }
            None => online[0].clone(),
        };
        let apk = self.find_apk_path();
        if !apk.is_file() {
            return Err(format!("未找到伴侣安装包：{}", apk.display()));
        }
        let apk_str = apk.to_string_lossy().into_owned();
        let prefer_arm64 = Self::run_cmd(&adb, &["-s", &serial, "shell", "getprop", "ro.product.cpu.abilist"], 5_000)
            .await
            .map(|(c, out, _)| c == 0 && out.contains("arm64-v8a") && out.contains("x86_64"))
            .unwrap_or(false);
        let (code, stdout, stderr) = if prefer_arm64 {
            let arm_res = Self::run_cmd(&adb, &["-s", &serial, "install", "-r", "--abi", "arm64-v8a", &apk_str], 60_000).await?;
            if arm_res.0 == 0 {
                arm_res
            } else {
                Self::run_cmd(&adb, &["-s", &serial, "install", "-r", &apk_str], 60_000).await?
            }
        } else {
            Self::run_cmd(&adb, &["-s", &serial, "install", "-r", &apk_str], 60_000).await?
        };
        if code != 0 {
            let msg = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
            return Err(format!("APK 安装失败：{msg}"));
        }
        let _ = Self::run_cmd(&adb, &["-s", &serial, "shell", "appops", "set", "org.freenewdesk.companion", "SYSTEM_ALERT_WINDOW", "allow"], 10_000).await;
        let _ = Self::run_cmd(&adb, &["-s", &serial, "forward", "tcp:18765", "tcp:18765"], 10_000).await;
        let _ = Self::run_cmd(&adb, &["-s", &serial, "shell", "am", "start", "-n", "org.freenewdesk.companion/.MainActivity", "--ez", "auto_start", "true"], 10_000).await;
        Ok(json!({
            "ok": true,
            "serial": serial,
            "apkPath": apk_str,
            "message": format!("已安装并启动伴侣端于设备 {serial}（已自动授权后台弹窗权限），请从设备屏幕复制配对令牌填入此处。")
        }))
    }

    pub async fn dialog_snapshot(&self) -> Result<Value, String> {
        let cfg = self.read_config();
        let res = self.rpc(&cfg, json!({ "method": "dialog/snapshot" }), 10_000).await?;
        Ok(parse_dialog_snapshot(res.get("dialog"), &cfg))
    }

    pub async fn dialog_click(&self, node_id: &str) -> Result<Value, String> {
        let cfg = self.read_config();
        let res = self
            .rpc(&cfg, json!({ "method": "dialog/click", "nodeId": node_id }), 12_000)
            .await?;
        Ok(parse_dialog_snapshot(res.get("dialog"), &cfg))
    }

    pub async fn dialog_submit(&self, inputs: &Value, click_node_id: Option<&str>) -> Result<Value, String> {
        let cfg = self.read_config();
        let mut payload = Map::new();
        payload.insert("method".into(), Value::String("dialog/submit".into()));
        payload.insert("inputs".into(), inputs.clone());
        if let Some(cid) = click_node_id.filter(|s| !s.is_empty()) {
            payload.insert("clickNodeId".into(), Value::String(cid.to_string()));
        }
        let res = self.rpc(&cfg, Value::Object(payload), 15_000).await?;
        Ok(parse_dialog_snapshot(res.get("dialog"), &cfg))
    }

    pub async fn dialog_dismiss(&self) -> Result<Value, String> {
        let cfg = self.read_config();
        let res = self.rpc(&cfg, json!({ "method": "dialog/dismiss" }), 10_000).await?;
        Ok(parse_dialog_snapshot(res.get("dialog"), &cfg))
    }

    // ─── Native Companion T3_JAR Spider Execution ────────────────────────────────

    async fn ensure_spider_init(&self, cfg: &CompanionConfig, source: &Value, force: bool) -> Result<(), String> {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let (jar_url, jar_md5) = parse_jar_spec(source.get("jar").and_then(Value::as_str).unwrap_or(""));
        let class_name = extract_source_class_name(source)?;
        let ext = match source.get("ext") {
            Some(Value::String(s)) => s.clone(),
            Some(other) if !other.is_null() => other.to_string(),
            _ => String::new(),
        };
        let sig = format!("{}|{}|{}|{}|{}", cfg.endpoint, jar_url, jar_md5, class_name, ext);
        if !force {
            let guard = self.initialized_spiders.lock().await;
            if guard.get(sid).map(String::as_str) == Some(sig.as_str()) {
                return Ok(());
            }
        }
        let mut payload = Map::new();
        payload.insert("method".into(), Value::String("spider/init".into()));
        payload.insert("sourceId".into(), Value::String(sid.to_string()));
        payload.insert("jarUrl".into(), Value::String(jar_url));
        payload.insert("jarMd5".into(), Value::String(jar_md5));
        payload.insert("className".into(), Value::String(class_name));
        payload.insert("ext".into(), Value::String(ext));
        if let Some(h) = source.get("headers").filter(|v| v.is_object()) {
            payload.insert("headers".into(), h.clone());
        }
        self.rpc(cfg, Value::Object(payload), 45_000).await?;
        self.initialized_spiders.lock().await.insert(sid.to_string(), sig);
        Ok(())
    }

    async fn rpc_with_auto_reinit(&self, cfg: &CompanionConfig, source: &Value, payload: Value, timeout_ms: u64) -> Result<Value, String> {
        self.ensure_spider_init(cfg, source, false).await?;
        match self.rpc(cfg, payload.clone(), timeout_ms).await {
            Ok(v) => Ok(v),
            Err(err) if err.contains("not initialized") || err.contains("未初始化") => {
                self.ensure_spider_init(cfg, source, true).await?;
                self.rpc(cfg, payload, timeout_ms).await
            }
            Err(err) => Err(err),
        }
    }

    pub async fn spider_home(&self, source: &Value) -> Result<Value, String> {
        let cfg = self.read_config();
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let res = self
            .rpc_with_auto_reinit(&cfg, source, json!({ "method": "spider/home", "sourceId": sid, "filter": true }), 45_000)
            .await?;
        let raw = res.get("data").and_then(Value::as_str).unwrap_or("{}");
        let rewritten = rewrite_companion_lan_urls_in_payload(raw, &cfg, sid);
        Ok(native_vod::normalize_spider_home(&rewritten))
    }

    pub async fn spider_category(
        &self,
        source: &Value,
        category_id: &str,
        page: u32,
        filters: &Value,
    ) -> Result<Value, String> {
        let cfg = self.read_config();
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let res = self
            .rpc_with_auto_reinit(
                &cfg,
                source,
                json!({
                    "method": "spider/category",
                    "sourceId": sid,
                    "tid": category_id,
                    "pg": page.to_string(),
                    "filter": true,
                    "extend": filters
                }),
                45_000,
            )
            .await?;
        let raw = res.get("data").and_then(Value::as_str).unwrap_or("{}");
        let rewritten = rewrite_companion_lan_urls_in_payload(raw, &cfg, sid);
        Ok(native_vod::normalize_spider_category(&rewritten, page))
    }

    async fn fetch_raw_detail(&self, cfg: &CompanionConfig, source: &Value, ids: &[String]) -> Result<(String, Vec<Value>), String> {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let res = self
            .rpc_with_auto_reinit(&cfg, source, json!({ "method": "spider/detail", "sourceId": sid, "ids": ids }), 45_000)
            .await?;
        let raw = res.get("data").and_then(Value::as_str).unwrap_or("{}");
        let text = rewrite_companion_lan_urls_in_payload(raw, cfg, sid);
        let list = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("list").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|v| v.is_object())
            .collect();
        Ok((text, list))
    }

    async fn expand_multi_level_folder_detail(
        &self,
        cfg: &CompanionConfig,
        source: &Value,
        groups: &[Value],
        requested_id: &str,
    ) -> Option<Value> {
        let mut ranked: Vec<(i32, String)> = groups
            .iter()
            .filter_map(|item| {
                let score = score_folder_group(item);
                let id = native_vod::val_str(item.get("vod_id").or_else(|| item.get("id")));
                if score >= 0 && !id.is_empty() && id != requested_id {
                    Some((score, id))
                } else {
                    None
                }
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0));
        if ranked.is_empty() {
            return None;
        }

        let mut base_detail: Option<Map<String, Value>> = None;
        let mut merged_episodes: Vec<Value> = Vec::new();
        let mut seen_ep: HashSet<String> = HashSet::new();
        let mut append_detail = |det: Value| {
            let Some(obj) = det.as_object() else { return };
            let should_update = match &base_detail {
                None => true,
                Some(b) => {
                    (b.get("poster").is_none() && obj.get("poster").is_some())
                        || (b.get("description").is_none() && obj.get("description").is_some())
                }
            };
            if should_update {
                let mut merged = base_detail.clone().unwrap_or_default();
                for (k, v) in obj {
                    merged.insert(k.clone(), v.clone());
                }
                if !requested_id.is_empty() {
                    merged.insert("id".into(), Value::String(requested_id.to_string()));
                }
                base_detail = Some(merged);
            }
            if let Some(eps) = obj.get("episodes").and_then(Value::as_array) {
                for ep in eps {
                    let flag = ep.get("flag").and_then(Value::as_str).unwrap_or("");
                    let eid = ep.get("id").and_then(Value::as_str).unwrap_or("");
                    if seen_ep.insert(format!("{flag}::{eid}")) {
                        merged_episodes.push(ep.clone());
                    }
                }
            }
        };

        let mut succeeded_groups = 0usize;
        for (_, gid) in ranked.into_iter().take(4) {
            if succeeded_groups >= 2 {
                break;
            }
            if let Ok((_, sub_list)) = self.fetch_raw_detail(cfg, source, &[gid.clone()]).await {
                if let Some(playable) = sub_list.iter().find(|x| {
                    x.get("vod_play_url")
                        .and_then(Value::as_str)
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                }) {
                    if let Ok(det) = native_vod::normalize_spider_detail_value(&json!({ "list": [playable] }), requested_id) {
                        if det.get("episodes").and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false) {
                            append_detail(det);
                            succeeded_groups += 1;
                            continue;
                        }
                    }
                }
                let share_ids: Vec<String> = sub_list
                    .iter()
                    .map(|x| native_vod::val_str(x.get("vod_id").or_else(|| x.get("id"))))
                    .filter(|id| !id.is_empty() && id != &gid && id != requested_id)
                    .take(2)
                    .collect();
                for share_id in share_ids {
                    if let Ok((_, leaf_list)) = self.fetch_raw_detail(cfg, source, &[share_id]).await {
                        if let Some(leaf_playable) = leaf_list.iter().find(|x| {
                            x.get("vod_play_url")
                                .and_then(Value::as_str)
                                .map(|s| !s.trim().is_empty())
                                .unwrap_or(false)
                        }) {
                            if let Ok(det) = native_vod::normalize_spider_detail_value(&json!({ "list": [leaf_playable] }), requested_id) {
                                if det.get("episodes").and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false) {
                                    append_detail(det);
                                    succeeded_groups += 1;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut final_base = base_detail?;
        if merged_episodes.is_empty() {
            return None;
        }
        final_base.insert("episodes".into(), Value::Array(merged_episodes));
        Some(Value::Object(final_base))
    }

    pub async fn spider_detail(&self, source: &Value, ids: &[String]) -> Result<Value, String> {
        let cfg = self.read_config();
        let requested_id = ids.first().map(String::as_str).unwrap_or("");
        let (text, list) = self.fetch_raw_detail(&cfg, source, ids).await?;
        let has_playable = list.iter().any(|item| {
            item.get("vod_play_url")
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        });
        let looks_like_folders = !has_playable
            && !list.is_empty()
            && (list.len() > 1
                || list.iter().any(|item| {
                    let tag = item.get("vod_tag").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                    let iid = native_vod::val_str(item.get("vod_id").or_else(|| item.get("id")));
                    (tag == "folder" || tag == "file") && !iid.is_empty() && iid != requested_id
                }));
        if looks_like_folders {
            if let Some(expanded) = self.expand_multi_level_folder_detail(&cfg, source, &list, requested_id).await {
                return Ok(expanded);
            }
        }
        native_vod::normalize_spider_detail(&text, requested_id)
    }

    pub async fn spider_search(&self, source: &Value, keyword: &str, page: u32, timeout_ms: u64) -> Result<Value, String> {
        let cfg = self.read_config();
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let res = self
            .rpc_with_auto_reinit(
                &cfg,
                source,
                json!({
                    "method": "spider/search",
                    "sourceId": sid,
                    "keyword": keyword,
                    "quick": false,
                    "pg": page.to_string()
                }),
                timeout_ms,
            )
            .await?;
        let raw = res.get("data").and_then(Value::as_str).unwrap_or("{}");
        let rewritten = rewrite_companion_lan_urls_in_payload(raw, &cfg, sid);
        Ok(native_vod::normalize_spider_search(&rewritten, page))
    }

    pub async fn spider_play_v2(&self, source: &Value, flag: &str, episode_id: &str) -> Result<Value, String> {
        let cfg = self.read_config();
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let res = self
            .rpc_with_auto_reinit(
                &cfg,
                source,
                json!({
                    "method": "spider/play",
                    "sourceId": sid,
                    "flag": flag,
                    "id": episode_id,
                    "vipFlags": []
                }),
                45_000,
            )
            .await?;
        let raw_str = res.get("data").and_then(Value::as_str).unwrap_or("{}");
        let parsed_raw = serde_json::from_str::<Value>(raw_str).unwrap_or_else(|_| json!({}));
        let format_hint = parsed_raw.get("format").and_then(Value::as_str).unwrap_or("");
        let normalized = native_vod::normalize_spider_play(raw_str)?;
        let raw_urls = native_vod::extract_spider_play_urls(
            parsed_raw
                .get("url")
                .or_else(|| parsed_raw.get("playUrl"))
                .or_else(|| parsed_raw.get("play_url")),
        );
        let fallback_url = normalized.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let source_urls = if raw_urls.is_empty() { vec![fallback_url] } else { raw_urls };

        let mut expanded = Vec::new();
        let mut seen = HashSet::new();
        for cand in source_urls {
            let rewritten = rewrite_companion_proxy_url(&cand, &cfg, sid, format_hint);
            if !rewritten.is_empty() && seen.insert(rewritten.clone()) {
                expanded.push(rewritten);
            }
            if let Some(direct) = unwrap_local_proxy_direct_url(&cand) {
                if seen.insert(direct.clone()) {
                    expanded.push(direct);
                }
            }
        }
        let requires_parser = normalized.get("parse").and_then(Value::as_bool).unwrap_or(false);
        let headers = normalized.get("headers").cloned();
        let candidates: Vec<Value> = expanded
            .into_iter()
            .enumerate()
            .map(|(idx, u)| {
                let mut c = Map::new();
                c.insert("id".into(), Value::String(if idx == 0 { "primary".into() } else { format!("quality-{idx}") }));
                c.insert(
                    "target".into(),
                    if requires_parser {
                        json!({ "kind": "parser-input", "value": u, "parserIds": [] })
                    } else {
                        json!({ "kind": "media", "url": u })
                    },
                );
                c.insert("seekability".into(), Value::String("unknown".into()));
                if let Some(ref h) = headers {
                    if h.is_object() {
                        c.insert("headers".into(), h.clone());
                    }
                }
                Value::Object(c)
            })
            .collect();

        let mut out = Map::new();
        out.insert("schemaVersion".into(), json!(2));
        out.insert("sourceId".into(), Value::String(sid.to_string()));
        out.insert(
            "configRevision".into(),
            Value::String(
                source
                    .get("configRevision")
                    .and_then(Value::as_str)
                    .unwrap_or("legacy")
                    .to_string(),
            ),
        );
        out.insert("originProfileId".into(), Value::String("android-companion-v2".into()));
        let mut raw_hints = Map::new();
        raw_hints.insert("flag".into(), Value::String(flag.to_string()));
        if !format_hint.is_empty() {
            raw_hints.insert("format".into(), Value::String(format_hint.to_string()));
        }
        out.insert("rawHints".into(), Value::Object(raw_hints));
        out.insert(
            "resolutionIntent".into(),
            Value::String(if requires_parser { "parser" } else { "direct" }.into()),
        );
        out.insert("candidates".into(), Value::Array(candidates));
        if let Some(subs) = normalized.get("subtitles").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            out.insert("subtitles".into(), subs.clone());
        }
        out.insert(
            "drmStatus".into(),
            Value::String(if normalized.get("drm").is_some() { "declared-unsupported" } else { "none" }.into()),
        );
        Ok(Value::Object(out))
    }

    async fn try_wake_companion_activity(&self) -> bool {
        let adb = self.find_adb().await;
        if adb.is_empty() {
            return false;
        }
        let devices = self.list_adb_devices(&adb).await;
        let Some(serial) = devices
            .iter()
            .find(|d| d.get("state").and_then(Value::as_str) == Some("device"))
            .and_then(|d| d.get("serial").and_then(Value::as_str))
        else {
            return false;
        };
        matches!(
            Self::run_cmd(
                &adb,
                &[
                    "-s",
                    serial,
                    "shell",
                    "am",
                    "start",
                    "-n",
                    "org.freenewdesk.companion/.MainActivity",
                    "--ez",
                    "auto_start",
                    "true",
                ],
                8_000,
            )
            .await,
            Ok((0, _, _))
        )
    }

    async fn spider_action_once(
        &self,
        cfg: &CompanionConfig,
        source: &Value,
        sid: &str,
        action: &str,
    ) -> Result<Value, String> {
        let res = self
            .rpc_with_auto_reinit(
                cfg,
                source,
                json!({ "method": "spider/action", "sourceId": sid, "action": action }),
                45_000,
            )
            .await?;
        let data = rewrite_companion_lan_urls_in_payload(
            res.get("data").and_then(Value::as_str).unwrap_or(""),
            cfg,
            sid,
        );
        let mut out = Map::new();
        out.insert("data".into(), Value::String(data));
        if res.get("dialog").is_some() {
            out.insert("dialog".into(), parse_dialog_snapshot(res.get("dialog"), cfg));
        }
        if res.get("needsForeground").and_then(Value::as_bool) == Some(true) {
            out.insert("needsForeground".into(), Value::Bool(true));
        }
        Ok(Value::Object(out))
    }

    pub async fn spider_action(&self, source: &Value, action: &str) -> Result<Value, String> {
        let cfg = self.read_config();
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let first = self.spider_action_once(&cfg, source, sid, action).await?;
        let needs_fg = first.get("needsForeground").and_then(Value::as_bool) == Some(true);
        let dialog_open = first.get("dialog").and_then(|d| d.get("open")).and_then(Value::as_bool) == Some(true);
        let data_empty = first.get("data").and_then(Value::as_str).unwrap_or("").is_empty();
        if needs_fg && !dialog_open && data_empty && self.try_wake_companion_activity().await {
            tokio::time::sleep(Duration::from_millis(750)).await;
            return self.spider_action_once(&cfg, source, sid, action).await;
        }
        Ok(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rewrite_companion_proxy_url_supports_emu_nat_and_avoids_double_wrap() {
        let cfg = CompanionConfig {
            enabled: true,
            endpoint: "http://127.0.0.1:18765".into(),
            token: "tok123".into(),
        };
        let ticket = cfg.stream_ticket();
        assert!(!ticket.is_empty());
        assert_ne!(ticket, "tok123");

        let emu_fwd = rewrite_companion_proxy_url("http://10.0.2.15:2626/p/abc?k=1", &cfg, "Xfdh", "");
        assert!(emu_fwd.starts_with("http://127.0.0.1:18765/local-forward?_fnd_port=2626&"));
        assert!(emu_fwd.contains("_fnd_path=%2Fp%2Fabc%3Fk%3D1"));
        assert!(emu_fwd.contains(&format!("_fnd_ticket={ticket}")));
        assert!(!emu_fwd.contains("tok123"));

        let emu_proxy = rewrite_companion_proxy_url("http://10.0.2.15:18765/proxy?do=Xxxg&id=1", &cfg, "Xxxg", "application/dash+xml");
        assert!(emu_proxy.starts_with("http://127.0.0.1:18765/proxy/stream.mpd?do=Xxxg&id=1&"));
        assert!(emu_proxy.contains("_fnd_source=Xxxg"));
        assert!(emu_proxy.contains(&format!("_fnd_ticket={ticket}")));
        assert!(!emu_proxy.contains("tok123"));

        let already = rewrite_companion_proxy_url(
            &format!("http://127.0.0.1:18765/local-forward?_fnd_port=2525&_fnd_path=%2Fhg&_fnd_ticket={ticket}"),
            &cfg,
            "Xxxg",
            "",
        );
        assert_eq!(
            already,
            format!("http://127.0.0.1:18765/local-forward?_fnd_port=2525&_fnd_path=%2Fhg&_fnd_ticket={ticket}")
        );
    }
}
