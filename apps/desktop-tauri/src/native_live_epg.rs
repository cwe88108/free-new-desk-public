use crate::db::{now_iso, AppDatabase};
use crate::ssrf_proxy;
use chrono::Local;
use flate2::read::GzDecoder;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const MAX_LIVE_PLAYLIST_BYTES: usize = 16 * 1024 * 1024;
const MAX_EPG_BYTES: usize = 32 * 1024 * 1024;
const MAX_EPG_PROGRAMS: usize = 100_000;

fn protocol_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:https?|rtmp|rtsp|udp):").expect("protocol regex"))
}

fn attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"([\w-]+)="([^"]*)""#).expect("attr regex"))
}

fn vlc_opt_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^#EXTVLCOPT:http-(user-agent|referr?er)=(.*)$").expect("vlc regex"))
}

fn ext_http_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^#EXTHTTP:\s*(\{.*\})$").expect("exthttp regex"))
}

fn br_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").expect("br regex"))
}

fn html_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)</?(?:pre|code|p|div|html|head|body)[^>]*>").expect("html block regex"))
}

fn xmltv_date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\d{4})(\d{2})(\d{2})(\d{2})(\d{2})(\d{2})(?:\s*([+-]\d{4}|Z))?").expect("xmltv date regex")
    })
}

fn sha1_id20(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(40);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex[..20].to_string()
}

fn canonical_header_name(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    match lower.as_str() {
        "user-agent" | "useragent" | "ua" => "User-Agent".to_string(),
        "referer" | "referrer" | "http-referer" | "http-referrer" => "Referer".to_string(),
        "origin" => "Origin".to_string(),
        "cookie" => "Cookie".to_string(),
        _ => raw.trim().to_string(),
    }
}

