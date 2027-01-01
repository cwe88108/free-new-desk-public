use crate::db::{now_iso, AppDatabase};
use crate::native_live_epg::NativeLiveEpgService;
use crate::native_vod::NativeVodService;
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyInit, KeyIvInit};
use base64::Engine as _;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_CONFIG_BYTES: usize = 8 * 1024 * 1024;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128EcbDec = ecb::Decryptor<aes::Aes128>;

fn stable_id(prefix: &str, value: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(40);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("{prefix}-{}", &hex[..16])
}

fn looks_like_tvbox(value: &str) -> bool {
    let t = value.trim();
    (t.starts_with('{') || t.starts_with('['))
        && (t.contains("\"sites\"") || t.contains("\"lives\"") || t.contains("\"spider\""))
}

fn padded16(value: &str) -> [u8; 16] {
    let mut out = [b'0'; 16];
    let bytes = value.trim().as_bytes();
    let n = bytes.len().min(16);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 || hex.is_empty() {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn decrypt_hex_aes(data_hex: &str, key: &str, cbc_iv: Option<&str>) -> Option<String> {
    let mut buf = hex_to_bytes(data_hex)?;
    let key_bytes = padded16(key);
    let plain = if let Some(iv_str) = cbc_iv {
        let iv_bytes = padded16(iv_str);
        Aes128CbcDec::new(&key_bytes.into(), &iv_bytes.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .ok()?
    } else {
        Aes128EcbDec::new(&key_bytes.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .ok()?
    };
    let text = String::from_utf8(plain.to_vec()).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn decode_hex_dollar_cbc(value: &str) -> Option<String> {
    let hex = value.trim().to_ascii_lowercase();
    if !hex.is_ascii() || !hex.starts_with("2423") || hex.len() % 2 != 0 {
        return None;
    }
    let delim = hex.find("2324")?;
    if delim < 4 || hex.len() <= delim + 4 + 26 {
        return None;
    }
    let prefix_bytes = hex_to_bytes(&hex[..delim + 4])?;
    let prefix = String::from_utf8(prefix_bytes).ok()?.to_ascii_lowercase();
    let inner = prefix.strip_prefix("$#")?.strip_suffix("#$")?;
    if inner.is_empty() || inner.len() > 64 || inner.contains('#') || inner.contains('$') {
        return None;
    }
    let iv_bytes = hex_to_bytes(&hex[hex.len() - 26..])?;
    let iv_tail = String::from_utf8(iv_bytes).ok()?.to_ascii_lowercase();
    if iv_tail.len() != 13 {
        return None;
    }
    let plain = decrypt_hex_aes(&hex[delim + 4..hex.len() - 26], inner, Some(&iv_tail))?;
    if looks_like_tvbox(&plain) { Some(plain) } else { None }
}

pub fn unshell_tvbox(raw: &str, depth: usize, config_key: Option<&str>) -> Result<(String, String), String> {
    if raw.len() > MAX_CONFIG_BYTES {
        return Err("[SRC_CONFIG_FORMAT_INVALID] TVBox 配置超过 8 MB 安全限制".into());
    }
    if depth > 3 {
        return Ok((raw.to_string(), "dollar-unknown".into()));
    }
    let t = raw.trim_start_matches('\u{feff}').trim();
    if t.is_empty() || t.starts_with('{') || t.starts_with('[') || t.starts_with("//") || t.starts_with("/*") {
        return Ok((raw.to_string(), "plain".into()));
    }
    if let Some(pos) = t.rfind("**") {
        let b64: String = t[pos + 2..].chars().filter(|c| !c.is_whitespace()).collect();
        if b64.len() >= 16 {
            let std_b64 = b64.replace('-', "+").replace('_', "/");
            let padded = match std_b64.len() % 4 {
                2 => format!("{std_b64}=="),
                3 => format!("{std_b64}="),
                _ => std_b64,
            };
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&padded) {
                if let Ok(decoded) = String::from_utf8(bytes) {
                    let dt = decoded.trim_start();
                    if looks_like_tvbox(&decoded) || dt.starts_with("//") || dt.starts_with("/*") {
                        return Ok((decoded, "base64-star-v1".into()));
                    }
                }
            }
        }
    }
    if t.as_bytes().get(..4).is_some_and(|b| b.eq_ignore_ascii_case(b"2423")) {
        if let Some(decoded) = decode_hex_dollar_cbc(t) {
            return Ok((decoded, "hex-dollar-cbc-v1".into()));
        }
        return Ok((raw.to_string(), "dollar-unknown".into()));
    }
    if let Some(key) = config_key.filter(|s| !s.is_empty()) {
        if t.len() % 2 == 0 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Some(plain) = decrypt_hex_aes(t, key, None) {
                if looks_like_tvbox(&plain) {
                    return Ok((plain, "pk-aes-ecb-v1".into()));
                }
            }
            return Ok((raw.to_string(), "dollar-unknown".into()));
        }
    }
    if t.len() % 2 == 0 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Some(bytes) = hex_to_bytes(t) {
            if let Ok(decoded) = String::from_utf8(bytes) {
                let (inner, _) = unshell_tvbox(&decoded, depth + 1, config_key)?;
                return Ok((inner, "hex-wrapper-v1".into()));
            }
        }
    }
    if t.starts_with("$#") && t.contains("#$") {
        return Ok((raw.to_string(), "dollar-unknown".into()));
    }
    Ok((raw.to_string(), "plain".into()))
}

fn strip_json_comments(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push('\n');
            continue;
        }
        if ch == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            out.push(' ');
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if matches!(chars.get(j), Some(']') | Some('}')) {
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn escape_control_chars_in_strings(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_str = false;
    let mut escaped = false;
    for ch in input.chars() {
        if in_str {
            if escaped {
                out.push(ch);
                escaped = false;
                continue;
            }
            if ch == '\\' {
                out.push(ch);
                escaped = true;
                continue;
            }
            if ch == '"' {
                out.push(ch);
                in_str = false;
                continue;
            }
            let code = ch as u32;
            if code < 0x20 {
                match code {
                    0x09 => out.push_str("\\t"),
                    0x0a => out.push_str("\\n"),
                    0x0d => out.push_str("\\r"),
                    _ => out.push_str(&format!("\\u{code:04x}")),
                }
                continue;
            }
            out.push(ch);
        } else {
            if ch == '"' {
                in_str = true;
            }
            out.push(ch);
        }
    }
    out
}

pub fn parse_relaxed_json(input: &str) -> Result<Value, String> {
    let normalized = input.trim_start_matches('\u{feff}').trim();
    if let Ok(v) = serde_json::from_str::<Value>(normalized) {
        return Ok(v);
    }
    let relaxed = escape_control_chars_in_strings(&strip_trailing_commas(&strip_json_comments(normalized)));
    serde_json::from_str::<Value>(&relaxed).map_err(|e| format!("配置 JSON 解析失败: {e}"))
}

fn resolve_url_against(raw: &str, base_url: Option<&str>) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("csp_") || t.starts_with('{') {
        return t.to_string();
    }
    if t.starts_with("./") || t.starts_with("../") || t.starts_with('/') {
        if let Some(base) = base_url {
            if let Ok(b) = url::Url::parse(base) {
                if let Ok(joined) = b.join(t) {
                    return joined.to_string();
                }
            }
        }
    }
    t.to_string()
}

fn resolve_resource_spec(raw: &str, base_url: Option<&str>) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some((head, tail)) = t.split_once(';') {
        format!("{};{tail}", resolve_url_against(head, base_url))
    } else {
        resolve_url_against(t, base_url)
    }
}

fn infer_source_kind(site: &Value) -> &'static str {
    let typ = site.get("type").and_then(Value::as_i64).unwrap_or(1);
    let api = site.get("api").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
    let ext = match site.get("ext") {
        Some(Value::String(s)) => s.to_ascii_lowercase(),
        Some(other) if !other.is_null() => other.to_string().to_ascii_lowercase(),
        _ => String::new(),
    };
    let probe = format!("{api} {ext}");
    if typ == 0 { return "T0_XML"; }
    if typ == 1 { return "T1_JSON"; }
    if typ == 4 { return "T4_EXT"; }
    if api.contains(".py") || ext.contains(".py") { return "T3_PY"; }
    let has_jar = site.get("jar").and_then(Value::as_str).map(|s| !s.trim().is_empty()).unwrap_or(false);
    if api.contains(".jar") || api.starts_with("csp_") || has_jar { return "T3_JAR"; }
    if probe.contains("xyq") || probe.contains("香雅情") { return "T3_XYQ"; }
    if probe.contains("xbpq") { return "T3_XBPQ"; }
    if probe.contains("alist") || probe.contains("网盘") { return "DRIVE_ALIST"; }
    if probe.contains(".js") || probe.contains("drpy") || probe.contains("js") { return "T3_JS"; }
    "T4_CATVOD"
}