fn header_map_from_value(v: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj {
            let s = match val {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            };
            if let Some(s) = s {
                if !s.contains('\r') && !s.contains('\n') {
                    out.insert(canonical_header_name(k), s);
                }
            }
        }
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn parse_route(raw: &str) -> (String, HashMap<String, String>) {
    let value = raw.trim();
    let Some(pipe) = value.find('|') else {
        return (value.to_string(), HashMap::new());
    };
    let url = value[..pipe].trim().to_string();
    let suffix = value[pipe + 1..].trim();
    let mut headers = HashMap::new();
    for pair in suffix.split('&') {
        let Some(eq) = pair.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        let k = percent_decode(pair[..eq].trim());
        let v = percent_decode(pair[eq + 1..].trim());
        if !k.is_empty() && !v.contains('\r') && !v.contains('\n') {
            headers.insert(canonical_header_name(&k), v);
        }
    }
    (url, headers)
}

fn expand_routes(raw: &str) -> Vec<(String, HashMap<String, String>)> {
    let value = raw.trim();
    if value.is_empty() {
        return Vec::new();
    }
    let parts: Vec<&str> = value.split('#').map(str::trim).filter(|s| !s.is_empty()).collect();
    let use_split = parts.len() > 1
        && parts
            .iter()
            .all(|item| protocol_re().is_match(item.split('|').next().unwrap_or("")));
    let route_parts: Vec<&str> = if use_split { parts } else { vec![value] };
    route_parts
        .into_iter()
        .map(parse_route)
        .filter(|(u, _)| protocol_re().is_match(u))
        .collect()
}

struct ParsedChannel {
    name: String,
    url: String,
    urls: Vec<String>,
    routes: Vec<(String, HashMap<String, String>)>,
    group: String,
    headers: HashMap<String, String>,
    logo: Option<String>,
    tvg_id: Option<String>,
}

fn add_channel(
    channels: &mut Vec<ParsedChannel>,
    name: &str,
    raw_urls: &[String],
    group: &str,
    logo: Option<String>,
    tvg_id: Option<String>,
    extra_headers: &HashMap<String, String>,
) {
    if name.is_empty() {
        return;
    }
    let mut urls = Vec::new();
    let mut routes: Vec<(String, HashMap<String, String>)> = Vec::new();
    let mut seen = HashSet::new();
    let mut merged_headers = extra_headers.clone();
    for raw in raw_urls {
        for (u, h) in expand_routes(raw) {
            let mut route_headers = extra_headers.clone();
            for (k, v) in h {
                merged_headers.entry(k.clone()).or_insert_with(|| v.clone());
                route_headers.insert(k, v);
            }
            if seen.insert(u.clone()) {
                urls.push(u.clone());
                routes.push((u, route_headers));
            }
        }
    }
    if urls.is_empty() {
        return;
    }
    let primary = urls[0].clone();
    channels.push(ParsedChannel {
        name: name.to_string(),
        url: primary,
        urls,
        routes,
        group: group.to_string(),
        headers: merged_headers,
        logo: logo.filter(|s| !s.is_empty()),
        tvg_id: tvg_id.filter(|s| !s.is_empty()),
    });
}

fn group_channels(channels: Vec<ParsedChannel>) -> Vec<Value> {
    let mut merged_order: Vec<String> = Vec::new();
    let mut merged_map: HashMap<String, ParsedChannel> = HashMap::new();
    for ch in channels {
        let key = match &ch.tvg_id {
            Some(tid) if !tid.is_empty() => format!("id:{tid}"),
            _ => format!("name:{}\0{}", ch.group, ch.name),
        };
        if let Some(existing) = merged_map.get_mut(&key) {
            let mut seen: HashSet<String> = existing.urls.iter().cloned().collect();
            for (u, rh) in ch.routes {
                if seen.insert(u.clone()) {
                    existing.urls.push(u.clone());
                    existing.routes.push((u, rh));
                }
            }
            for (k, v) in ch.headers {
                existing.headers.entry(k).or_insert(v);
            }
            if existing.logo.is_none() {
                existing.logo = ch.logo;
            }
            if existing.tvg_id.is_none() {
                existing.tvg_id = ch.tvg_id;
            }
        } else {
            merged_order.push(key.clone());
            merged_map.insert(key, ch);
        }
    }

    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    for key in merged_order {
        let Some(ch) = merged_map.remove(&key) else { continue };
        let id = sha1_id20(&key);
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id));
        obj.insert("name".into(), Value::String(ch.name));
        obj.insert("url".into(), Value::String(ch.url));
        if ch.urls.len() > 1 {
            obj.insert(
                "urls".into(),
                Value::Array(ch.urls.into_iter().map(Value::String).collect()),
            );
        }
        let routes_json: Vec<Value> = ch
            .routes
            .into_iter()
            .map(|(u, rh)| {
                let mut r = Map::new();
                r.insert("url".into(), Value::String(u));
                if !rh.is_empty() {
                    let hm: Map<String, Value> = rh.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
                    r.insert("headers".into(), Value::Object(hm));
                }
                Value::Object(r)
            })
            .collect();
        if routes_json.len() > 1 || routes_json.iter().any(|r| r.get("headers").is_some()) {
            obj.insert("routes".into(), Value::Array(routes_json));
        }
        obj.insert("group".into(), Value::String(ch.group.clone()));
        if !ch.headers.is_empty() {
            let hm: Map<String, Value> = ch
                .headers
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect();
            obj.insert("headers".into(), Value::Object(hm));
        }
        if let Some(logo) = ch.logo {
            obj.insert("logo".into(), Value::String(logo));
        }
        if let Some(tvg_id) = ch.tvg_id {
            obj.insert("tvgId".into(), Value::String(tvg_id));
        }
        if !groups.contains_key(&ch.group) {
            group_order.push(ch.group.clone());
        }
        groups.entry(ch.group).or_default().push(Value::Object(obj));
    }

    group_order
        .into_iter()
        .map(|name| {
            let chs = groups.remove(&name).unwrap_or_default();
            json!({ "name": name, "channels": chs })
        })
        .collect()
}

fn normalize_live_text(input: &str) -> String {
    let clean = input.strip_prefix('\u{feff}').unwrap_or(input);
    if !br_tag_re().is_match(clean) {
        return clean.to_string();
    }
    let lower = clean.to_ascii_lowercase();
    if lower.contains("<!doctype html")
        && !lower.contains(",#genre#")
        && !lower.contains("#extm3u")
        && !lower.contains("#extinf:")
    {
        return clean.to_string();
    }
    let s1 = br_tag_re().replace_all(clean, "\n");
    let s2 = html_block_re().replace_all(&s1, "\n");
    s2.replace("&amp;", "&").replace("&AMP;", "&")
}

pub fn parse_live_playlist(input: &str) -> Vec<Value> {
    let normalized = normalize_live_text(input);
    let trimmed = normalized.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            return parse_live_json(&val);
        }
    }
    let upper_head = trimmed.chars().take(2048).collect::<String>().to_ascii_uppercase();
    if upper_head.starts_with("#EXTM3U") || upper_head.contains("#EXTINF:") {
        return parse_live_m3u(&normalized);
    }
    parse_live_txt(&normalized)
}