fn is_executable_kind(kind: &str) -> bool {
    matches!(kind, "T3_JS" | "T3_PY" | "T3_JAR" | "T4_CATVOD")
}

pub fn parse_tvbox_config(
    input: &str,
    base_url: Option<&str>,
    config_key: Option<&str>,
) -> Result<(Vec<Value>, Vec<Value>, Vec<String>, String), String> {
    let (decoded, shell) = unshell_tvbox(input, 0, config_key)?;
    let parsed = match parse_relaxed_json(&decoded) {
        Ok(v) => v,
        Err(e) => {
            if shell == "dollar-unknown" {
                return Err("[SRC_CONFIG_DECRYPT_FAIL] 检测到影视仓加密配置，但当前已知 codec 无法解密".into());
            }
            return Err(e);
        }
    };
    let global_spider = resolve_resource_spec(parsed.get("spider").and_then(Value::as_str).unwrap_or(""), base_url);
    let rev = stable_id("rev", &decoded);

    let mut sources = Vec::new();
    let mut seen_ids: HashMap<String, usize> = HashMap::new();
    let mut duplicates = 0usize;
    if let Some(sites) = parsed.get("sites").and_then(Value::as_array) {
        for (idx, site) in sites.iter().enumerate() {
            if !site.is_object() {
                continue;
            }
            let key = site.get("key").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let name = site
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| if !key.is_empty() { Some(key) } else { None })
                .map(String::from)
                .unwrap_or_else(|| format!("来源 {}", idx + 1));
            let api = resolve_url_against(site.get("api").and_then(Value::as_str).unwrap_or(""), base_url);
            let ext = match site.get("ext") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => resolve_url_against(s.trim(), base_url),
                Some(other) => other.to_string(),
            };
            let endpoint = if !api.is_empty() { api } else { ext.clone() };
            if endpoint.is_empty() {
                continue;
            }
            let kind = infer_source_kind(site);
            let exec = is_executable_kind(kind);
            let base_id = if !key.is_empty() {
                key.to_string()
            } else {
                stable_id("site", &format!("{name}|{endpoint}|{idx}"))
            };
            let count = seen_ids.entry(base_id.clone()).or_insert(0);
            *count += 1;
            let id = if *count == 1 {
                base_id
            } else {
                duplicates += 1;
                format!("{base_id}~{}", *count)
            };
            let searchable = match site.get("searchable") {
                Some(Value::Bool(b)) => *b,
                Some(Value::Number(n)) => n.as_i64() != Some(0),
                Some(Value::String(s)) => s != "0",
                _ => true,
            };
            let own_jar = site.get("jar").and_then(Value::as_str).unwrap_or("").trim();
            let jar = if kind == "T3_JAR" {
                resolve_resource_spec(if !own_jar.is_empty() { own_jar } else { &global_spider }, base_url)
            } else if !own_jar.is_empty() {
                resolve_resource_spec(own_jar, base_url)
            } else {
                String::new()
            };

            let mut obj = Map::new();
            obj.insert("id".into(), Value::String(id));
            obj.insert("name".into(), Value::String(name));
            obj.insert("kind".into(), Value::String(kind.into()));
            obj.insert("endpoint".into(), Value::String(endpoint));
            obj.insert("enabled".into(), Value::Bool(!exec));
            obj.insert("trust".into(), Value::String(if exec { "B" } else { "A" }.into()));
            obj.insert("searchable".into(), Value::Bool(searchable));
            obj.insert("configRevision".into(), Value::String(rev.clone()));
            obj.insert("configShell".into(), Value::String(shell.clone()));
            obj.insert("sortOrder".into(), json!(idx));
            if !ext.is_empty() { obj.insert("ext".into(), Value::String(ext)); }
            if !jar.is_empty() { obj.insert("jar".into(), Value::String(jar)); }
            if let Some(h) = site.get("header").or_else(|| site.get("headers")).filter(|v| v.is_object()) {
                obj.insert("headers".into(), h.clone());
            }
            if let Some(c) = site.get("categories").filter(|v| v.is_array()) {
                obj.insert("categories".into(), c.clone());
            }
            if let Some(p) = site.get("playUrl").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("playUrl".into(), Value::String(p.to_string()));
            }
            if let Some(pt) = site.get("playerType").and_then(Value::as_i64) {
                obj.insert("playerType".into(), json!(pt));
            }
            if let Some(td) = site.get("type4Dialect").or_else(|| site.get("dialect")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                obj.insert("type4Dialect".into(), Value::String(td.to_string()));
            }
            sources.push(Value::Object(obj));
        }
    }

    let mut live_sources = Vec::new();
    let lives_len = parsed.get("lives").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    if let Some(lives) = parsed.get("lives").and_then(Value::as_array) {
        for (idx, live) in lives.iter().enumerate() {
            if let Some(s) = live.as_str() {
                let ep = resolve_url_against(s, base_url);
                if !ep.is_empty() {
                    live_sources.push(json!({
                        "id": stable_id("live", &ep),
                        "name": format!("直播 {}", idx + 1),
                        "endpoint": ep,
                        "enabled": true
                    }));
                }
            } else if let Some(obj) = live.as_object() {
                let ep = resolve_url_against(
                    obj.get("url").or_else(|| obj.get("api")).and_then(Value::as_str).unwrap_or(""),
                    base_url,
                );
                if ep.is_empty() {
                    continue;
                }
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("直播 {}", idx + 1));
                let mut m = Map::new();
                m.insert("id".into(), Value::String(stable_id("live", &format!("{name}|{ep}"))));
                m.insert("name".into(), Value::String(name));
                m.insert("endpoint".into(), Value::String(ep));
                m.insert("enabled".into(), Value::Bool(true));
                let epg = resolve_url_against(obj.get("epg").and_then(Value::as_str).unwrap_or(""), base_url);
                if !epg.is_empty() { m.insert("epg".into(), Value::String(epg)); }
                let logo = resolve_url_against(obj.get("logo").and_then(Value::as_str).unwrap_or(""), base_url);
                if !logo.is_empty() { m.insert("logo".into(), Value::String(logo)); }
                let mut hdrs = Map::new();
                for hk in ["header", "headers"] {
                    if let Some(ho) = obj.get(hk).and_then(Value::as_object) {
                        for (k, v) in ho {
                            if let Some(sv) = v.as_str() {
                                hdrs.insert(k.clone(), Value::String(sv.to_string()));
                            }
                        }
                    }
                }
                if let Some(ua) = obj.get("ua").or_else(|| obj.get("userAgent")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    hdrs.insert("User-Agent".into(), Value::String(ua.to_string()));
                }
                if let Some(rf) = obj.get("referer").or_else(|| obj.get("referrer")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    hdrs.insert("Referer".into(), Value::String(rf.to_string()));
                }
                if !hdrs.is_empty() { m.insert("headers".into(), Value::Object(hdrs)); }
                live_sources.push(Value::Object(m));
            }
        }
    }

    let mut warnings = Vec::new();
    if shell != "plain" {
        warnings.push(format!("配置已解壳：{shell}"));
    }
    if sources.is_empty() {
        warnings.push("配置中未发现可导入的点播来源".into());
    }
    if live_sources.is_empty() && lives_len > 0 {
        warnings.push("直播条目存在但没有可识别 URL".into());
    }
    let exec_count = sources.iter().filter(|s| s.get("trust").and_then(Value::as_str) == Some("B")).count();
    if exec_count > 0 {
        warnings.push(format!("{exec_count} 个可执行来源已按 Level B 导入并保持停用，请确认信任后手动启用"));
    }
    let missing_jar = sources
        .iter()
        .filter(|s| s.get("kind").and_then(Value::as_str) == Some("T3_JAR") && s.get("jar").and_then(Value::as_str).unwrap_or("").is_empty())
        .count();
    if missing_jar > 0 {
        warnings.push(format!("{missing_jar} 个 Java Spider 来源未提供顶层 spider 或独立 jar"));
    }
    if duplicates > 0 {
        warnings.push(format!("{duplicates} 个重复来源 key 已自动保留并添加序号后缀"));
    }
    Ok((sources, live_sources, warnings, shell))
}

pub struct NativeConfigService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    live_epg: Arc<NativeLiveEpgService>,
    vod: Arc<NativeVodService>,
}

impl NativeConfigService {
    pub fn new(
        db: Arc<AppDatabase>,
        http: reqwest::Client,
        live_epg: Arc<NativeLiveEpgService>,
        vod: Arc<NativeVodService>,
    ) -> Self {
        Self { db, http, live_epg, vod }
    }

    async fn fetch_remote_config_text(&self, url: &str) -> Result<(String, String), String> {
        crate::ssrf_proxy::validate_outbound_url(url, true, None)?;
        let uas = ["okhttp/3.15", BROWSER_UA];
        let mut last_err = String::from("无法获取远程配置");
        let mut last_resp: Option<(String, String)> = None;
        for ua in uas {
            let res = self
                .http
                .get(url)
                .header("User-Agent", ua)
                .header("Accept", "application/json,text/plain,*/*")
                .timeout(Duration::from_secs(15))
                .send()
                .await;
            match res {
                Ok(resp) => {
                    if !resp.status().is_success() {
                        last_err = format!("配置地址返回 HTTP {}", resp.status().as_u16());
                        continue;
                    }
                    let final_url = resp.url().to_string();
                    let bytes = crate::ssrf_proxy::read_response_capped(resp, MAX_CONFIG_BYTES)
                        .await
                        .map_err(|_| "[SRC_CONFIG_FORMAT_INVALID] TVBox 配置超过 8 MB 安全限制".to_string())?;
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    let head = text.trim_start().chars().take(32).collect::<String>().to_ascii_lowercase();
                    let looks_html = head.starts_with("<!doctype") || head.starts_with("<html") || head.starts_with("<head") || head.starts_with("<body");
                    last_resp = Some((text.clone(), final_url.clone()));
                    if !looks_html {
                        return Ok((text, final_url));
                    }
                }
                Err(e) => last_err = format!("拉取配置失败: {e}"),
            }
        }
        last_resp.ok_or(last_err)
    }