fn parse_extinf_title(line: &str) -> String {
    let mut in_quotes = false;
    let mut comma_pos = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                comma_pos = Some(idx);
                break;
            }
            _ => {}
        }
    }
    comma_pos
        .and_then(|pos| line.get(pos + 1..))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn parse_live_m3u(input: &str) -> Vec<Value> {
    let mut channels = Vec::new();
    let mut meta: HashMap<String, String> = HashMap::new();
    let mut headers: HashMap<String, String> = HashMap::new();
    let mut title = String::new();

    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXTINF:") {
            meta.clear();
            for cap in attr_re().captures_iter(line) {
                if let (Some(k), Some(v)) = (cap.get(1), cap.get(2)) {
                    meta.insert(k.as_str().to_string(), v.as_str().to_string());
                }
            }
            title = parse_extinf_title(line);
            continue;
        }
        if let Some(cap) = vlc_opt_re().captures(line) {
            let k = if cap.get(1).map(|m| m.as_str().eq_ignore_ascii_case("user-agent")).unwrap_or(false) {
                "User-Agent"
            } else {
                "Referer"
            };
            let v = cap.get(2).map(|m| m.as_str().trim()).unwrap_or("");
            if !v.is_empty() {
                headers.insert(k.to_string(), v.to_string());
            }
            continue;
        }
        if let Some(cap) = ext_http_re().captures(line) {
            if let Some(json_str) = cap.get(1).map(|m| m.as_str()) {
                if let Ok(v) = serde_json::from_str::<Value>(json_str) {
                    headers.extend(header_map_from_value(&v));
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if protocol_re().is_match(line) {
            let name = if !title.is_empty() {
                title.clone()
            } else if let Some(n) = meta.get("tvg-name").filter(|s| !s.is_empty()) {
                n.clone()
            } else {
                format!("频道 {}", channels.len() + 1)
            };
            let group = meta
                .get("group-title")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "未分组".to_string());
            let logo = meta.get("tvg-logo").cloned();
            let tvg_id = meta.get("tvg-id").cloned();
            add_channel(&mut channels, &name, &[line.to_string()], &group, logo, tvg_id, &headers);
        }
        // Reset per-entry state even when a non-comment line uses an unsupported protocol so headers never bleed.
        meta.clear();
        headers.clear();
        title.clear();
    }
    group_channels(channels)
}

fn parse_live_txt(input: &str) -> Vec<Value> {
    let mut channels = Vec::new();
    let mut group = "未分组".to_string();
    let empty_headers = HashMap::new();
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.to_ascii_lowercase().ends_with(",#genre#") {
            let g = line[..line.len() - 8].trim();
            group = if g.is_empty() { "未分组".to_string() } else { g.to_string() };
            continue;
        }
        let Some(comma) = line.find(',') else { continue };
        if comma == 0 {
            continue;
        }
        let name = line[..comma].trim();
        let raw_url = line[comma + 1..].trim();
        add_channel(&mut channels, name, &[raw_url.to_string()], &group, None, None, &empty_headers);
    }
    group_channels(channels)
}

fn parse_live_json(val: &Value) -> Vec<Value> {
    let mut channels = Vec::new();
    let add_item = |channels: &mut Vec<ParsedChannel>, item: &Value, default_group: &str| {
        let Some(obj) = item.as_object() else { return };
        let name = obj
            .get("name")
            .or_else(|| obj.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let mut raw_urls = Vec::new();
        if let Some(arr) = obj.get("urls").and_then(Value::as_array) {
            for u in arr {
                if let Some(s) = u.as_str() {
                    raw_urls.push(s.to_string());
                }
            }
        }
        if let Some(u) = obj.get("url").or_else(|| obj.get("playUrl")).and_then(Value::as_str) {
            raw_urls.push(u.to_string());
        }
        let mut headers = obj
            .get("header")
            .or_else(|| obj.get("headers"))
            .map(header_map_from_value)
            .unwrap_or_default();
        if let Some(ua) = obj.get("ua").or_else(|| obj.get("userAgent")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            headers.insert("User-Agent".into(), ua.to_string());
        }
        if let Some(rf) = obj.get("referer").or_else(|| obj.get("referrer")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            headers.insert("Referer".into(), rf.to_string());
        }
        let group = obj.get("group").and_then(Value::as_str).unwrap_or(default_group);
        let logo = obj.get("logo").and_then(Value::as_str).map(String::from);
        let tvg_id = obj.get("tvgId").and_then(Value::as_str).map(String::from);
        add_channel(channels, name, &raw_urls, group, logo, tvg_id, &headers);
    };

    if let Some(arr) = val.as_array() {
        for item in arr {
            add_item(&mut channels, item, "未分组");
        }
    } else if let Some(obj) = val.as_object() {
        if let Some(groups) = obj.get("groups").and_then(Value::as_array) {
            for g in groups {
                let gname = g.get("name").and_then(Value::as_str).unwrap_or("未分组");
                if let Some(chs) = g.get("channels").and_then(Value::as_array) {
                    for ch in chs {
                        add_item(&mut channels, ch, gname);
                    }
                }
            }
        } else if let Some(chs) = obj.get("channels").and_then(Value::as_array) {
            for ch in chs {
                add_item(&mut channels, ch, "未分组");
            }
        }
    }
    group_channels(channels)
}

pub fn resolve_epg_template(template: &str) -> String {
    let now = Local::now();
    let yyyy = now.format("%Y").to_string();
    let mm = now.format("%m").to_string();
    let dd = now.format("%d").to_string();
    let hh = now.format("%H").to_string();
    let date = format!("{yyyy}{mm}{dd}");
    let ts = now.timestamp().to_string();
    template
        .replace("{date}", &date)
        .replace("{yyyy}", &yyyy)
        .replace("{MM}", &mm)
        .replace("{dd}", &dd)
        .replace("{HH}", &hh)
        .replace("{timestamp}", &ts)
}

fn format_xmltv_date(value: &str) -> String {
    let trimmed = value.trim();
    let Some(cap) = xmltv_date_re().captures(trimmed) else {
        return trimmed.to_string();
    };
    let y = &cap[1];
    let m = &cap[2];
    let d = &cap[3];
    let h = &cap[4];
    let min = &cap[5];
    let s = &cap[6];
    let base = format!("{y}-{m}-{d}T{h}:{min}:{s}");
    match cap.get(7).map(|z| z.as_str()) {
        None => format!("{base}+08:00"),
        Some("Z") => format!("{base}Z"),
        Some(zone) if zone.len() == 5 => format!("{base}{}:{}", &zone[..3], &zone[3..]),
        Some(zone) => format!("{base}{zone}"),
    }
}

/// Non-backtracking XMLTV parser powered by `roxmltree` with gzip + byte & count safety limits.
pub fn parse_xmltv_bytes(raw: &[u8]) -> Result<Vec<Value>, String> {
    if raw.len() > MAX_EPG_BYTES {
        return Err("EPG download exceeds 32 MiB safety limit".into());
    }
    let xml_str = if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut decoder = GzDecoder::new(raw).take((MAX_EPG_BYTES + 1) as u64);
        let mut buf = Vec::new();
        decoder
            .read_to_end(&mut buf)
            .map_err(|e| format!("EPG gzip decode failed: {e}"))?;
        if buf.len() > MAX_EPG_BYTES {
            return Err("EPG XML exceeds 32 MiB safety limit".into());
        }
        String::from_utf8_lossy(&buf).into_owned()
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };

    let doc = roxmltree::Document::parse(&xml_str).map_err(|e| format!("EPG XML parse error: {e}"))?;
    // Map XMLTV <channel id="..."><display-name>...</display-name></channel> aliases for numeric IDs.
    let mut channel_display_names: HashMap<String, String> = HashMap::new();
    for node in doc.descendants() {
        if node.is_element() && node.tag_name().name().eq_ignore_ascii_case("channel") {
            let cid = node.attribute("id").unwrap_or("").trim();
            if cid.is_empty() {
                continue;
            }
            for child in node.children().filter(|c| c.is_element()) {
                if child.tag_name().name().eq_ignore_ascii_case("display-name") {
                    let dn = child.text().unwrap_or("").trim();
                    if !dn.is_empty() {
                        channel_display_names
                            .entry(cid.to_string())
                            .or_insert_with(|| dn.to_string());
                        break;
                    }
                }
            }
        }
    }

    let mut programs: Vec<Value> = Vec::new();
    for node in doc.descendants() {
        if !node.is_element() || !node.tag_name().name().eq_ignore_ascii_case("programme") {
            continue;
        }
        if programs.len() >= MAX_EPG_PROGRAMS {
            return Err("EPG programme count exceeds safety limit".into());
        }
        let raw_channel_id = node.attribute("channel").unwrap_or("").trim();
        let channel_id = if raw_channel_id.chars().all(|c| c.is_ascii_digit()) {
            channel_display_names
                .get(raw_channel_id)
                .map(String::as_str)
                .unwrap_or(raw_channel_id)
        } else {
            raw_channel_id
        };
        let start_raw = node.attribute("start").unwrap_or("").trim();
        let stop_raw = node.attribute("stop").unwrap_or(start_raw).trim();
        let mut title = String::new();
        let mut desc = String::new();
        for child in node.children().filter(|c| c.is_element()) {
            let tag = child.tag_name().name();
            if tag.eq_ignore_ascii_case("title") && title.is_empty() {
                title = child.text().unwrap_or("").trim().to_string();
            } else if tag.eq_ignore_ascii_case("desc") && desc.is_empty() {
                desc = child.text().unwrap_or("").trim().to_string();
            }
        }
        if channel_id.is_empty() || start_raw.is_empty() || title.is_empty() {
            continue;
        }
        let start = format_xmltv_date(start_raw);
        let stop = format_xmltv_date(stop_raw);
        let mut obj = Map::new();
        obj.insert("channelId".into(), Value::String(channel_id.to_string()));
        obj.insert("title".into(), Value::String(title));
        obj.insert("start".into(), Value::String(start));
        obj.insert("stop".into(), Value::String(stop));
        if !desc.is_empty() {
            obj.insert("description".into(), Value::String(desc));
        }
        programs.push(Value::Object(obj));
    }
    programs.sort_by(|a, b| {
        let sa = a.get("start").and_then(Value::as_str).unwrap_or("");
        let sb = b.get("start").and_then(Value::as_str).unwrap_or("");
        let ta = chrono::DateTime::parse_from_rfc3339(sa).ok().map(|dt| dt.timestamp_millis());
        let tb = chrono::DateTime::parse_from_rfc3339(sb).ok().map(|dt| dt.timestamp_millis());
        match (ta, tb) {
            (Some(xa), Some(xb)) => xa.cmp(&xb),
            _ => sa.cmp(sb),
        }
    });
    Ok(programs)
}