    fn record_import(&self, kind: &str, name: &str, source: &str, count: usize, group_id: &str) {
        let now = now_iso();
        let clean_source = source.split(";pk;").next().unwrap_or(source);
        let mut existing: Vec<Value> = self
            .db
            .get_setting("imports.recent")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
            .unwrap_or_default();
        existing.retain(|it| {
            !(it.get("name").and_then(Value::as_str) == Some(name)
                && it.get("kind").and_then(Value::as_str) == Some(kind))
        });
        existing.insert(
            0,
            json!({
                "kind": kind,
                "name": name,
                "source": clean_source,
                "count": count,
                "groupId": group_id,
                "importedAt": now
            }),
        );
        existing.truncate(20);
        if let Ok(ser) = serde_json::to_string(&existing) {
            let _ = self.db.set_setting("imports.recent", &ser, &now);
        }
    }

    pub async fn import_text(&self, raw_input: &str, label_override: Option<&str>) -> Result<Value, String> {
        let value = raw_input.trim();
        if value.is_empty() {
            return Err("配置内容或地址不能为空".into());
        }
        let imported_at = now_iso();
        let group_id = format!("grp-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let mut config_text = value.to_string();
        let mut base_url: Option<String> = None;
        let mut config_key: Option<String> = None;
        let mut source_label = label_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| "粘贴配置".to_string());

        let lower = value.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let (req_url, key_opt) = if let Some((u, k)) = value.split_once(";pk;") {
                let kt = k.trim();
                if kt.is_empty() {
                    return Err("[SRC_CONFIG_DECRYPT_FAIL] ;pk; 配置缺少解密 key".into());
                }
                (u.trim(), Some(kt.to_string()))
            } else {
                (value, None)
            };
            config_key = key_opt;
            if label_override.is_none() {
                source_label = url::Url::parse(req_url)
                    .ok()
                    .and_then(|u| u.host_str().map(String::from))
                    .unwrap_or_else(|| "远程配置".into());
            }
            let (fetched_text, final_url) = self.fetch_remote_config_text(req_url).await?;
            config_text = fetched_text;
            base_url = Some(final_url);
        }