struct CachedLiveGroups {
    cached_at: Instant,
    groups: Vec<Value>,
}

const LIVE_GROUPS_CACHE_TTL: Duration = Duration::from_secs(600);
const LIVE_GROUPS_CACHE_CAP: usize = 32;

pub struct NativeLiveEpgService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    playlists_dir: PathBuf,
    groups_cache: Arc<RwLock<HashMap<String, CachedLiveGroups>>>,
}

impl NativeLiveEpgService {
    pub fn new(db: Arc<AppDatabase>, http: reqwest::Client, user_data_dir: PathBuf) -> Self {
        Self {
            db,
            http,
            playlists_dir: user_data_dir.join("playlists"),
            groups_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn invalidate_source(&self, source_id: &str) {
        self.groups_cache.write().await.remove(source_id);
    }

    pub fn managed_playlist_path(&self, source_id: &str) -> PathBuf {
        let safe_id = if !source_id.is_empty()
            && source_id.len() <= 64
            && source_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            source_id.to_string()
        } else {
            sha1_id20(source_id)
        };
        self.playlists_dir.join(format!("{safe_id}.playlist"))
    }

    pub async fn load_groups(&self, source_id: &str, force: bool) -> Result<Vec<Value>, String> {
        if !force {
            if let Some(hit) = self.groups_cache.read().await.get(source_id) {
                if hit.cached_at.elapsed() < LIVE_GROUPS_CACHE_TTL {
                    return Ok(hit.groups.clone());
                }
            }
        }
        let sources = self.db.list_live_sources().map_err(|e| e.to_string())?;
        let source = sources
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| "直播来源不存在或已删除".to_string())?;
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("").trim();
        let text = if endpoint.starts_with("fnd-local://") {
            let path = self.managed_playlist_path(source_id);
            tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| format!("读取本地直播列表失败: {e}"))?
        } else {
            ssrf_proxy::validate_outbound_url(endpoint, false, None)?;
            let mut req = self.http.get(endpoint).timeout(Duration::from_secs(15));
            if let Some(hdrs) = source.get("headers").and_then(Value::as_object) {
                for (k, v) in hdrs {
                    if let Some(sv) = v.as_str() {
                        if !sv.contains('\r') && !sv.contains('\n') {
                            req = req.header(k.as_str(), sv);
                        }
                    }
                }
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("拉取直播列表失败: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("直播列表返回 HTTP {}", resp.status().as_u16()));
            }
            let bytes = ssrf_proxy::read_response_capped(resp, MAX_LIVE_PLAYLIST_BYTES)
                .await
                .map_err(|e| format!("读取直播列表响应失败: {e}"))?;
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let groups = parse_live_playlist(&text);
        {
            let mut cache = self.groups_cache.write().await;
            cache.retain(|_, v| v.cached_at.elapsed() < LIVE_GROUPS_CACHE_TTL);
            if cache.len() >= LIVE_GROUPS_CACHE_CAP {
                if let Some(oldest_k) = cache
                    .iter()
                    .min_by_key(|(_, v)| v.cached_at)
                    .map(|(k, _)| k.clone())
                {
                    cache.remove(&oldest_k);
                }
            }
            cache.insert(
                source_id.to_string(),
                CachedLiveGroups {
                    cached_at: Instant::now(),
                    groups: groups.clone(),
                },
            );
        }
        Ok(groups)
    }

    pub async fn search_channels(&self, keyword: &str) -> Result<Vec<Value>, String> {
        let term = keyword.trim().to_lowercase();
        if term.is_empty() {
            return Ok(Vec::new());
        }
        let enabled_live: Vec<Value> = self
            .db
            .list_live_sources()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|s| s.get("enabled").and_then(Value::as_bool) == Some(true))
            .collect();
        let health_list = self.db.list_source_health().unwrap_or_default();
        let mut health_ok: HashMap<String, (bool, i64)> = HashMap::new();
        for h in health_list {
            if let Some(sid) = h.get("sourceId").and_then(Value::as_str) {
                health_ok.insert(
                    sid.to_string(),
                    (
                        h.get("ok").and_then(Value::as_bool).unwrap_or(true),
                        h.get("latencyMs").and_then(Value::as_i64).unwrap_or(999_999),
                    ),
                );
            }
        }

        let mut matches = Vec::new();
        let mut seen = HashSet::new();
        let mut uncached = Vec::new();

        {
            let cache = self.groups_cache.read().await;
            for src in &enabled_live {
                let sid = src.get("id").and_then(Value::as_str).unwrap_or("");
                let sname = src.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(entry) = cache.get(sid).filter(|e| e.cached_at.elapsed() < LIVE_GROUPS_CACHE_TTL) {
                    if Self::collect_matches(sid, sname, &entry.groups, &term, &mut seen, &mut matches) {
                        return Ok(matches);
                    }
                } else if health_ok.get(sid).map(|(ok, _)| *ok).unwrap_or(true) {
                    uncached.push(src.clone());
                }
            }
        }

        uncached.sort_by_key(|s| {
            let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
            health_ok.get(sid).map(|(_, lat)| *lat).unwrap_or(999_999)
        });
        uncached.truncate(8);

        let mut handles = Vec::new();
        for src in uncached {
            let sid = src.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let sname = src.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let svc = Self {
                db: Arc::clone(&self.db),
                http: self.http.clone(),
                playlists_dir: self.playlists_dir.clone(),
                groups_cache: Arc::clone(&self.groups_cache),
            };
            handles.push(tokio::spawn(async move {
                let res = tokio::time::timeout(Duration::from_secs(3), svc.load_groups(&sid, false)).await;
                (sid, sname, res.ok().and_then(Result::ok))
            }));
        }
        for h in handles {
            if let Ok((sid, sname, Some(groups))) = h.await {
                if Self::collect_matches(&sid, &sname, &groups, &term, &mut seen, &mut matches) {
                    break;
                }
            }
        }
        Ok(matches)
    }

    fn collect_matches(
        sid: &str,
        sname: &str,
        groups: &[Value],
        term: &str,
        seen: &mut HashSet<String>,
        matches: &mut Vec<Value>,
    ) -> bool {
        for g in groups {
            let gname = g.get("name").and_then(Value::as_str).unwrap_or("");
            if let Some(chs) = g.get("channels").and_then(Value::as_array) {
                for ch in chs {
                    let cname = ch.get("name").and_then(Value::as_str).unwrap_or("");
                    if !cname.to_lowercase().contains(term) {
                        continue;
                    }
                    let cid = ch.get("id").and_then(Value::as_str).unwrap_or("");
                    let key = format!("{sid}\0{cid}");
                    if !seen.insert(key) {
                        continue;
                    }
                    matches.push(json!({
                        "sourceId": sid,
                        "sourceName": sname,
                        "channelId": cid,
                        "name": cname,
                        "group": gname
                    }));
                    if matches.len() >= 120 {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub async fn speed_test(&self, source_id: &str, channel_id: &str) -> Result<Vec<Value>, String> {
        let groups = self.load_groups(source_id, false).await?;
        let mut target: Option<Value> = None;
        for g in &groups {
            if let Some(chs) = g.get("channels").and_then(Value::as_array) {
                if let Some(found) = chs.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(channel_id)) {
                    target = Some(found.clone());
                    break;
                }
            }
        }
        let ch = target.ok_or_else(|| "频道不存在".to_string())?;
        let ch_headers = ch.get("headers").map(header_map_from_value).unwrap_or_default();
        let mut routes: Vec<(String, HashMap<String, String>)> = Vec::new();
        let mut seen = HashSet::new();
        if let Some(arr) = ch.get("routes").and_then(Value::as_array) {
            for r in arr {
                if let Some(u) = r.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    if seen.insert(u.to_string()) {
                        let rh = r.get("headers").map(header_map_from_value).unwrap_or_else(|| ch_headers.clone());
                        routes.push((u.to_string(), rh));
                    }
                }
            }
        }
        if routes.is_empty() {
            if let Some(u) = ch.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                if seen.insert(u.to_string()) {
                    routes.push((u.to_string(), ch_headers.clone()));
                }
            }
            if let Some(arr) = ch.get("urls").and_then(Value::as_array) {
                for u in arr {
                    if let Some(s) = u.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if seen.insert(s.to_string()) {
                            routes.push((s.to_string(), ch_headers.clone()));
                        }
                    }
                }
            }
        }

        let sem = Arc::new(tokio::sync::Semaphore::new(6));
        let mut tasks = Vec::new();
        for (index, (url, hdrs)) in routes.into_iter().take(24).enumerate() {
            let client = self.http.clone();
            let sem_c = Arc::clone(&sem);
            tasks.push(tokio::spawn(async move {
                let _permit = match sem_c.acquire_owned().await {
                    Ok(p) => p,
                    Err(_) => {
                        return json!({ "index": index, "ok": false, "latencyMs": 0, "bytes": 0, "kbps": 0, "message": "测速取消" });
                    }
                };
                let lower = url.to_ascii_lowercase();
                if !lower.starts_with("http://") && !lower.starts_with("https://") {
                    return json!({
                        "index": index,
                        "ok": true,
                        "latencyMs": 0,
                        "bytes": 0,
                        "kbps": 0,
                        "message": "协议不支持预检"
                    });
                }
                if ssrf_proxy::validate_outbound_url(&url, false, None).is_err() {
                    return json!({
                        "index": index,
                        "ok": false,
                        "latencyMs": 0,
                        "bytes": 0,
                        "kbps": 0,
                        "message": "地址已被安全策略拦截"
                    });
                }
                let started = Instant::now();
                let mut req = client
                    .get(&url)
                    .header("Range", "bytes=0-65535")
                    .timeout(Duration::from_secs(6));
                for (k, v) in &hdrs {
                    req = req.header(k.as_str(), v.as_str());
                }
                let mut send_res = req.send().await;
                if let Ok(ref resp) = send_res {
                    if resp.status().as_u16() == 416 {
                        let mut retry = client.get(&url).timeout(Duration::from_secs(6));
                        for (k, v) in &hdrs {
                            retry = retry.header(k.as_str(), v.as_str());
                        }
                        send_res = retry.send().await;
                    }
                }
                match send_res {
                    Ok(mut resp) => {
                        let status = resp.status();
                        let ok = status.is_success() || status.as_u16() == 206;
                        let mut bytes = 0usize;
                        if ok {
                            while bytes < 65536 {
                                match tokio::time::timeout(Duration::from_secs(2), resp.chunk()).await {
                                    Ok(Ok(Some(chunk))) => bytes += chunk.len(),
                                    _ => break,
                                }
                            }
                        }
                        let latency_ms = started.elapsed().as_millis().max(1) as u64;
                        let kbps = (bytes as u64 * 8) / latency_ms.max(1);
                        if ok {
                            json!({ "index": index, "ok": true, "latencyMs": latency_ms, "bytes": bytes, "kbps": kbps })
                        } else {
                            json!({ "index": index, "ok": false, "latencyMs": latency_ms, "bytes": 0, "kbps": 0, "message": format!("HTTP {}", status.as_u16()) })
                        }
                    }
                    Err(_) => {
                        let latency_ms = started.elapsed().as_millis().max(1) as u64;
                        json!({ "index": index, "ok": false, "latencyMs": latency_ms, "bytes": 0, "kbps": 0, "message": "连接失败" })
                    }
                }
            }));
        }

        let mut results = Vec::with_capacity(tasks.len());
        for t in tasks {
            if let Ok(v) = t.await {
                results.push(v);
            }
        }
        results.sort_by_key(|v| v.get("index").and_then(Value::as_u64).unwrap_or(0));
        Ok(results)
    }

    pub async fn toggle_favorite(&self, live_source_id: &str, channel_id: &str) -> Result<Value, String> {
        let favs = self.db.list_live_favorites().map_err(|e| e.to_string())?;
        let exists = favs.iter().any(|item| {
            item.get("liveSourceId").and_then(Value::as_str) == Some(live_source_id)
                && item.get("channelId").and_then(Value::as_str) == Some(channel_id)
        });
        if exists {
            self.db
                .remove_live_favorite(live_source_id, channel_id)
                .map_err(|e| e.to_string())?;
            return Ok(json!({ "favorite": false }));
        }
        let groups = self.load_groups(live_source_id, false).await?;
        let mut found = None;
        for g in &groups {
            if let Some(chs) = g.get("channels").and_then(Value::as_array) {
                if let Some(c) = chs.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(channel_id)) {
                    found = Some(c.clone());
                    break;
                }
            }
        }
        let ch = found.ok_or_else(|| "频道不存在".to_string())?;
        let mut entry = Map::new();
        entry.insert("liveSourceId".into(), Value::String(live_source_id.to_string()));
        entry.insert("channelId".into(), Value::String(channel_id.to_string()));
        entry.insert("channelName".into(), ch.get("name").cloned().unwrap_or(Value::String(String::new())));
        entry.insert("group".into(), ch.get("group").cloned().unwrap_or(Value::String("未分组".into())));
        let primary_url = ch.get("url").cloned().unwrap_or(Value::String(String::new()));
        let urls = ch
            .get("urls")
            .cloned()
            .unwrap_or_else(|| Value::Array(vec![primary_url.clone()]));
        entry.insert("url".into(), primary_url);
        entry.insert("urls".into(), urls);
        entry.insert("createdAt".into(), Value::String(now_iso()));
        if let Some(logo) = ch.get("logo").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
            entry.insert("logo".into(), logo.clone());
        }
        if let Some(tvg) = ch.get("tvgId").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
            entry.insert("tvgId".into(), tvg.clone());
        }
        self.db
            .save_live_favorite(&Value::Object(entry))
            .map_err(|e| e.to_string())?;
        Ok(json!({ "favorite": true }))
    }

    pub async fn refresh_epg(&self, source_id: &str) -> Result<Value, String> {
        let sources = self.db.list_live_sources().map_err(|e| e.to_string())?;
        let source = sources
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(source_id));
        let Some(epg_tpl) = source
            .as_ref()
            .and_then(|s| s.get("epg"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(json!({ "count": 0 }));
        };
        let url = resolve_epg_template(epg_tpl);
        ssrf_proxy::validate_outbound_url(&url, false, None)?;
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("拉取 EPG 失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("EPG 返回 HTTP {}", resp.status().as_u16()));
        }
        let bytes = ssrf_proxy::read_response_capped(resp, MAX_EPG_BYTES)
            .await
            .map_err(|e| format!("读取 EPG 响应失败: {e}"))?;
        let db_c = Arc::clone(&self.db);
        let sid_c = source_id.to_string();
        let count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
            let programs = parse_xmltv_bytes(&bytes)?;
            let cnt = programs.len();
            db_c.replace_epg(&sid_c, &programs).map_err(|e| e.to_string())?;
            Ok(cnt)
        })
        .await
        .map_err(|e| format!("EPG 解析写入任务失败: {e}"))??;
        let _ = self
            .db
            .set_setting(&format!("epg.lastRefresh.{source_id}"), &now_iso(), &now_iso());
        Ok(json!({ "count": count }))
    }
}