        let (mut raw_sources, mut raw_lives, mut warnings, _shell) =
            parse_tvbox_config(&config_text, base_url.as_deref(), config_key.as_deref())?;

        // Auto-expand TVBox multi-route (`urls`) or storeHouse (`storeHouse`) index configs
        if raw_sources.is_empty() && raw_lives.is_empty() {
            if let Ok((decoded, _)) = unshell_tvbox(&config_text, 0, config_key.as_deref()) {
                if let Ok(parsed) = parse_relaxed_json(&decoded) {
                    let routes = extract_multi_repo_routes(&parsed, base_url.as_deref());
                    if !routes.is_empty() {
                        let names: Vec<String> = routes.iter().take(8).map(|(n, _)| n.clone()).collect();
                        warnings.push(format!(
                            "检测到多仓/多线路接口（共 {} 条线路：{}），已自动展开首个可用线路。",
                            routes.len(),
                            names.join(" / ")
                        ));
                        let mut expanded_ok = false;
                        for (route_name, route_url) in routes.iter().take(6) {
                            if let Ok((sub_text, sub_final)) = self.fetch_remote_config_text(route_url).await {
                                // Handle 2-level storeHouse -> urls -> single config
                                if let Ok((s_src, s_live, s_warn, _)) = parse_tvbox_config(&sub_text, Some(&sub_final), None) {
                                    if !s_src.is_empty() || !s_live.is_empty() {
                                        raw_sources = s_src;
                                        raw_lives = s_live;
                                        warnings.extend(s_warn);
                                        if label_override.is_none() && !route_name.is_empty() {
                                            source_label = format!("{source_label} · {route_name}");
                                        }
                                        expanded_ok = true;
                                        break;
                                    }
                                }
                                if let Ok((sub_dec, _)) = unshell_tvbox(&sub_text, 0, None) {
                                    if let Ok(sub_parsed) = parse_relaxed_json(&sub_dec) {
                                        let sub_routes = extract_multi_repo_routes(&sub_parsed, Some(&sub_final));
                                        for (leaf_name, leaf_url) in sub_routes.iter().take(4) {
                                            if let Ok((leaf_text, leaf_final)) = self.fetch_remote_config_text(leaf_url).await {
                                                if let Ok((l_src, l_live, l_warn, _)) =
                                                    parse_tvbox_config(&leaf_text, Some(&leaf_final), None)
                                                {
                                                    if !l_src.is_empty() || !l_live.is_empty() {
                                                        raw_sources = l_src;
                                                        raw_lives = l_live;
                                                        warnings.extend(l_warn);
                                                        if label_override.is_none() && !leaf_name.is_empty() {
                                                            source_label = format!("{source_label} · {leaf_name}");
                                                        }
                                                        expanded_ok = true;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        if expanded_ok {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if !expanded_ok {
                            return Err("检测到多仓/多线路接口，但前 6 条子线路均无法获取有效站点配置，请直接导入单个线路地址。".into());
                        }
                    }
                }
            }
        }

        let mut sources = Vec::with_capacity(raw_sources.len());
        for mut s in raw_sources {
            if let Some(o) = s.as_object_mut() {
                o.insert("importGroupId".into(), Value::String(group_id.clone()));
                o.insert("sourceLabel".into(), Value::String(source_label.clone()));
                o.insert("importedAt".into(), Value::String(imported_at.clone()));
            }
            sources.push(s);
        }
        self.db.save_sources_bulk(&sources).map_err(|e| e.to_string())?;
        let mut live_sources = Vec::with_capacity(raw_lives.len());
        for mut l in raw_lives {
            if let Some(o) = l.as_object_mut() {
                o.insert("origin".into(), Value::String("tvbox".into()));
                o.insert("importGroupId".into(), Value::String(group_id.clone()));
                o.insert("sourceLabel".into(), Value::String(source_label.clone()));
                o.insert("importedAt".into(), Value::String(imported_at.clone()));
            }
            self.db.save_live_source(&l).map_err(|e| e.to_string())?;
            if let Some(id) = l.get("id").and_then(Value::as_str) {
                self.live_epg.invalidate_source(id).await;
            }
            live_sources.push(l);
        }

        let total = sources.len() + live_sources.len();
        self.record_import("TVBox 配置", &source_label, base_url.as_deref().unwrap_or("本地/文本"), total, &group_id);
        let compat = self
            .check_import_group_internal(&sources[..sources.len().min(24)], &live_sources[..live_sources.len().min(8)], 6_000)
            .await;

        Ok(json!({
            "sources": sources,
            "liveSources": live_sources,
            "warnings": warnings,
            "importGroupId": group_id,
            "sourceLabel": source_label,
            "importedAt": imported_at,
            "compatibility": compat
        }))
    }

    pub async fn import_file(&self, file_path: &str) -> Result<Value, String> {
        let p = std::path::Path::new(file_path);
        let meta = tokio::fs::metadata(p)
            .await
            .map_err(|e| format!("读取配置文件失败: {e}"))?;
        if meta.len() > MAX_CONFIG_BYTES as u64 {
            return Err("[SRC_CONFIG_FORMAT_INVALID] 配置文件超过 8 MB 安全限制".into());
        }
        let content = tokio::fs::read_to_string(p)
            .await
            .map_err(|e| format!("读取配置文件失败: {e}"))?;
        let label = p.file_name().map(|n| n.to_string_lossy().into_owned());
        let res = self.import_text(&content, label.as_deref()).await?;
        Ok(json!({ "canceled": false, "result": res, "filePath": file_path }))
    }

    pub async fn import_live_url(&self, params: &Value) -> Result<Value, String> {
        let url = params.get("url").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if url.is_empty() {
            return Err("直播地址不能为空".into());
        }
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| {
                url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(String::from))
                    .unwrap_or_else(|| "网络直播".into())
            });
        let now = now_iso();
        let group_id = format!("live-grp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let id = stable_id("live", &format!("{name}|{url}"));
        let mut src = Map::new();
        src.insert("id".into(), Value::String(id.clone()));
        src.insert("name".into(), Value::String(name.clone()));
        src.insert("endpoint".into(), Value::String(url.to_string()));
        src.insert("enabled".into(), Value::Bool(true));
        src.insert("origin".into(), Value::String("remote-playlist".into()));
        src.insert("sourceLabel".into(), Value::String(name.clone()));
        src.insert("importedAt".into(), Value::String(now));
        src.insert("importGroupId".into(), Value::String(group_id.clone()));
        if let Some(epg) = params.get("epg").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            src.insert("epg".into(), Value::String(epg.to_string()));
        }
        if let Some(ua) = params.get("userAgent").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            src.insert("headers".into(), json!({ "User-Agent": ua }));
        }
        let src_val = Value::Object(src);
        self.db.save_live_source(&src_val).map_err(|e| e.to_string())?;
        self.live_epg.invalidate_source(&id).await;
        let groups = self.live_epg.load_groups(&id, true).await?;
        let count: usize = groups
            .iter()
            .map(|g| g.get("channels").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
            .sum();
        self.record_import("网络直播", &name, url, count, &group_id);
        let compat = self.check_import_group_internal(&[], &[src_val.clone()], 5_000).await;
        Ok(json!({ "source": src_val, "channelCount": count, "compatibility": compat }))
    }

    pub async fn import_live_file(&self, file_path: &str) -> Result<Value, String> {
        let p = std::path::Path::new(file_path);
        let meta = tokio::fs::metadata(p)
            .await
            .map_err(|e| format!("读取直播文件失败: {e}"))?;
        if meta.len() > 16 * 1024 * 1024 {
            return Err("直播播放列表文件超过 16 MB 安全限制".into());
        }
        let content = tokio::fs::read_to_string(p)
            .await
            .map_err(|e| format!("读取直播文件失败: {e}"))?;
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "本地直播".into());
        let id = stable_id("live-local", &format!("{name}|{}", uuid::Uuid::new_v4().simple()));
        let managed = self.live_epg.managed_playlist_path(&id);
        if let Some(parent) = managed.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        tokio::fs::write(&managed, &content)
            .await
            .map_err(|e| format!("保存本地直播副本失败: {e}"))?;
        let now = now_iso();
        let group_id = format!("live-grp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let src_val = json!({
            "id": id,
            "name": name,
            "endpoint": format!("fnd-local://{id}"),
            "enabled": true,
            "origin": "local-file",
            "sourceLabel": file_path,
            "importedAt": now,
            "importGroupId": group_id
        });
        self.db.save_live_source(&src_val).map_err(|e| e.to_string())?;
        let groups = self.live_epg.load_groups(&id, true).await?;
        let count: usize = groups
            .iter()
            .map(|g| g.get("channels").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
            .sum();
        self.record_import("本地直播", &name, file_path, count, &group_id);
        let compat = self.check_import_group_internal(&[], &[src_val.clone()], 5_000).await;
        Ok(json!({ "canceled": false, "source": src_val, "channelCount": count, "compatibility": compat }))
    }

    pub async fn remove_import_group(&self, import_group_id: &str) -> Result<Value, String> {
        if import_group_id.trim().is_empty() {
            return Err("无效的导入批次 ID".into());
        }
        let managed_live: Vec<String> = self
            .db
            .list_live_sources()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| {
                s.get("importGroupId").and_then(Value::as_str) == Some(import_group_id)
                    && s.get("endpoint").and_then(Value::as_str).is_some_and(|e| e.starts_with("fnd-local://"))
            })
            .filter_map(|s| s.get("id").and_then(Value::as_str).map(String::from))
            .collect();

        let mut removed = self
            .db
            .remove_import_group(import_group_id)
            .map_err(|e| e.to_string())?;

        let mut managed_files = 0usize;
        for lid in &managed_live {
            self.live_epg.invalidate_source(lid).await;
            if tokio::fs::remove_file(self.live_epg.managed_playlist_path(lid)).await.is_ok() {
                managed_files += 1;
            }
        }
        if let Some(arr) = removed.get("liveSourceIds").and_then(Value::as_array) {
            for v in arr {
                if let Some(lid) = v.as_str() {
                    self.live_epg.invalidate_source(lid).await;
                }
            }
        }
        if let Ok(Some(raw)) = self.db.get_setting("imports.recent") {
            if let Ok(mut list) = serde_json::from_str::<Vec<Value>>(&raw) {
                list.retain(|it| it.get("groupId").and_then(Value::as_str) != Some(import_group_id));
                if let Ok(ser) = serde_json::to_string(&list) {
                    let _ = self.db.set_setting("imports.recent", &ser, &now_iso());
                }
            }
        }
        if let Some(o) = removed.as_object_mut() {
            o.insert("managedFiles".into(), json!(managed_files));
            o.insert("managedFileFailures".into(), json!([]));
        }
        Ok(removed)
    }

    pub async fn check_import_group(&self, import_group_id: &str) -> Result<Vec<Value>, String> {
        let sources: Vec<Value> = self
            .db
            .list_sources()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|s| s.get("importGroupId").and_then(Value::as_str) == Some(import_group_id))
            .collect();
        let lives: Vec<Value> = self
            .db
            .list_live_sources()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|s| s.get("importGroupId").and_then(Value::as_str) == Some(import_group_id))
            .collect();
        if sources.is_empty() && lives.is_empty() {
            return Err("导入源不存在或已经删除".into());
        }
        Ok(self.check_import_group_internal(&sources, &lives, 30_000).await)
    }

    async fn check_import_group_internal(&self, sources: &[Value], lives: &[Value], budget_ms: u64) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_millis(budget_ms.max(2_000));
        let mut results = Vec::new();
        for live in lives {
            if Instant::now() >= deadline {
                break;
            }
            let sid = live.get("id").and_then(Value::as_str).unwrap_or("");
            let sname = live.get("name").and_then(Value::as_str).unwrap_or(sid);
            let started = Instant::now();
            let checked_at = now_iso();
            match tokio::time::timeout(Duration::from_secs(5), self.live_epg.load_groups(sid, true)).await {
                Ok(Ok(groups)) => {
                    let chs: usize = groups
                        .iter()
                        .map(|g| g.get("channels").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
                        .sum();
                    let ok = chs > 0;
                    let ms = started.elapsed().as_millis() as i64;
                    let reason = if ok { format!("已识别 {chs} 个直播频道") } else { "播放列表未返回可识别频道".into() };
                    let _ = self.db.upsert_source_health(&json!({
                        "sourceId": sid, "ok": ok, "latencyMs": ms, "checkedAt": checked_at,
                        "score": if ok { 92 } else { 15 }, "message": reason,
                        "compatibilityStage": if ok { "normalize" } else { "invoke" }, "retryable": !ok
                    }));
                    results.push(json!({
                        "sourceId": sid, "sourceName": sname, "sourceType": "live", "compatible": ok,
                        "stage": if ok { "normalize" } else { "invoke" }, "retryable": !ok,
                        "checkedAt": checked_at, "durationMs": ms, "reason": reason
                    }));
                }
                _ => {
                    let ms = started.elapsed().as_millis() as i64;
                    let _ = self.db.upsert_source_health(&json!({
                        "sourceId": sid, "ok": false, "latencyMs": ms, "checkedAt": checked_at,
                        "score": 10, "message": "直播源拉取失败或超时", "compatibilityStage": "network", "retryable": true
                    }));
                    results.push(json!({
                        "sourceId": sid, "sourceName": sname, "sourceType": "live", "compatible": false,
                        "stage": "network", "retryable": true, "checkedAt": checked_at, "durationMs": ms,
                        "reason": "直播源拉取失败或超时"
                    }));
                }
            }
        }
        for src in sources {
            if Instant::now() >= deadline {
                break;
            }
            let sid = src.get("id").and_then(Value::as_str).unwrap_or("");
            let sname = src.get("name").and_then(Value::as_str).unwrap_or(sid);
            let enabled = src.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            let checked_at = now_iso();
            if !enabled {
                let reason = "来源当前已停用，启用后可重试兼容性检查。外部代码还需在来源页面审核并批准该版本。";
                let _ = self.db.upsert_source_health(&json!({
                    "sourceId": sid, "ok": false, "latencyMs": 0, "checkedAt": checked_at,
                    "score": 0, "message": reason, "compatibilityStage": "preflight", "retryable": true
                }));
                results.push(json!({
                    "sourceId": sid, "sourceName": sname, "sourceType": "vod", "compatible": false,
                    "stage": "preflight", "retryable": true, "checkedAt": checked_at, "durationMs": 0, "reason": reason
                }));
                continue;
            }
            if self.vod.supports_native(src) {
                let started = Instant::now();
                let audit = self.vod.audit(src).await;
                let ok = audit.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let ms = started.elapsed().as_millis() as i64;
                results.push(json!({
                    "sourceId": sid, "sourceName": sname, "sourceType": "vod", "compatible": ok,
                    "stage": if ok { "normalize" } else { "invoke" }, "retryable": !ok,
                    "checkedAt": checked_at, "durationMs": ms,
                    "reason": if ok { "原生内核验证可用" } else { "接口访问失败" }
                }));
            }
        }
        results
    }
}

pub fn extract_multi_repo_routes(parsed: &Value, base_url: Option<&str>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut push_route = |name: &str, raw_url: &str| {
        let u = raw_url.trim();
        if u.is_empty() {
            return;
        }
        let resolved = if u.to_ascii_lowercase().starts_with("http://")
            || u.to_ascii_lowercase().starts_with("https://")
        {
            u.to_string()
        } else if let Some(base) = base_url {
            url::Url::parse(base)
                .ok()
                .and_then(|b| b.join(u).ok())
                .map(|x| x.to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !resolved.is_empty() {
            out.push((name.trim().to_string(), resolved));
        }
    };
    if let Some(arr) = parsed.get("urls").and_then(Value::as_array) {
        for item in arr {
            if let Some(u) = item.get("url").and_then(Value::as_str) {
                let n = item.get("name").and_then(Value::as_str).unwrap_or("");
                push_route(n, u);
            }
        }
    }
    if let Some(arr) = parsed.get("storeHouse").and_then(Value::as_array) {
        for item in arr {
            if let Some(u) = item.get("sourceUrl").and_then(Value::as_str) {
                let n = item.get("sourceName").and_then(Value::as_str).unwrap_or("");
                push_route(n, u);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multi_repo_route_extraction() {
        let multi = json!({
            "urls": [
                { "name": "主线", "url": "https://demo.invalid/main.json" },
                { "name": "备线", "url": "./backup.json" }
            ]
        });
        let routes = extract_multi_repo_routes(&multi, Some("https://demo.invalid/index.json"));
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0], ("主线".into(), "https://demo.invalid/main.json".into()));
        assert_eq!(routes[1], ("备线".into(), "https://demo.invalid/backup.json".into()));

        let house = json!({
            "storeHouse": [
                { "sourceName": "A仓", "sourceUrl": "https://demo.invalid/a.json" }
            ]
        });
        let h_routes = extract_multi_repo_routes(&house, None);
        assert_eq!(h_routes.len(), 1);
        assert_eq!(h_routes[0].0, "A仓");
    }

    #[test]
    fn test_unshell_tvbox_handles_multibyte_utf8_without_panic() {
        // Contains multibyte Chinese chars across byte offsets 0..64 where naive byte slicing panicked
        let sample = "中文说明前缀测试**{\"sites\":[{\"key\":\"demo\",\"name\":\"测试源\",\"type\":1,\"api\":\"https://example.com/api\"}]}";
        let _ = unshell_tvbox(sample, 0, None);
        let short_utf8 = "你好世界测试配置";
        let _ = unshell_tvbox(short_utf8, 0, None);
    }
}
