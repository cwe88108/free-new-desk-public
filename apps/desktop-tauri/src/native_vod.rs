use crate::db::AppDatabase;
use crate::native_companion::NativeCompanionService;
use crate::native_quickjs::NativeQuickJsService;
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const MAX_VOD_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

fn direct_media_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\.(?:m3u8|mp4|m4v|flv|mpd|ts|mkv|webm|aac|m4a)(?:[?#&]|$)").expect("direct media regex")
    })
}

fn looks_like_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:https?://|proxy://|rtmp://|rtsp://|/)").expect("url regex"))
}

pub fn val_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn val_i64(v: Option<&Value>, fallback: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64).unwrap_or(fallback),
        _ => fallback,
    }
}

fn val_bool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    }
}

fn parse_headers_value(v: Option<&Value>) -> Option<Map<String, Value>> {
    let parsed_owned;
    let obj = match v {
        Some(Value::Object(m)) => m,
        Some(Value::String(s)) if s.trim().starts_with('{') => {
            parsed_owned = serde_json::from_str::<Value>(s.trim()).ok()?;
            parsed_owned.as_object()?
        }
        _ => return None,
    };
    let mut out = Map::new();
    for (k, val) in obj {
        let s = match val {
            Value::String(sv) => Some(sv.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if let Some(sv) = s {
            if !sv.contains('\r') && !sv.contains('\n') && !k.contains('\r') && !k.contains('\n') {
                out.insert(k.clone(), Value::String(sv));
            }
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn json_list_slice(raw: &Value) -> Vec<&Value> {
    if let Some(arr) = raw.get("items").and_then(Value::as_array) {
        return arr.iter().filter(|v| v.is_object()).collect();
    }
    if let Some(arr) = raw.get("list").and_then(Value::as_array) {
        return arr.iter().filter(|v| v.is_object()).collect();
    }
    if let Some(data) = raw.get("data").and_then(Value::as_object) {
        if let Some(arr) = data.get("list").and_then(Value::as_array) {
            return arr.iter().filter(|v| v.is_object()).collect();
        }
        if let Some(arr) = data.get("content").and_then(Value::as_array) {
            return arr.iter().filter(|v| v.is_object()).collect();
        }
    }
    Vec::new()
}

fn map_video_cards(rows: Vec<&Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(rows.len());
    for item in rows {
        let id = val_str(item.get("id").or_else(|| item.get("vod_id")).or_else(|| item.get("path")));
        let name = val_str(item.get("name").or_else(|| item.get("vod_name")).or_else(|| item.get("title")));
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let poster = val_str(item.get("poster").or_else(|| item.get("vod_pic")).or_else(|| item.get("pic")).or_else(|| item.get("thumb")));
        let remark = val_str(item.get("remark").or_else(|| item.get("vod_remarks")).or_else(|| item.get("remarks")).or_else(|| item.get("note")).or_else(|| item.get("type")));
        let rating = val_str(item.get("vod_score").or_else(|| item.get("score")).or_else(|| item.get("rating")));
        let action = val_str(item.get("action"));
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id));
        obj.insert("name".into(), Value::String(name));
        if !poster.is_empty() {
            obj.insert("poster".into(), Value::String(poster));
        }
        if !remark.is_empty() {
            obj.insert("remark".into(), Value::String(remark));
        }
        if !rating.is_empty() {
            obj.insert("rating".into(), Value::String(rating));
        }
        if !action.is_empty() {
            obj.insert("action".into(), Value::String(action));
        }
        out.push(Value::Object(obj));
    }
    out
}

pub fn parse_cms_categories(raw: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // Direct `categories` array first
    if let Some(arr) = raw.get("categories").and_then(Value::as_array) {
        for item in arr {
            let id = val_str(item.get("id").or_else(|| item.get("type_id")).or_else(|| item.get("tid")));
            let name = val_str(item.get("name").or_else(|| item.get("type_name")).or_else(|| item.get("title")));
            if !id.is_empty() && !name.is_empty() && seen.insert(id.clone()) {
                let mut o = Map::new();
                o.insert("id".into(), Value::String(id));
                o.insert("name".into(), Value::String(name));
                out.push(Value::Object(o));
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    let cls = raw.get("class").or_else(|| raw.get("data").and_then(|d| d.get("class")));
    let mut rows: Vec<Value> = Vec::new();
    match cls {
        Some(Value::Array(arr)) => {
            for v in arr {
                if v.is_object() {
                    rows.push(v.clone());
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                if let Some(o) = v.as_object() {
                    let mut m = o.clone();
                    m.entry("id").or_insert_with(|| Value::String(k.clone()));
                    rows.push(Value::Object(m));
                } else {
                    rows.push(json!({ "id": k, "name": v }));
                }
            }
        }
        _ => {}
    }
    for row in rows {
        let id = val_str(row.get("type_id").or_else(|| row.get("id")).or_else(|| row.get("tid")));
        let name = val_str(row.get("type_name").or_else(|| row.get("name")).or_else(|| row.get("title")));
        let pid = val_str(row.get("type_pid").or_else(|| row.get("pid")).or_else(|| row.get("parentId")).or_else(|| row.get("parent_id")));
        if id.is_empty() || name.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut o = Map::new();
        o.insert("id".into(), Value::String(id.clone()));
        o.insert("name".into(), Value::String(name));
        if !pid.is_empty() && pid != "0" && pid != id {
            o.insert("parentId".into(), Value::String(pid));
        }
        out.push(Value::Object(o));
    }
    out
}

pub fn parse_cms_filters(raw: &Value) -> Map<String, Value> {
    let root = raw
        .get("filters")
        .or_else(|| raw.get("filter"))
        .or_else(|| raw.get("data").and_then(|d| d.get("filters").or_else(|| d.get("filter"))));
    let mut out = Map::new();
    let Some(obj) = root.and_then(Value::as_object) else {
        return out;
    };
    for (cat_id, list_val) in obj {
        let Some(arr) = list_val.as_array() else { continue };
        let mut filters = Vec::new();
        for item in arr {
            if !item.is_object() {
                continue;
            }
            let key = val_str(item.get("key").or_else(|| item.get("id")).or_else(|| item.get("field")));
            if key.is_empty() {
                continue;
            }
            let name = {
                let n = val_str(item.get("name").or_else(|| item.get("title")));
                if n.is_empty() { key.clone() } else { n }
            };
            let opts_raw = item.get("value").or_else(|| item.get("values")).or_else(|| item.get("options"));
            let mut options = Vec::new();
            if let Some(opt_arr) = opts_raw.and_then(Value::as_array) {
                for opt in opt_arr {
                    if !opt.is_object() {
                        continue;
                    }
                    let val = val_str(opt.get("v").or_else(|| opt.get("value")).or_else(|| opt.get("id")));
                    if val.is_empty() {
                        continue;
                    }
                    let label = {
                        let l = val_str(opt.get("n").or_else(|| opt.get("name")).or_else(|| opt.get("label")));
                        if l.is_empty() { val.clone() } else { l }
                    };
                    options.push(json!({ "label": label, "value": val }));
                }
            }
            if !options.is_empty() {
                filters.push(json!({ "key": key, "name": name, "options": options }));
            }
        }
        if !filters.is_empty() {
            out.insert(cat_id.clone(), Value::Array(filters));
        }
    }
    out
}

pub fn parse_episode_lines(flags_raw: &str, urls_raw: &str) -> Vec<Value> {
    let flags: Vec<&str> = flags_raw.split("$$$").collect();
    let lines: Vec<&str> = urls_raw.split("$$$").collect();
    let mut episodes = Vec::new();
    for (idx, line_raw) in lines.iter().enumerate() {
        let line = line_raw.trim();
        if line.is_empty() {
            continue;
        }
        let flag = flags
            .get(idx)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("线路{}", idx + 1));
        for entry_raw in line.split('#') {
            let trimmed = entry_raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (name, id) = if let Some((n, u)) = trimmed.split_once('$') {
                (n.trim().to_string(), u.trim().to_string())
            } else {
                (format!("播放 {}", episodes.len() + 1), trimmed.to_string())
            };
            if !id.is_empty() {
                let final_name = if name.is_empty() {
                    format!("播放 {}", episodes.len() + 1)
                } else {
                    name
                };
                episodes.push(json!({ "flag": flag, "id": id, "name": final_name }));
            }
        }
    }
    episodes
}

fn split_people(raw: &str) -> Vec<Value> {
    raw.split(|c| matches!(c, ',' | '，' | '/' | '|'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(24)
        .map(|s| Value::String(s.to_string()))
        .collect()
}

pub fn json_detail(item: &Value) -> Value {
    let id = val_str(item.get("vod_id").or_else(|| item.get("id")).or_else(|| item.get("path")));
    let name = val_str(item.get("vod_name").or_else(|| item.get("name")));
    let poster = val_str(item.get("vod_pic").or_else(|| item.get("pic")).or_else(|| item.get("thumb")));
    let remark = val_str(item.get("vod_remarks").or_else(|| item.get("remarks")).or_else(|| item.get("type")));
    let desc = val_str(item.get("vod_content").or_else(|| item.get("content")).or_else(|| item.get("vod_blurb")));
    let rating = val_str(item.get("vod_score").or_else(|| item.get("score")).or_else(|| item.get("rating")));
    let year = val_str(item.get("vod_year").or_else(|| item.get("year")));
    let area = val_str(item.get("vod_area").or_else(|| item.get("area")));
    let typ = val_str(item.get("type_name").or_else(|| item.get("vod_class")).or_else(|| item.get("type")));
    let director = val_str(item.get("vod_director").or_else(|| item.get("director")));
    let actors = split_people(&val_str(item.get("vod_actor").or_else(|| item.get("actor")).or_else(|| item.get("actors"))));
    let episodes = parse_episode_lines(
        &val_str(item.get("vod_play_from").or_else(|| item.get("play_from"))),
        &val_str(item.get("vod_play_url").or_else(|| item.get("play_url"))),
    );

    let mut out = Map::new();
    out.insert("id".into(), Value::String(id));
    out.insert("name".into(), Value::String(name));
    out.insert("episodes".into(), Value::Array(episodes));
    if !poster.is_empty() { out.insert("poster".into(), Value::String(poster)); }
    if !remark.is_empty() { out.insert("remark".into(), Value::String(remark)); }
    if !desc.is_empty() { out.insert("description".into(), Value::String(desc)); }
    if !rating.is_empty() { out.insert("rating".into(), Value::String(rating)); }
    if !year.is_empty() { out.insert("year".into(), Value::String(year)); }
    if !area.is_empty() { out.insert("area".into(), Value::String(area)); }
    if !typ.is_empty() { out.insert("type".into(), Value::String(typ)); }
    if !director.is_empty() { out.insert("director".into(), Value::String(director)); }
    if !actors.is_empty() { out.insert("actors".into(), Value::Array(actors)); }
    Value::Object(out)
}

// ─── Spider Result Normalizers (parity with result-normalizer.ts) ─────────────

pub fn normalize_spider_home(raw_text: &str) -> Value {
    let parsed: Value = serde_json::from_str(raw_text.trim()).unwrap_or_else(|_| json!({}));
    if let Some(arr) = parsed.as_array() {
        return json!({ "items": map_video_cards(arr.iter().filter(|v| v.is_object()).collect()) });
    }
    let items = map_video_cards(json_list_slice(&parsed));
    let categories = parse_cms_categories(&parsed);
    let filters = parse_cms_filters(&parsed);
    let mut out = Map::new();
    out.insert("items".into(), Value::Array(items));
    if !categories.is_empty() {
        out.insert("categories".into(), Value::Array(categories));
    }
    if !filters.is_empty() {
        out.insert("filters".into(), Value::Object(filters));
    }
    Value::Object(out)
}

pub fn normalize_spider_category(raw_text: &str, requested_page: u32) -> Value {
    let parsed: Value = serde_json::from_str(raw_text.trim()).unwrap_or_else(|_| json!({}));
    if let Some(arr) = parsed.as_array() {
        let items = map_video_cards(arr.iter().filter(|v| v.is_object()).collect());
        let has_more = !items.is_empty();
        return json!({ "page": requested_page, "hasMore": has_more, "items": items });
    }
    let data = parsed.get("data").filter(|v| v.is_object());
    let items = map_video_cards(json_list_slice(&parsed));
    let page = val_i64(parsed.get("page").or_else(|| data.and_then(|d| d.get("page"))), requested_page as i64).max(1);
    let raw_pc = val_i64(
        parsed
            .get("pagecount")
            .or_else(|| parsed.get("pageCount"))
            .or_else(|| parsed.get("totalPages"))
            .or_else(|| data.and_then(|d| d.get("pagecount").or_else(|| d.get("pageCount")).or_else(|| d.get("totalPages")))),
        0,
    );
    let sane_pc = if raw_pc > 0 && raw_pc < 1_000_000 { Some(raw_pc.max(page)) } else { None };
    let raw_total = val_i64(
        parsed
            .get("total")
            .or_else(|| parsed.get("totalItems"))
            .or_else(|| parsed.get("recordcount"))
            .or_else(|| data.and_then(|d| d.get("total").or_else(|| d.get("totalItems")).or_else(|| d.get("recordcount")))),
        0,
    );
    let sane_total = if raw_total > 0 && raw_total < 1_000_000 { Some(raw_total) } else { None };
    let explicit_more = parsed
        .get("hasMore")
        .and_then(Value::as_bool)
        .or_else(|| data.and_then(|d| d.get("hasMore").and_then(Value::as_bool)));
    let has_more = explicit_more.unwrap_or_else(|| match sane_pc {
        Some(pc) => page < pc,
        None => !items.is_empty(),
    });
    let mut out = Map::new();
    out.insert("page".into(), json!(page));
    out.insert("hasMore".into(), Value::Bool(has_more));
    if let Some(pc) = sane_pc {
        out.insert("totalPages".into(), json!(pc));
    }
    if let Some(t) = sane_total {
        out.insert("totalItems".into(), json!(t));
    }
    out.insert("items".into(), Value::Array(items));
    Value::Object(out)
}

pub fn normalize_spider_search(raw_text: &str, requested_page: u32) -> Value {
    let parsed: Value = serde_json::from_str(raw_text.trim()).unwrap_or_else(|_| json!({}));
    if let Some(arr) = parsed.as_array() {
        return json!({ "page": requested_page, "items": map_video_cards(arr.iter().filter(|v| v.is_object()).collect()) });
    }
    let page = val_i64(parsed.get("page"), requested_page as i64).max(1);
    let items = map_video_cards(json_list_slice(&parsed));
    json!({ "page": page, "items": items })
}

pub fn normalize_spider_detail_value(parsed: &Value, fallback_id: &str) -> Result<Value, String> {
    if let Some(obj) = parsed.as_object() {
        let id = val_str(obj.get("id"));
        let name = val_str(obj.get("name"));
        if !id.is_empty() && !name.is_empty() && obj.get("episodes").and_then(Value::as_array).is_some() {
            return Ok(parsed.clone());
        }
    }
    let list = json_list_slice(parsed);
    let item = list.first().copied().or_else(|| {
        parsed.as_object().and_then(|o| {
            let looks_like_vod = o.keys().any(|k| {
                let kl = k.to_ascii_lowercase();
                kl.starts_with("vod_") || matches!(kl.as_str(), "id" | "name" | "pic" | "content") || kl.starts_with("play_")
            });
            if looks_like_vod { Some(parsed) } else { None }
        })
    });
    let Some(vod_obj) = item else {
        let msg = val_str(parsed.get("msg").or_else(|| parsed.get("message")).or_else(|| parsed.get("error")));
        return Err(if msg.is_empty() { "Spider detail returned no video".into() } else { msg });
    };
    let mut det = json_detail(vod_obj);
    if let Some(o) = det.as_object_mut() {
        let cur_id = val_str(o.get("id"));
        let final_id = if !cur_id.is_empty() { cur_id } else { fallback_id.trim().to_string() };
        let cur_name = val_str(o.get("name"));
        let cur_remark = val_str(o.get("remark"));
        let final_name = if !cur_name.is_empty() {
            cur_name
        } else if !cur_remark.is_empty() {
            cur_remark
        } else {
            final_id.clone()
        };
        if final_id.is_empty() || final_name.is_empty() {
            return Err("Spider detail is missing id or name".into());
        }
        o.insert("id".into(), Value::String(final_id));
        o.insert("name".into(), Value::String(final_name));
    }
    Ok(det)
}

pub fn normalize_spider_detail(raw_text: &str, fallback_id: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(raw_text.trim()).unwrap_or_else(|_| json!({}));
    normalize_spider_detail_value(&parsed, fallback_id)
}

pub fn extract_spider_play_urls(raw_url: Option<&Value>) -> Vec<String> {
    let Some(v) = raw_url else { return Vec::new() };
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { Vec::new() } else { vec![t.to_string()] }
        }
        Value::Number(n) => vec![n.to_string()],
        Value::Array(arr) => {
            let mut out = Vec::new();
            let all_primitives = arr.len() >= 2 && arr.iter().all(|x| x.is_string() || x.is_number());
            if all_primitives {
                let mut i = 0;
                while i < arr.len() {
                    let cur = val_str(arr.get(i));
                    let next = if i + 1 < arr.len() { val_str(arr.get(i + 1)) } else { String::new() };
                    if !next.is_empty() && looks_like_url_re().is_match(&next) && !looks_like_url_re().is_match(&cur) {
                        out.push(next);
                        i += 2;
                        continue;
                    } else if !cur.is_empty() && looks_like_url_re().is_match(&cur) {
                        out.push(cur);
                    }
                    i += 1;
                }
                if !out.is_empty() {
                    return out;
                }
            }
            for entry in arr {
                if let Some(s) = entry.as_str().map(str::trim) {
                    if !s.is_empty() && looks_like_url_re().is_match(s) {
                        out.push(s.to_string());
                    }
                } else if entry.is_object() {
                    let u = val_str(entry.get("url").or_else(|| entry.get("playUrl")));
                    if !u.is_empty() {
                        out.push(u);
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

pub fn normalize_spider_play(raw_text: &str) -> Result<Value, String> {
    let trimmed = raw_text.trim();
    let parsed = match serde_json::from_str::<Value>(trimmed) {
        Ok(v) => v,
        Err(_) => {
            if trimmed.is_empty() {
                return Err("Spider play returned empty URL".into());
            }
            let is_http = trimmed.to_ascii_lowercase().starts_with("http://")
                || trimmed.to_ascii_lowercase().starts_with("https://");
            return Ok(json!({ "url": trimmed, "parse": !is_http }));
        }
    };
    if let Some(s) = parsed.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Err("Spider play returned empty URL".into());
        }
        let is_http = t.to_ascii_lowercase().starts_with("http://") || t.to_ascii_lowercase().starts_with("https://");
        return Ok(json!({ "url": t, "parse": !is_http }));
    }
    let candidates = extract_spider_play_urls(
        parsed.get("url").or_else(|| parsed.get("playUrl")).or_else(|| parsed.get("play_url")),
    );
    let url = candidates
        .first()
        .cloned()
        .unwrap_or_else(|| val_str(parsed.get("url").or_else(|| parsed.get("playUrl")).or_else(|| parsed.get("play_url"))));
    if url.is_empty() {
        let msg = val_str(parsed.get("msg").or_else(|| parsed.get("message")).or_else(|| parsed.get("error")));
        return Err(if msg.is_empty() { "Spider play returned no URL".into() } else { msg });
    }
    let mut merged_headers = parse_headers_value(parsed.get("headers").or_else(|| parsed.get("header"))).unwrap_or_default();
    let ua = val_str(parsed.get("userAgent").or_else(|| parsed.get("ua")));
    let referer = val_str(parsed.get("referer").or_else(|| parsed.get("ref")));
    if !ua.is_empty() && !merged_headers.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
        merged_headers.insert("User-Agent".into(), Value::String(ua.clone()));
    }
    if !referer.is_empty() && !merged_headers.keys().any(|k| k.eq_ignore_ascii_case("referer")) {
        merged_headers.insert("Referer".into(), Value::String(referer.clone()));
    }
    let parse = val_bool(parsed.get("parse")) || val_bool(parsed.get("jx"));
    let mut out = Map::new();
    out.insert("url".into(), Value::String(url));
    out.insert("parse".into(), Value::Bool(parse));
    if !merged_headers.is_empty() {
        out.insert("headers".into(), Value::Object(merged_headers));
    }
    if !ua.is_empty() {
        out.insert("userAgent".into(), Value::String(ua));
    }
    if !referer.is_empty() {
        out.insert("referer".into(), Value::String(referer));
    }
    if let Some(subs) = parsed.get("subtitles").or_else(|| parsed.get("subs")).and_then(Value::as_array) {
        let mapped: Vec<Value> = subs
            .iter()
            .filter_map(|s| {
                let u = val_str(s.get("url"));
                if u.is_empty() { return None; }
                let mut m = Map::new();
                m.insert("url".into(), Value::String(u));
                let n = val_str(s.get("name"));
                if !n.is_empty() { m.insert("name".into(), Value::String(n)); }
                let l = val_str(s.get("language").or_else(|| s.get("lang")));
                if !l.is_empty() { m.insert("language".into(), Value::String(l)); }
                Some(Value::Object(m))
            })
            .collect();
        if !mapped.is_empty() {
            out.insert("subtitles".into(), Value::Array(mapped));
        }
    }
    if let Some(dm_str) = parsed
        .get("danmaku")
        .or_else(|| parsed.get("danmakuUrl"))
        .or_else(|| parsed.get("danmu"))
        .and_then(|v| {
            v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or_else(|| {
                v.as_array().and_then(|arr| {
                    arr.iter().find_map(|item| {
                        item.as_str()
                            .or_else(|| item.get("url").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                })
            })
        })
    {
        out.insert("danmakuUrl".into(), Value::String(dm_str));
    }
    if let Some(drm) = parsed.get("drm").filter(|v| v.is_object() && !val_str(v.get("type")).is_empty()) {
        out.insert("drm".into(), drm.clone());
    }
    Ok(Value::Object(out))
}

// ─── Non-backtracking CMS XML Parser (`roxmltree`) ───────────────────────────

fn is_cms_xml(text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let lower = trimmed.chars().take(128).collect::<String>().to_ascii_lowercase();
    lower.starts_with("<?xml")
        || lower.starts_with("<rss")
        || lower.starts_with("<list")
        || lower.starts_with("<class")
}

fn child_text(node: roxmltree::Node<'_, '_>, names: &[&str]) -> String {
    for child in node.children().filter(|c| c.is_element()) {
        let tag = child.tag_name().name();
        if names.iter().any(|n| tag.eq_ignore_ascii_case(n)) {
            let txt = child.text().unwrap_or("").trim();
            if !txt.is_empty() {
                return txt.to_string();
            }
        }
    }
    String::new()
}

pub fn parse_cms_xml_items(xml: &str) -> Vec<Value> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for node in doc.descendants() {
        if !node.is_element() || !node.tag_name().name().eq_ignore_ascii_case("video") {
            continue;
        }
        let id = child_text(node, &["id", "vod_id"]);
        let name = child_text(node, &["name", "vod_name"]);
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let poster = child_text(node, &["pic", "vod_pic"]);
        let remark = child_text(node, &["note", "vod_remarks"]);
        let rating = child_text(node, &["score", "vod_score"]);
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id));
        obj.insert("name".into(), Value::String(name));
        if !poster.is_empty() { obj.insert("poster".into(), Value::String(poster)); }
        if !remark.is_empty() { obj.insert("remark".into(), Value::String(remark)); }
        if !rating.is_empty() { obj.insert("rating".into(), Value::String(rating)); }
        out.push(Value::Object(obj));
    }
    out
}

pub fn parse_cms_xml_categories(xml: &str) -> Vec<Value> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for node in doc.descendants() {
        if !node.is_element() || !node.tag_name().name().eq_ignore_ascii_case("ty") {
            continue;
        }
        let id = node
            .attribute("id")
            .or_else(|| node.attribute("type_id"))
            .unwrap_or("")
            .trim()
            .to_string();
        let name = node.text().unwrap_or("").trim().to_string();
        let pid = node
            .attribute("pid")
            .or_else(|| node.attribute("type_pid"))
            .or_else(|| node.attribute("parentId"))
            .or_else(|| node.attribute("parent_id"))
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() || name.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(id.clone()));
        obj.insert("name".into(), Value::String(name));
        if !pid.is_empty() && pid != "0" && pid != id {
            obj.insert("parentId".into(), Value::String(pid));
        }
        out.push(Value::Object(obj));
    }
    out
}

fn parse_cms_xml_detail(xml: &str, ids: &[String]) -> Result<Value, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("CMS XML 解析失败: {e}"))?;
    let mut fallback: Option<roxmltree::Node<'_, '_>> = None;
    let mut target: Option<roxmltree::Node<'_, '_>> = None;
    for node in doc.descendants() {
        if !node.is_element() || !node.tag_name().name().eq_ignore_ascii_case("video") {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(node);
        }
        let vid = child_text(node, &["id", "vod_id"]);
        if ids.iter().any(|wanted| wanted == &vid) {
            target = Some(node);
            break;
        }
    }
    let Some(node) = target.or(fallback) else {
        return Err("CMS 来源未返回指定影片".into());
    };
    let id = child_text(node, &["id", "vod_id"]);
    let name = child_text(node, &["name", "vod_name"]);
    let poster = child_text(node, &["pic", "vod_pic"]);
    let remark = child_text(node, &["note", "vod_remarks"]);
    let desc = child_text(node, &["des", "vod_content"]);
    let rating = child_text(node, &["score", "vod_score"]);
    let year = child_text(node, &["year", "vod_year"]);
    let area = child_text(node, &["area", "vod_area"]);
    let typ = child_text(node, &["type", "vod_class"]);
    let director = child_text(node, &["director", "vod_director"]);
    let actors = split_people(&child_text(node, &["actor", "vod_actor"]));
    let mut episodes = Vec::new();
    for dd in node.descendants() {
        if dd.is_element() && dd.tag_name().name().eq_ignore_ascii_case("dd") {
            let flag = dd
                .attribute("flag")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("线路{}", episodes.len() + 1));
            episodes.extend(parse_episode_lines(&flag, dd.text().unwrap_or("")));
        }
    }
    let mut out = Map::new();
    out.insert("id".into(), Value::String(id));
    out.insert("name".into(), Value::String(name));
    out.insert("episodes".into(), Value::Array(episodes));
    if !poster.is_empty() { out.insert("poster".into(), Value::String(poster)); }
    if !remark.is_empty() { out.insert("remark".into(), Value::String(remark)); }
    if !desc.is_empty() { out.insert("description".into(), Value::String(desc)); }
    if !rating.is_empty() { out.insert("rating".into(), Value::String(rating)); }
    if !year.is_empty() { out.insert("year".into(), Value::String(year)); }
    if !area.is_empty() { out.insert("area".into(), Value::String(area)); }
    if !typ.is_empty() { out.insert("type".into(), Value::String(typ)); }
    if !director.is_empty() { out.insert("director".into(), Value::String(director)); }
    if !actors.is_empty() { out.insert("actors".into(), Value::Array(actors)); }
    Ok(Value::Object(out))
}

fn html_tag_strip_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("html tag regex"))
}

fn compile_limited_regex(pattern: &str) -> Option<Regex> {
    if pattern.trim().is_empty() || pattern.len() > 2048 {
        return None;
    }
    regex::RegexBuilder::new(&format!("(?is){pattern}"))
        .size_limit(256 * 1024)
        .dfa_size_limit(256 * 1024)
        .build()
        .ok()
}

fn cms_pagination_json(payload: &Value, page: u32, item_count: usize) -> (i64, Option<i64>, bool) {
    let page_i = page as i64;
    let declared_pages = val_i64(payload.get("pagecount"), 0).max(0);
    let total = val_i64(payload.get("total").or_else(|| payload.get("recordcount")), 0).max(0);
    let declared_limit = val_i64(
        payload
            .get("limit")
            .or_else(|| payload.get("pagesize"))
            .or_else(|| payload.get("page_size"))
            .or_else(|| payload.get("pageSize")),
        0,
    )
    .max(0);
    if item_count == 0 {
        let total_pages = page_i.max(declared_pages);
        return (total_pages, if total > 0 { Some(total) } else { None }, false);
    }
    let eff_limit = if declared_limit > 0 {
        declared_limit
    } else {
        item_count as i64
    };
    let inferred = if total > 0 && eff_limit > 0 { (total + eff_limit - 1) / eff_limit } else { 0 };
    let total_pages = page_i.max(declared_pages).max(inferred);
    let has_page_or_total = declared_pages > 0 || total > 0;
    let has_more = page_i < total_pages
        || (!has_page_or_total && declared_limit > 0 && (item_count as i64) >= declared_limit)
        || (!has_page_or_total && declared_limit == 0 && item_count >= 20);
    let final_pages = if has_more && total_pages == page_i { page_i + 1 } else { total_pages };
    (final_pages, if total > 0 { Some(total) } else { None }, has_more)
}

fn cms_pagination_xml(xml: &str, page: u32, item_count: usize) -> (i64, Option<i64>, bool) {
    let page_i = page as i64;
    let mut declared_pages = 0i64;
    let mut total = 0i64;
    let mut declared_limit = 0i64;
    if let Ok(doc) = roxmltree::Document::parse(xml) {
        if let Some(list_node) = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("list"))
        {
            declared_pages = list_node
                .attribute("pagecount")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
                .max(0);
            total = list_node
                .attribute("recordcount")
                .or_else(|| list_node.attribute("total"))
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
                .max(0);
            declared_limit = list_node
                .attribute("pagesize")
                .or_else(|| list_node.attribute("limit"))
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
                .max(0);
        }
    }
    if item_count == 0 {
        let total_pages = page_i.max(declared_pages);
        return (total_pages, if total > 0 { Some(total) } else { None }, false);
    }
    let eff_limit = if declared_limit > 0 {
        declared_limit
    } else {
        item_count as i64
    };
    let inferred = if total > 0 && eff_limit > 0 { (total + eff_limit - 1) / eff_limit } else { 0 };
    let total_pages = page_i.max(declared_pages).max(inferred);
    let has_page_or_total = declared_pages > 0 || total > 0;
    let has_more = page_i < total_pages
        || (!has_page_or_total && declared_limit > 0 && (item_count as i64) >= declared_limit)
        || (!has_page_or_total && declared_limit == 0 && item_count >= 20);
    let final_pages = if has_more && total_pages == page_i { page_i + 1 } else { total_pages };
    (final_pages, if total > 0 { Some(total) } else { None }, has_more)
}

fn build_query_url(endpoint: &str, params: &[(&str, String)]) -> Result<String, String> {
    let mut url = url::Url::parse(endpoint).map_err(|e| format!("无效来源地址: {e}"))?;
    {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in params {
            if !v.is_empty() {
                pairs.append_pair(k, v);
            }
        }
    }
    Ok(url.to_string())
}

pub struct NativeVodService {
    pub db: Arc<AppDatabase>,
    pub http: reqwest::Client,
    pub companion: Arc<NativeCompanionService>,
    pub quickjs: Arc<NativeQuickJsService>,
}

impl NativeVodService {
    pub fn new(
        db: Arc<AppDatabase>,
        http: reqwest::Client,
        companion: Arc<NativeCompanionService>,
        quickjs: Arc<NativeQuickJsService>,
    ) -> Self {
        Self { db, http, companion, quickjs }
    }

    pub fn supports_native(&self, source: &Value) -> bool {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        matches!(
            kind,
            "T1_JSON"
                | "T0_XML"
                | "T4_EXT"
                | "DRIVE_ALIST"
                | "T3_XYQ"
                | "T3_XBPQ"
                | "T3_JS"
                | "T4_CATVOD"
                | "PLUGIN"
                | "T3_PY"
                | "T3_JAR"
        )
    }

    async fn http_get_text(&self, source: &Value, url: &str, timeout_ms: u64) -> Result<String, String> {
        crate::ssrf_proxy::validate_outbound_url(url, true, None)?;
        let mut req = self
            .http
            .get(url)
            .header("User-Agent", BROWSER_UA)
            .timeout(Duration::from_millis(timeout_ms));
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
            .map_err(|e| format!("[SOURCE_NETWORK_ERROR] 请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("[SOURCE_HTTP_{}] 来源返回 HTTP {}", resp.status().as_u16(), resp.status().as_u16()));
        }
        let bytes = crate::ssrf_proxy::read_response_capped(resp, MAX_VOD_RESPONSE_BYTES)
            .await
            .map_err(|e| format!("[SOURCE_NETWORK_ERROR] 读取响应失败: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn http_post_json(&self, source: &Value, url: &str, body: &Value, timeout_ms: u64) -> Result<Value, String> {
        crate::ssrf_proxy::validate_outbound_url(url, true, None)?;
        let mut req = self
            .http
            .post(url)
            .header("User-Agent", BROWSER_UA)
            .timeout(Duration::from_millis(timeout_ms))
            .json(body);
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
            .map_err(|e| format!("[SOURCE_NETWORK_ERROR] POST 请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("[SOURCE_HTTP_{}] 来源返回 HTTP {}", resp.status().as_u16(), resp.status().as_u16()));
        }
        let bytes = crate::ssrf_proxy::read_response_capped(resp, MAX_VOD_RESPONSE_BYTES)
            .await
            .map_err(|e| format!("[SOURCE_NETWORK_ERROR] {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("解析来源 JSON 失败: {e}"))
    }

    // ─── Native Source Operations ────────────────────────────────────────────────

    pub async fn home(&self, source: &Value) -> Result<Value, String> {
        let mut res = self.home_inner(source).await?;
        apply_visible_categories(&mut res, source);
        Ok(res)
    }

    async fn home_inner(&self, source: &Value) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        match kind {
            "T3_JAR" => {
                if self.companion.is_active() {
                    self.companion.spider_home(source).await
                } else if is_douban_source(source) {
                    self.douban_home().await
                } else {
                    let raw = self
                        .quickjs
                        .call_jvm_jar_source(source, &[("homeContent", vec![json!(true)]), ("home", vec![])], 20_000)
                        .await?;
                    let items = map_video_cards(json_list_slice(&raw));
                    let categories = parse_cms_categories(&raw);
                    let filters = parse_cms_filters(&raw);
                    let mut out = Map::new();
                    out.insert("items".into(), Value::Array(items));
                    if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                    if !filters.is_empty() { out.insert("filters".into(), Value::Object(filters)); }
                    Ok(Value::Object(out))
                }
            }
            "T1_JSON" => {
                let url = build_query_url(endpoint, &[("ac", "detail".into())])?;
                let text = self.http_get_text(source, &url, 15_000).await?;
                if is_cms_xml(&text) {
                    let items = parse_cms_xml_items(&text);
                    let mut categories = parse_cms_xml_categories(&text);
                    if categories.is_empty() {
                        for p in [vec![("ac", "list".to_string())], Vec::new()] {
                            if let Ok(u) = build_query_url(endpoint, &p) {
                                if let Ok(meta) = self.http_get_text(source, &u, 8_000).await {
                                    categories = parse_cms_xml_categories(&meta);
                                    if !categories.is_empty() { break; }
                                }
                            }
                        }
                    }
                    let mut out = Map::new();
                    out.insert("items".into(), Value::Array(items));
                    if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                    Ok(Value::Object(out))
                } else {
                    let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("CMS JSON 解析失败: {e}"))?;
                    let items = map_video_cards(json_list_slice(&parsed));
                    let mut categories = parse_cms_categories(&parsed);
                    let mut filters = parse_cms_filters(&parsed);
                    if categories.is_empty() {
                        for p in [vec![("ac", "list".to_string())], Vec::new()] {
                            if let Ok(u) = build_query_url(endpoint, &p) {
                                if let Ok(meta_txt) = self.http_get_text(source, &u, 8_000).await {
                                    if let Ok(meta) = serde_json::from_str::<Value>(&meta_txt) {
                                        if categories.is_empty() { categories = parse_cms_categories(&meta); }
                                        if filters.is_empty() { filters = parse_cms_filters(&meta); }
                                        if !categories.is_empty() { break; }
                                    }
                                }
                            }
                        }
                    }
                    let mut out = Map::new();
                    out.insert("items".into(), Value::Array(items));
                    if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                    if !filters.is_empty() { out.insert("filters".into(), Value::Object(filters)); }
                    Ok(Value::Object(out))
                }
            }
            "T0_XML" => {
                let url = build_query_url(endpoint, &[("ac", "videolist".into())])?;
                let xml = self.http_get_text(source, &url, 15_000).await?;
                let items = parse_cms_xml_items(&xml);
                let mut categories = parse_cms_xml_categories(&xml);
                if categories.is_empty() {
                    for p in [vec![("ac", "list".to_string())], Vec::new()] {
                        if let Ok(u) = build_query_url(endpoint, &p) {
                            if let Ok(meta) = self.http_get_text(source, &u, 8_000).await {
                                categories = parse_cms_xml_categories(&meta);
                                if !categories.is_empty() { break; }
                            }
                        }
                    }
                }
                let mut out = Map::new();
                out.insert("items".into(), Value::Array(items));
                if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                Ok(Value::Object(out))
            }
            "T4_EXT" => {
                let payload = self.type4_request(source, "home", &[("ac", "detail".into())], json!({}), 15_000).await?;
                let items = map_video_cards(json_list_slice(&payload));
                let categories = parse_cms_categories(&payload);
                let filters = parse_cms_filters(&payload);
                let mut out = Map::new();
                out.insert("items".into(), Value::Array(items));
                if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                if !filters.is_empty() { out.insert("filters".into(), Value::Object(filters)); }
                Ok(Value::Object(out))
            }
            "DRIVE_ALIST" => {
                let items = self.alist_list(source, "/").await?;
                Ok(json!({ "items": items }))
            }
            "T3_XYQ" | "T3_XBPQ" => self.rule_home(source).await,
            "T3_JS" | "T4_CATVOD" | "PLUGIN" | "T3_PY" => {
                let raw = self
                    .quickjs
                    .call_js_source(
                        source,
                        &[
                            ("homeContent", vec![json!(true)]),
                            ("home", vec![json!(true)]),
                            ("home", vec![]),
                        ],
                        20_000,
                    )
                    .await?;
                let mut items = map_video_cards(json_list_slice(&raw));
                let categories = parse_cms_categories(&raw);
                let filters = parse_cms_filters(&raw);
                if items.is_empty() {
                    if let Ok(vid) = self
                        .quickjs
                        .call_js_source(
                            source,
                            &[
                                ("homeVideoContent", vec![]),
                                ("homeVod", vec![]),
                                ("homeVideo", vec![]),
                            ],
                            12_000,
                        )
                        .await
                    {
                        items = map_video_cards(json_list_slice(&vid));
                    }
                }
                let mut out = Map::new();
                out.insert("items".into(), Value::Array(items));
                if !categories.is_empty() { out.insert("categories".into(), Value::Array(categories)); }
                if !filters.is_empty() { out.insert("filters".into(), Value::Object(filters)); }
                Ok(Value::Object(out))
            }
            _ => Err(format!("Unsupported native kind: {kind}")),
        }
    }

    pub async fn category(&self, source: &Value, category_id: &str, page: u32, filters: &Value) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let mut clean_filters: Vec<(String, String)> = Vec::new();
        if let Some(obj) = filters.as_object() {
            for (k, v) in obj {
                let sv = val_str(Some(v));
                if !sv.is_empty() {
                    clean_filters.push((k.clone(), sv));
                }
            }
        }
        match kind {
            "T3_JAR" => {
                if self.companion.is_active() {
                    self.companion.spider_category(source, category_id, page, filters).await
                } else if is_douban_source(source) {
                    self.douban_category(category_id, page).await
                } else {
                    let raw = self
                        .quickjs
                        .call_jvm_jar_source(
                            source,
                            &[
                                ("categoryContent", vec![json!(category_id), json!(page.to_string()), json!(true), filters.clone()]),
                                ("category", vec![json!(category_id), json!(page.to_string()), filters.clone()]),
                            ],
                            20_000,
                        )
                        .await?;
                    let items = map_video_cards(json_list_slice(&raw));
                    let (total_pages, total_items, has_more) = cms_pagination_json(&raw, page, items.len());
                    let mut out = Map::new();
                    out.insert("page".into(), json!(page));
                    out.insert("hasMore".into(), Value::Bool(has_more));
                    out.insert("totalPages".into(), json!(total_pages));
                    if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                    out.insert("items".into(), Value::Array(items));
                    Ok(Value::Object(out))
                }
            }
            "T1_JSON" => {
                let mut q: Vec<(&str, String)> = Vec::new();
                for (k, v) in &clean_filters {
                    q.push((k.as_str(), v.clone()));
                }
                q.push(("ac", "detail".into()));
                q.push(("t", category_id.to_string()));
                q.push(("pg", page.to_string()));
                if !clean_filters.is_empty() {
                    let fobj: Map<String, Value> = clean_filters.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
                    if let Ok(s) = serde_json::to_string(&fobj) {
                        q.push(("f", s));
                    }
                }
                let url = build_query_url(endpoint, &q)?;
                let text = self.http_get_text(source, &url, 15_000).await?;
                if is_cms_xml(&text) {
                    let items = parse_cms_xml_items(&text);
                    let (total_pages, total_items, has_more) = cms_pagination_xml(&text, page, items.len());
                    let mut out = Map::new();
                    out.insert("page".into(), json!(page));
                    out.insert("hasMore".into(), Value::Bool(has_more));
                    out.insert("totalPages".into(), json!(total_pages));
                    if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                    out.insert("items".into(), Value::Array(items));
                    Ok(Value::Object(out))
                } else {
                    let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("CMS JSON 解析失败: {e}"))?;
                    let items = map_video_cards(json_list_slice(&parsed));
                    let (total_pages, total_items, has_more) = cms_pagination_json(&parsed, page, items.len());
                    let mut out = Map::new();
                    out.insert("page".into(), json!(page));
                    out.insert("hasMore".into(), Value::Bool(has_more));
                    out.insert("totalPages".into(), json!(total_pages));
                    if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                    out.insert("items".into(), Value::Array(items));
                    Ok(Value::Object(out))
                }
            }
            "T0_XML" => {
                let mut q: Vec<(&str, String)> = Vec::new();
                for (k, v) in &clean_filters {
                    q.push((k.as_str(), v.clone()));
                }
                q.push(("ac", "videolist".into()));
                q.push(("t", category_id.to_string()));
                q.push(("pg", page.to_string()));
                let url = build_query_url(endpoint, &q)?;
                let xml = self.http_get_text(source, &url, 15_000).await?;
                let items = parse_cms_xml_items(&xml);
                let (total_pages, total_items, has_more) = cms_pagination_xml(&xml, page, items.len());
                let mut out = Map::new();
                out.insert("page".into(), json!(page));
                out.insert("hasMore".into(), Value::Bool(has_more));
                out.insert("totalPages".into(), json!(total_pages));
                if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                out.insert("items".into(), Value::Array(items));
                Ok(Value::Object(out))
            }
            "T4_EXT" => {
                let mut q: Vec<(&str, String)> = vec![
                    ("ac", "detail".into()),
                    ("t", category_id.to_string()),
                    ("pg", page.to_string()),
                ];
                if !clean_filters.is_empty() {
                    let fobj: Map<String, Value> = clean_filters.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
                    if let Ok(s) = serde_json::to_string(&fobj) {
                        q.push(("f", s));
                    }
                }
                let payload = self
                    .type4_request(source, "category", &q, json!({ "tid": category_id, "page": page, "extend": filters }), 15_000)
                    .await?;
                let items = map_video_cards(json_list_slice(&payload));
                let (total_pages, total_items, has_more) = cms_pagination_json(&payload, page, items.len());
                let mut out = Map::new();
                out.insert("page".into(), json!(page));
                out.insert("hasMore".into(), Value::Bool(has_more));
                out.insert("totalPages".into(), json!(total_pages));
                if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                out.insert("items".into(), Value::Array(items));
                Ok(Value::Object(out))
            }
            "DRIVE_ALIST" => {
                let items = self.alist_list(source, category_id).await?;
                Ok(json!({ "page": page, "hasMore": false, "items": items }))
            }
            "T3_XYQ" | "T3_XBPQ" => self.rule_category(source, category_id, page, filters).await,
            "T3_JS" | "T4_CATVOD" | "PLUGIN" | "T3_PY" => {
                let raw = self
                    .quickjs
                    .call_js_source(
                        source,
                        &[
                            ("categoryContent", vec![json!(category_id), json!(page.to_string()), json!(true), filters.clone()]),
                            ("category", vec![json!(category_id), json!(page), filters.clone()]),
                            ("category", vec![json!(category_id), json!(page.to_string()), filters.clone()]),
                        ],
                        20_000,
                    )
                    .await?;
                let items = map_video_cards(json_list_slice(&raw));
                let (total_pages, total_items, has_more) = cms_pagination_json(&raw, page, items.len());
                let mut out = Map::new();
                out.insert("page".into(), json!(page));
                out.insert("hasMore".into(), Value::Bool(has_more));
                out.insert("totalPages".into(), json!(total_pages));
                if let Some(t) = total_items { out.insert("totalItems".into(), json!(t)); }
                out.insert("items".into(), Value::Array(items));
                Ok(Value::Object(out))
            }
            _ => Err(format!("Unsupported native kind: {kind}")),
        }
    }

    pub async fn search(&self, source: &Value, keyword: &str, page: u32, timeout_ms: u64) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        match kind {
            "T3_JAR" => {
                if self.companion.is_active() {
                    self.companion.spider_search(source, keyword, page, timeout_ms).await
                } else if is_douban_source(source) {
                    self.douban_search(keyword, page).await
                } else {
                    let raw = self
                        .quickjs
                        .call_jvm_jar_source(
                            source,
                            &[
                                ("searchContent", vec![json!(keyword), json!(false), json!(page.to_string())]),
                                ("searchContent", vec![json!(keyword), json!(false)]),
                                ("search", vec![json!(keyword), json!(page.to_string())]),
                            ],
                            timeout_ms,
                        )
                        .await?;
                    Ok(json!({ "page": page, "items": map_video_cards(json_list_slice(&raw)) }))
                }
            }
            "T1_JSON" => {
                let url = build_query_url(endpoint, &[("ac", "detail".into()), ("wd", keyword.into()), ("pg", page.to_string())])?;
                let text = self.http_get_text(source, &url, timeout_ms).await?;
                let items = if is_cms_xml(&text) {
                    parse_cms_xml_items(&text)
                } else {
                    let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("CMS JSON 解析失败: {e}"))?;
                    map_video_cards(json_list_slice(&parsed))
                };
                Ok(json!({ "page": page, "items": items }))
            }
            "T0_XML" => {
                let url = build_query_url(endpoint, &[("ac", "videolist".into()), ("wd", keyword.into()), ("pg", page.to_string())])?;
                let xml = self.http_get_text(source, &url, timeout_ms).await?;
                Ok(json!({ "page": page, "items": parse_cms_xml_items(&xml) }))
            }
            "T4_EXT" => {
                let payload = self
                    .type4_request(
                        source,
                        "search",
                        &[("ac", "detail".into()), ("wd", keyword.into()), ("pg", page.to_string())],
                        json!({ "wd": keyword, "page": page }),
                        timeout_ms,
                    )
                    .await?;
                Ok(json!({ "page": page, "items": map_video_cards(json_list_slice(&payload)) }))
            }
            "DRIVE_ALIST" => {
                let home = self.alist_list(source, "/").await?;
                let kw = keyword.to_lowercase();
                let filtered: Vec<Value> = home
                    .into_iter()
                    .filter(|it| it.get("name").and_then(Value::as_str).unwrap_or("").to_lowercase().contains(&kw))
                    .collect();
                Ok(json!({ "page": page, "items": filtered }))
            }
            "T3_XYQ" | "T3_XBPQ" => self.rule_search(source, keyword, page, timeout_ms).await,
            "T3_JS" | "T4_CATVOD" | "PLUGIN" | "T3_PY" => {
                let raw = self
                    .quickjs
                    .call_js_source(
                        source,
                        &[
                            ("searchContent", vec![json!(keyword), json!(false), json!(page.to_string())]),
                            ("searchContent", vec![json!(keyword), json!(false)]),
                            ("search", vec![json!(keyword), json!(page)]),
                            ("search", vec![json!(keyword), json!(page.to_string())]),
                        ],
                        timeout_ms,
                    )
                    .await?;
                Ok(json!({ "page": page, "items": map_video_cards(json_list_slice(&raw)) }))
            }
            _ => Err(format!("Unsupported native kind: {kind}")),
        }
    }

    pub async fn detail(&self, source: &Value, ids: &[String]) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        match kind {
            "T3_JAR" => {
                if self.companion.is_active() {
                    self.companion.spider_detail(source, ids).await
                } else if is_douban_source(source) {
                    self.douban_detail(ids).await
                } else {
                    let raw = self
                        .quickjs
                        .call_jvm_jar_source(source, &[("detailContent", vec![json!(ids)]), ("detail", vec![json!(ids)])], 20_000)
                        .await?;
                    let list = json_list_slice(&raw);
                    let found = list.first().copied().unwrap_or(&raw);
                    Ok(json_detail(found))
                }
            }
            "T1_JSON" => {
                let url = build_query_url(endpoint, &[("ac", "detail".into()), ("ids", ids.join(","))])?;
                let text = self.http_get_text(source, &url, 15_000).await?;
                if is_cms_xml(&text) {
                    parse_cms_xml_detail(&text, ids)
                } else {
                    let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("CMS JSON 解析失败: {e}"))?;
                    let list = json_list_slice(&parsed);
                    let found = list
                        .iter()
                        .copied()
                        .find(|v| {
                            let id = val_str(v.get("vod_id").or_else(|| v.get("id")).or_else(|| v.get("path")));
                            ids.iter().any(|w| w == &id)
                        })
                        .or_else(|| list.first().copied())
                        .ok_or_else(|| "CMS 来源未返回指定影片".to_string())?;
                    Ok(json_detail(found))
                }
            }
            "T0_XML" => {
                let url = build_query_url(endpoint, &[("ac", "videolist".into()), ("ids", ids.join(","))])?;
                let xml = self.http_get_text(source, &url, 15_000).await?;
                parse_cms_xml_detail(&xml, ids)
            }
            "T4_EXT" => {
                let payload = self
                    .type4_request(source, "detail", &[("ac", "detail".into()), ("ids", ids.join(","))], json!({ "ids": ids }), 15_000)
                    .await?;
                let list = json_list_slice(&payload);
                let found = list
                    .first()
                    .copied()
                    .ok_or_else(|| "[TYPE4_RESULT_SHAPE_UNSUPPORTED] Detail returned no video".to_string())?;
                Ok(json_detail(found))
            }
            "DRIVE_ALIST" => {
                let p = ids.first().map(String::as_str).unwrap_or("/");
                let base = url::Url::parse(endpoint).map_err(|e| format!("无效 Alist 地址: {e}"))?;
                let api = base.join("/api/fs/get").map_err(|e| e.to_string())?;
                let payload = self.http_post_json(source, api.as_str(), &json!({ "path": p, "password": "" }), 12_000).await?;
                let data = payload.get("data").cloned().unwrap_or_else(|| json!({}));
                let name = {
                    let n = val_str(data.get("name"));
                    if !n.is_empty() { n } else { p.rsplit('/').next().unwrap_or(p).to_string() }
                };
                let raw = val_str(data.get("raw_url"));
                let sign = val_str(data.get("sign"));
                let episodes = if raw.is_empty() { Vec::new() } else { vec![json!({ "flag": "Alist", "id": raw, "name": "播放" })] };
                Ok(json!({ "id": p, "name": name, "description": sign, "episodes": episodes }))
            }
            "T3_XYQ" | "T3_XBPQ" => self.rule_detail(source, ids).await,
            "T3_JS" | "T4_CATVOD" | "PLUGIN" | "T3_PY" => {
                let first_id = ids.first().cloned().unwrap_or_default();
                let raw = self
                    .quickjs
                    .call_js_source(
                        source,
                        &[
                            ("detailContent", vec![json!(ids)]),
                            ("detail", vec![json!(ids)]),
                            ("detail", vec![json!(first_id)]),
                        ],
                        20_000,
                    )
                    .await?;
                let list = json_list_slice(&raw);
                let found = list
                    .first()
                    .copied()
                    .unwrap_or(&raw);
                Ok(json_detail(found))
            }
            _ => Err(format!("Unsupported native kind: {kind}")),
        }
    }

    pub async fn play_v2(&self, source: &Value, flag: &str, episode_id: &str) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let rev = source.get("configRevision").and_then(Value::as_str).unwrap_or("legacy");
        match kind {
            "T3_JAR" => {
                if self.companion.is_active() {
                    self.companion.spider_play_v2(source, flag, episode_id).await
                } else if is_douban_source(source) {
                    self.douban_play_v2(sid, rev, flag, episode_id)
                } else {
                    let raw = self
                        .quickjs
                        .call_jvm_jar_source(
                            source,
                            &[("playerContent", vec![json!(flag), json!(episode_id), json!("")]), ("play", vec![json!(flag), json!(episode_id)])],
                            20_000,
                        )
                        .await?;
                    let normalized = normalize_spider_play(&raw.to_string())?;
                    let url = normalized.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                    let requires_parser = normalized.get("parse").and_then(Value::as_bool).unwrap_or(false);
                    let mut cand = Map::new();
                    cand.insert("id".into(), Value::String("primary".into()));
                    cand.insert(
                        "target".into(),
                        if requires_parser {
                            json!({ "kind": "parser-input", "value": url, "parserIds": [] })
                        } else {
                            json!({ "kind": "media", "url": url })
                        },
                    );
                    cand.insert("seekability".into(), Value::String("unknown".into()));
                    if let Some(h) = normalized.get("headers").filter(|v| v.is_object()) {
                        cand.insert("headers".into(), h.clone());
                    }
                    let mut out = json!({
                        "schemaVersion": 2,
                        "sourceId": sid,
                        "configRevision": rev,
                        "originProfileId": "native-jvm-spider-v1",
                        "rawHints": { "flag": flag },
                        "resolutionIntent": if requires_parser { "parser" } else { "direct" },
                        "candidates": [Value::Object(cand)],
                        "drmStatus": if normalized.get("drm").is_some() { "declared-unsupported" } else { "none" }
                    });
                    if let Some(subs) = normalized.get("subtitles").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                        out["subtitles"] = subs.clone();
                    }
                    if let Some(dm) = normalized.get("danmakuUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        out["danmakuUrl"] = Value::String(dm.to_string());
                    }
                    Ok(out)
                }
            }
            "T4_EXT" => {
                let raw = self
                    .type4_request(source, "play", &[("ac", "play".into()), ("flag", flag.into()), ("id", episode_id.into())], json!({ "flag": flag, "id": episode_id }), 15_000)
                    .await?;
                let inner = if !val_str(raw.get("url").or_else(|| raw.get("playUrl")).or_else(|| raw.get("play_url"))).is_empty() {
                    raw.clone()
                } else {
                    raw.get("data").cloned().unwrap_or(raw)
                };
                let normalized = normalize_spider_play(&inner.to_string())?;
                let url = normalized.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                let requires_parser = normalized.get("parse").and_then(Value::as_bool).unwrap_or(false);
                let mut cand = Map::new();
                cand.insert("id".into(), Value::String("primary".into()));
                cand.insert(
                    "target".into(),
                    if requires_parser {
                        json!({ "kind": "parser-input", "value": url, "parserIds": [] })
                    } else {
                        json!({ "kind": "media", "url": url })
                    },
                );
                cand.insert("seekability".into(), Value::String("unknown".into()));
                if let Some(h) = normalized.get("headers").filter(|v| v.is_object()) {
                    cand.insert("headers".into(), h.clone());
                }
                let mut out = json!({
                    "schemaVersion": 2,
                    "sourceId": sid,
                    "configRevision": rev,
                    "originProfileId": source.get("type4Dialect").and_then(Value::as_str).unwrap_or("type4-default"),
                    "rawHints": { "flag": flag },
                    "resolutionIntent": if requires_parser { "parser" } else { "direct" },
                    "candidates": [Value::Object(cand)],
                    "drmStatus": if normalized.get("drm").is_some() { "declared-unsupported" } else { "none" }
                });
                if let Some(subs) = normalized.get("subtitles").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                    out["subtitles"] = subs.clone();
                }
                if let Some(dm) = normalized.get("danmakuUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out["danmakuUrl"] = Value::String(dm.to_string());
                }
                Ok(out)
            }
            "T1_JSON" | "T0_XML" | "DRIVE_ALIST" | "T3_XYQ" | "T3_XBPQ" => {
                let resolved_target = if matches!(kind, "T3_XYQ" | "T3_XBPQ") {
                    self.rule_play_url(source, episode_id)
                } else {
                    episode_id.to_string()
                };
                let is_direct = direct_media_re().is_match(&resolved_target) || kind == "DRIVE_ALIST";
                let mut cand = Map::new();
                cand.insert("id".into(), Value::String("primary".into()));
                cand.insert(
                    "target".into(),
                    if is_direct {
                        json!({ "kind": "media", "url": resolved_target })
                    } else {
                        json!({ "kind": "parser-input", "value": resolved_target, "parserIds": [] })
                    },
                );
                cand.insert("seekability".into(), Value::String("unknown".into()));
                if let Some(h) = source.get("headers").filter(|v| v.is_object()) {
                    cand.insert("headers".into(), h.clone());
                }
                Ok(json!({
                    "schemaVersion": 2,
                    "sourceId": sid,
                    "configRevision": rev,
                    "originProfileId": "native-rust-direct",
                    "rawHints": { "flag": flag },
                    "resolutionIntent": if is_direct { "direct" } else { "parser" },
                    "candidates": [Value::Object(cand)],
                    "drmStatus": "none"
                }))
            }
            "T3_JS" | "T4_CATVOD" | "PLUGIN" | "T3_PY" => {
                let raw = self
                    .quickjs
                    .call_js_source(
                        source,
                        &[
                            ("playerContent", vec![json!(flag), json!(episode_id), json!([])]),
                            ("play", vec![json!(flag), json!(episode_id), json!([])]),
                            ("play", vec![json!(flag), json!(episode_id)]),
                            ("player", vec![json!(flag), json!(episode_id)]),
                        ],
                        20_000,
                    )
                    .await?;
                let normalized = normalize_spider_play(&raw.to_string())?;
                let url = normalized.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                let requires_parser = normalized.get("parse").and_then(Value::as_bool).unwrap_or(false);
                let mut cand = Map::new();
                cand.insert("id".into(), Value::String("primary".into()));
                cand.insert(
                    "target".into(),
                    if requires_parser {
                        json!({ "kind": "parser-input", "value": url, "parserIds": [] })
                    } else {
                        json!({ "kind": "media", "url": url })
                    },
                );
                cand.insert("seekability".into(), Value::String("unknown".into()));
                if let Some(h) = normalized.get("headers").filter(|v| v.is_object()) {
                    cand.insert("headers".into(), h.clone());
                }
                let mut out = json!({
                    "schemaVersion": 2,
                    "sourceId": sid,
                    "configRevision": rev,
                    "originProfileId": "native-quickjs-ng-v1",
                    "rawHints": { "flag": flag },
                    "resolutionIntent": if requires_parser { "parser" } else { "direct" },
                    "candidates": [Value::Object(cand)],
                    "drmStatus": if normalized.get("drm").is_some() { "declared-unsupported" } else { "none" }
                });
                if let Some(subs) = normalized.get("subtitles").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                    out["subtitles"] = subs.clone();
                }
                if let Some(dm) = normalized.get("danmakuUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out["danmakuUrl"] = Value::String(dm.to_string());
                }
                Ok(out)
            }
            _ => Err(format!("Unsupported native kind: {kind}")),
        }
    }

    pub async fn resolve_play(&self, source: &Value, flag: &str, episode_id: &str) -> Result<Value, String> {
        let desc = self.play_v2(source, flag, episode_id).await?;
        let base_headers = source
            .get("headers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let source_play_url = source.get("playUrl").and_then(Value::as_str).unwrap_or("").trim();

        let mut candidates = Vec::new();
        if let Some(arr) = desc.get("candidates").and_then(Value::as_array) {
            for cand in arr {
                let target = cand.get("target").unwrap_or(&Value::Null);
                let raw_url = val_str(target.get("url").or_else(|| target.get("value")));
                if raw_url.is_empty() {
                    continue;
                }
                let mut final_headers = base_headers.clone();
                if let Some(ch) = cand.get("headers").and_then(Value::as_object) {
                    for (k, v) in ch {
                        final_headers.insert(k.clone(), v.clone());
                    }
                }
                let mut final_url = raw_url.clone();
                let play_url = {
                    let p = val_str(target.get("parserUrl"));
                    if !p.is_empty() { p } else { source_play_url.to_string() }
                };
                if play_url.len() >= 5
                    && play_url[..5].eq_ignore_ascii_case("json:")
                    && (raw_url.to_ascii_lowercase().starts_with("http://") || raw_url.to_ascii_lowercase().starts_with("https://"))
                {
                    let tpl = play_url[5..].trim();
                    let encoded: String = url::form_urlencoded::byte_serialize(raw_url.as_bytes()).collect();
                    let parser_ep = if tpl.contains("{url}") {
                        tpl.replace("{url}", &encoded)
                    } else {
                        format!("{tpl}{encoded}")
                    };
                    if crate::ssrf_proxy::validate_outbound_url(&parser_ep, true, None).is_ok() {
                        if let Ok(resp) = self
                            .http
                            .get(&parser_ep)
                            .header("User-Agent", BROWSER_UA)
                            .timeout(Duration::from_secs(10))
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                if let Ok(bytes) = crate::ssrf_proxy::read_response_capped(resp, 2 * 1024 * 1024).await {
                                    if let Ok(pjson) = serde_json::from_slice::<Value>(&bytes) {
                                        if let Some(u) = pjson.get("url").and_then(Value::as_str).map(str::trim) {
                                            if u.to_ascii_lowercase().starts_with("http://") || u.to_ascii_lowercase().starts_with("https://") {
                                                final_url = u.to_string();
                                                if let Some(extra) = pjson.get("header").or_else(|| pjson.get("headers")).and_then(Value::as_object) {
                                                    for (k, v) in extra {
                                                        if let Some(sv) = v.as_str() {
                                                            let kl = k.to_ascii_lowercase();
                                                            if !k.contains('\r')
                                                                && !k.contains('\n')
                                                                && !sv.contains('\r')
                                                                && !sv.contains('\n')
                                                                && !matches!(kl.as_str(), "host" | "content-length" | "transfer-encoding" | "connection")
                                                            {
                                                                final_headers.insert(k.clone(), Value::String(sv.to_string()));
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let is_direct = direct_media_re().is_match(&final_url);
                let target_kind = target.get("kind").and_then(Value::as_str).unwrap_or("");
                let parse = !is_direct && matches!(target_kind, "page-parse" | "parser-input");
                candidates.push(json!({
                    "url": final_url,
                    "headers": Value::Object(final_headers),
                    "parse": parse
                }));
            }
        }
        if candidates.is_empty() {
            return Err("片源未返回可播放地址".into());
        }
        let first_url = candidates[0].get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let first_headers = candidates[0].get("headers").cloned().unwrap_or_else(|| json!({}));
        let first_parse = candidates[0].get("parse").and_then(Value::as_bool).unwrap_or(false);
        let non_json_play_url = if source_play_url.to_ascii_lowercase().starts_with("http://")
            || source_play_url.to_ascii_lowercase().starts_with("https://")
        {
            let encoded: String = url::form_urlencoded::byte_serialize(first_url.as_bytes()).collect();
            if source_play_url.contains("{url}") {
                source_play_url.replace("{url}", &encoded)
            } else {
                format!("{source_play_url}{encoded}")
            }
        } else {
            String::new()
        };
        let needs_sniff = first_parse || !non_json_play_url.is_empty();
        let mut out = Map::new();
        out.insert("url".into(), Value::String(first_url.clone()));
        out.insert("headers".into(), first_headers);
        out.insert("candidates".into(), Value::Array(candidates));
        out.insert(
            "subtitles".into(),
            desc.get("subtitles").filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([])),
        );
        if let Some(dm) = desc.get("danmakuUrl").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.insert("danmakuUrl".into(), Value::String(dm.to_string()));
        }
        out.insert(
            "sourceName".into(),
            Value::String(
                source
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| source.get("id").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string(),
            ),
        );
        out.insert("needsSniff".into(), Value::Bool(needs_sniff));
        if !non_json_play_url.is_empty() {
            out.insert("sniffUrl".into(), Value::String(non_json_play_url));
        } else if needs_sniff {
            out.insert("sniffUrl".into(), Value::String(first_url));
        }
        Ok(Value::Object(out))
    }

    pub async fn action(&self, source: &Value, action_str: &str) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "T3_JAR" && self.companion.is_active() {
            return self.companion.spider_action(source, action_str).await;
        }
        Ok(json!({ "data": "" }))
    }

    pub async fn audit(&self, source: &Value) -> Value {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let companion_jar = kind == "T3_JAR" && self.companion.is_active();
        let stage_timeout = Duration::from_millis(if companion_jar { 12_000 } else { 15_000 });
        let mut stages: Vec<Value> = Vec::with_capacity(5);
        let total_latency_ms: u64;
        let mut audit_notice: Option<String> = if kind == "T3_JAR" && !companion_jar && is_douban_source(source) {
            Some("原 JAR 豆瓣爬虫不可在桌面直接执行，已自动安全回退到内置纯 HTTP 豆瓣源（浏览/搜索/详情/官方预告片播放）。".into())
        } else {
            None
        };

        // Stage 1: home
        let t0 = Instant::now();
        let home_val = match tokio::time::timeout(stage_timeout, self.home(source)).await {
            Ok(Ok(v)) => {
                let dur = t0.elapsed().as_millis() as u64;
                total_latency_ms = dur;
                let items_len = v.get("items").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                let cats_len = v.get("categories").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                stages.push(json!({
                    "stage": "home",
                    "ok": true,
                    "durationMs": dur,
                    "message": format!("items={items_len}, categories={cats_len}")
                }));
                Some(v)
            }
            Ok(Err(e)) => {
                let dur = t0.elapsed().as_millis() as u64;
                total_latency_ms = dur;
                stages.push(json!({ "stage": "home", "ok": false, "durationMs": dur, "message": e }));
                None
            }
            Err(_) => {
                let dur = t0.elapsed().as_millis() as u64;
                total_latency_ms = dur;
                stages.push(json!({ "stage": "home", "ok": false, "durationMs": dur, "message": "首页审计超时" }));
                None
            }
        };

        // Stage 2: category
        let first_cat_id = home_val
            .as_ref()
            .and_then(|v| v.get("categories"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("id"))
            .and_then(Value::as_str)
            .map(String::from);
        let cat_val = if let Some(cid) = first_cat_id {
            let t1 = Instant::now();
            match tokio::time::timeout(stage_timeout, self.category(source, &cid, 1, &json!({}))).await {
                Ok(Ok(v)) => {
                    let dur = t1.elapsed().as_millis() as u64;
                    stages.push(json!({ "stage": "category", "ok": true, "durationMs": dur }));
                    Some(v)
                }
                Ok(Err(e)) => {
                    let dur = t1.elapsed().as_millis() as u64;
                    stages.push(json!({ "stage": "category", "ok": false, "durationMs": dur, "message": e }));
                    None
                }
                Err(_) => {
                    let dur = t1.elapsed().as_millis() as u64;
                    stages.push(json!({ "stage": "category", "ok": false, "durationMs": dur, "message": "分类审计超时" }));
                    None
                }
            }
        } else {
            stages.push(json!({ "stage": "category", "ok": false, "durationMs": 0, "message": "NOT_RUN: 来源未返回可审计分类" }));
            None
        };

        let home_items = home_val
            .as_ref()
            .and_then(|v| v.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let cat_items = cat_val
            .as_ref()
            .and_then(|v| v.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let sample_items = if !home_items.is_empty() { &home_items } else { &cat_items };
        let config_center = is_config_center_like(source)
            || (!sample_items.is_empty()
                && sample_items
                    .iter()
                    .all(|it| it.get("action").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false)));

        if config_center && (home_val.is_some() || cat_val.is_some()) {
            stages.push(json!({ "stage": "search", "ok": true, "durationMs": 0, "message": "SKIPPED: 配置中心来源，不适用影片搜索审计" }));
            stages.push(json!({ "stage": "detail", "ok": true, "durationMs": 0, "message": "SKIPPED: 配置中心来源，通过点击设置项打开配置窗口" }));
            stages.push(json!({ "stage": "play", "ok": true, "durationMs": 0, "message": "SKIPPED: 配置中心来源，不适用播放解析审计" }));
            if audit_notice.is_none() {
                audit_notice = Some("配置中心来源（进入点播页选择此源即可打开各项配置）。".into());
            }
        } else {
            let first_item = home_items.first().or_else(|| cat_items.first());
            let first_name = first_item
                .and_then(|v| v.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("test");

            // Stage 3: search
            if source.get("searchable").and_then(Value::as_bool) == Some(false) {
                stages.push(json!({ "stage": "search", "ok": true, "durationMs": 0, "message": "SKIPPED: 来源声明 searchable=false" }));
            } else {
                let t2 = Instant::now();
                let s_timeout_ms = stage_timeout.as_millis() as u64;
                match tokio::time::timeout(stage_timeout, self.search(source, first_name, 1, s_timeout_ms)).await {
                    Ok(Ok(_)) => {
                        stages.push(json!({ "stage": "search", "ok": true, "durationMs": t2.elapsed().as_millis() as u64 }));
                    }
                    Ok(Err(e)) => {
                        stages.push(json!({ "stage": "search", "ok": false, "durationMs": t2.elapsed().as_millis() as u64, "message": e }));
                    }
                    Err(_) => {
                        stages.push(json!({ "stage": "search", "ok": false, "durationMs": t2.elapsed().as_millis() as u64, "message": "搜索审计超时" }));
                    }
                }
            }

            // Stage 4: detail
            let detail_val = if let Some(first_id) = first_item.and_then(|v| v.get("id")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let t3 = Instant::now();
                match tokio::time::timeout(stage_timeout, self.detail(source, &[first_id.to_string()])).await {
                    Ok(Ok(v)) => {
                        stages.push(json!({ "stage": "detail", "ok": true, "durationMs": t3.elapsed().as_millis() as u64 }));
                        Some(v)
                    }
                    Ok(Err(e)) => {
                        stages.push(json!({ "stage": "detail", "ok": false, "durationMs": t3.elapsed().as_millis() as u64, "message": e }));
                        None
                    }
                    Err(_) => {
                        stages.push(json!({ "stage": "detail", "ok": false, "durationMs": t3.elapsed().as_millis() as u64, "message": "详情审计超时" }));
                        None
                    }
                }
            } else {
                stages.push(json!({ "stage": "detail", "ok": false, "durationMs": 0, "message": "NOT_RUN: 首页与首分类均未返回可审计条目" }));
                None
            };

            // Stage 5: play (V2)
            let first_ep = detail_val
                .as_ref()
                .and_then(|d| d.get("episodes"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first());
            if let Some(ep) = first_ep {
                let flag = ep.get("flag").and_then(Value::as_str).unwrap_or("");
                let eid = ep.get("id").and_then(Value::as_str).unwrap_or("");
                let t4 = Instant::now();
                match tokio::time::timeout(stage_timeout, self.play_v2(source, flag, eid)).await {
                    Ok(Ok(_)) => {
                        stages.push(json!({
                            "stage": "play",
                            "ok": true,
                            "durationMs": t4.elapsed().as_millis() as u64,
                            "message": "V2 播放描述已返回；本审计未调用 PlayerHost。"
                        }));
                    }
                    Ok(Err(e)) => {
                        let dur = t4.elapsed().as_millis() as u64;
                        if companion_jar && is_cloud_drive_auth_message(&e) {
                            stages.push(json!({ "stage": "play", "ok": true, "durationMs": dur, "message": format!("SKIPPED: {e}") }));
                            if audit_notice.is_none() {
                                audit_notice = Some(format!("伴侣端解析链路正常；播放前需在配置中心登录对应网盘账号（{e}）。"));
                            }
                        } else {
                            stages.push(json!({ "stage": "play", "ok": false, "durationMs": dur, "message": e }));
                        }
                    }
                    Err(_) => {
                        stages.push(json!({ "stage": "play", "ok": false, "durationMs": t4.elapsed().as_millis() as u64, "message": "播放解析审计超时" }));
                    }
                }
            } else if companion_jar && detail_val.as_ref().map(|d| {
                let text = format!(
                    "{} {}",
                    d.get("description").and_then(Value::as_str).unwrap_or(""),
                    d.get("remark").and_then(Value::as_str).unwrap_or("")
                );
                is_cloud_drive_auth_message(&text)
            }) == Some(true) {
                stages.push(json!({ "stage": "play", "ok": true, "durationMs": 0, "message": "SKIPPED: 需先在配置中心登录对应网盘账号后获取播放线路" }));
                if audit_notice.is_none() {
                    audit_notice = Some("伴侣端浏览与详情正常；获取播放线路需先在配置中心配置网盘账号。".into());
                }
            } else {
                stages.push(json!({ "stage": "play", "ok": false, "durationMs": 0, "message": "NOT_RUN: 详情未返回可审计播放线路" }));
            }

            // Companion source where home/cat/detail/play all pass but keyword search isn't supported
            if companion_jar && audit_notice.is_none() {
                let stage_ok = |name: &str| {
                    stages
                        .iter()
                        .find(|s| s.get("stage").and_then(Value::as_str) == Some(name))
                        .and_then(|s| s.get("ok"))
                        .and_then(Value::as_bool)
                        == Some(true)
                };
                if stage_ok("home") && stage_ok("category") && stage_ok("detail") && stage_ok("play") && !stage_ok("search") {
                    if let Some(ss) = stages.iter_mut().find(|s| s.get("stage").and_then(Value::as_str) == Some("search")) {
                        let prev = ss.get("message").and_then(Value::as_str).unwrap_or("搜索无结果").to_string();
                        ss["ok"] = Value::Bool(true);
                        ss["message"] = Value::String(format!("SKIPPED: 该伴侣源暂不支持常规关键词搜索（{prev}）"));
                    }
                }
            }
        }

        let passed_count = stages
            .iter()
            .filter(|s| s.get("ok").and_then(Value::as_bool) == Some(true))
            .count();
        let ok = stages.len() == 5 && passed_count == 5;
        let checked_at = crate::db::now_iso();
        let mut audit = json!({
            "sourceId": sid,
            "ok": ok,
            "stages": stages,
            "checkedAt": checked_at,
            "scope": "source-interface"
        });
        if let Some(ref note) = audit_notice {
            audit["notice"] = Value::String(note.clone());
        }
        let first_err = audit["stages"]
            .as_array()
            .and_then(|arr| arr.iter().find(|s| s.get("ok").and_then(Value::as_bool) == Some(false)))
            .and_then(|s| s.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("接口访问失败");
        let health = json!({
            "sourceId": sid,
            "ok": ok,
            "latencyMs": total_latency_ms,
            "checkedAt": checked_at,
            "score": if ok { 95 } else { (passed_count * 18).min(80) },
            "message": if ok { "5 阶段原生内核审计通过" } else { first_err },
            "compatibilityStage": if ok { "normalize" } else { "invoke" },
            "retryable": !ok,
            "audit": audit
        });
        let _ = self.db.upsert_source_health(&health);
        audit
    }

    // ─── Built-in Pure-HTTP Douban Fallback (when T3_JAR Douban has no companion) ──

    async fn douban_json(&self, url: &str) -> Result<Value, String> {
        let resp = self
            .http
            .get(url)
            .header("User-Agent", BROWSER_UA)
            .header("Referer", "https://m.douban.com/")
            .header("Accept", "application/json, text/plain, */*")
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("豆瓣接口请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("豆瓣接口 HTTP {}", resp.status().as_u16()));
        }
        resp.json::<Value>()
            .await
            .map_err(|_| "豆瓣接口返回了无法解析的内容".to_string())
    }

    async fn douban_json_fallback(&self, urls: &[String]) -> Result<Value, String> {
        let mut last = String::from("豆瓣接口全部不可用");
        for u in urls {
            match self.douban_json(u).await {
                Ok(v) => return Ok(v),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn douban_list(&self, cat_type: &str, tag: &str, page: u32) -> Result<Vec<Value>, String> {
        const COUNT: u32 = 24;
        const REXXAR_KEY: &str = "0ac44ae016490db2204ce0a042fa29f0";
        let start = page.saturating_sub(1) * COUNT;
        let kind_json = if cat_type == "movie" {
            r#"{"类型":"电影"}"#
        } else {
            r#"{"类型":"剧集"}"#
        };
        let kind_enc: String = url::form_urlencoded::byte_serialize(kind_json.as_bytes()).collect();
        let tag_enc: String = url::form_urlencoded::byte_serialize(tag.as_bytes()).collect();
        let data = self
            .douban_json_fallback(&[
                format!("https://m.douban.com/rexxar/api/v2/subject/recommend?start={start}&count={COUNT}&selected_categories={kind_enc}&tags={tag_enc}&uncollect=false&apiKey={REXXAR_KEY}"),
                format!("https://movie.douban.com/j/search_subjects?type={cat_type}&tag={tag_enc}&sort=recommend&page_limit={COUNT}&page={page}&page_start={start}"),
            ])
            .await?;
        Ok(douban_collect_cards(&data))
    }

    async fn douban_home(&self) -> Result<Value, String> {
        let items = self.douban_list("movie", "热门", 1).await?;
        Ok(json!({
            "items": items,
            "categories": [
                { "id": "movie", "name": "电影" },
                { "id": "tv", "name": "剧集" },
                { "id": "show", "name": "综艺" },
                { "id": "anime", "name": "动漫" }
            ]
        }))
    }

    async fn douban_category(&self, category_id: &str, page: u32) -> Result<Value, String> {
        let (ct, tag) = match category_id {
            "tv" => ("tv", "热门"),
            "show" => ("tv", "综艺"),
            "anime" => ("tv", "动漫"),
            _ => ("movie", "热门"),
        };
        let items = self.douban_list(ct, tag, page).await?;
        Ok(json!({ "page": page, "hasMore": items.len() >= 24, "items": items }))
    }

    async fn douban_search(&self, keyword: &str, page: u32) -> Result<Value, String> {
        const REXXAR_KEY: &str = "0ac44ae016490db2204ce0a042fa29f0";
        let q_enc: String = url::form_urlencoded::byte_serialize(keyword.as_bytes()).collect();
        let start = page.saturating_sub(1) * 20;
        let data = self
            .douban_json_fallback(&[
                format!("https://movie.douban.com/j/subject_suggest?q={q_enc}"),
                format!("https://m.douban.com/rexxar/api/v2/search?q={q_enc}&start={start}&count=20&sort=relevance&apiKey={REXXAR_KEY}"),
            ])
            .await?;
        Ok(json!({ "page": page, "items": douban_collect_cards(&data) }))
    }

    async fn douban_detail(&self, ids: &[String]) -> Result<Value, String> {
        let id = ids.first().map(String::as_str).unwrap_or("").trim();
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("豆瓣详情缺少有效数字条目 id".into());
        }
        let data = self
            .douban_json_fallback(&[
                format!("https://m.douban.com/rexxar/api/v2/movie/{id}"),
                format!("https://m.douban.com/rexxar/api/v2/tv/{id}"),
            ])
            .await?;
        Ok(douban_map_detail(id, &data))
    }

    fn douban_play_v2(&self, sid: &str, rev: &str, flag: &str, episode_id: &str) -> Result<Value, String> {
        let trimmed = episode_id.trim();
        if trimmed.is_empty()
            || (!trimmed.to_ascii_lowercase().starts_with("http://")
                && !trimmed.to_ascii_lowercase().starts_with("https://"))
        {
            return Err("豆瓣预告片地址无效".into());
        }
        Ok(json!({
            "schemaVersion": 2,
            "sourceId": sid,
            "configRevision": rev,
            "originProfileId": "native-douban-fallback-v1",
            "rawHints": { "flag": flag },
            "resolutionIntent": "direct",
            "candidates": [{
                "id": "primary",
                "target": { "kind": "media", "url": trimmed },
                "seekability": "unknown"
            }],
            "drmStatus": "none"
        }))
    }

    async fn type4_request(
        &self,
        source: &Value,
        op: &str,
        get_params: &[(&str, String)],
        post_extra: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let ext = source.get("ext").and_then(Value::as_str).filter(|s| !s.is_empty());
        let mut params_owned: Vec<(&str, String)> = get_params.to_vec();
        if let Some(e) = ext {
            let b64 = base64::engine::general_purpose::STANDARD.encode(e.as_bytes());
            params_owned.push(("ext", b64));
        }
        let get_url = build_query_url(endpoint, &params_owned)?;
        match self.http_get_text(source, &get_url, timeout_ms).await {
            Ok(txt) => {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    return Ok(v);
                }
                if op == "play" && looks_like_url_re().is_match(txt.trim()) {
                    return Ok(Value::String(txt.trim().to_string()));
                }
            }
            Err(_) => {}
        }
        let mut body = post_extra.as_object().cloned().unwrap_or_default();
        body.insert("method".into(), Value::String(op.to_string()));
        body.insert("action".into(), Value::String(op.to_string()));
        if let Some(e) = ext {
            body.insert("ext".into(), Value::String(e.to_string()));
        }
        self.http_post_json(source, endpoint, &Value::Object(body), timeout_ms).await
    }

    async fn alist_list(&self, source: &Value, list_path: &str) -> Result<Vec<Value>, String> {
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let base = url::Url::parse(endpoint).map_err(|e| format!("无效 Alist 地址: {e}"))?;
        let api = base.join("/api/fs/list").map_err(|e| e.to_string())?;
        let payload = self
            .http_post_json(
                source,
                api.as_str(),
                &json!({ "path": list_path, "password": "", "page": 1, "per_page": 0, "refresh": false }),
                12_000,
            )
            .await?;
        let content = payload
            .get("data")
            .and_then(|d| d.get("content"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let prefix = list_path.trim_end_matches('/');
        let mut out = Vec::new();
        for item in content {
            let name = val_str(item.get("name"));
            if name.is_empty() {
                continue;
            }
            let p = {
                let raw_p = val_str(item.get("path"));
                if !raw_p.is_empty() {
                    raw_p
                } else if prefix.is_empty() {
                    format!("/{name}")
                } else {
                    format!("{prefix}/{name}")
                }
            };
            let remark = if val_str(item.get("type")) == "1" { "目录" } else { "文件" };
            let thumb = val_str(item.get("thumb"));
            let mut o = Map::new();
            o.insert("id".into(), Value::String(p));
            o.insert("name".into(), Value::String(name));
            o.insert("remark".into(), Value::String(remark.into()));
            if !thumb.is_empty() {
                o.insert("poster".into(), Value::String(thumb));
            }
            out.push(Value::Object(o));
        }
        Ok(out)
    }

    // ─── Declarative Rule Adapter (T3_XYQ / T3_XBPQ, linear-time regex) ─────────

    fn parse_rule_spec(source: &Value) -> RuleSpec {
        let raw = source.get("ext").and_then(Value::as_str).unwrap_or("");
        let Ok(v) = serde_json::from_str::<Value>(raw) else {
            return RuleSpec::default();
        };
        let pick = |keys: &[&str]| -> String {
            for k in keys {
                let s = val_str(v.get(*k));
                if !s.is_empty() {
                    return s;
                }
            }
            String::new()
        };
        RuleSpec {
            home: pick(&["home", "homeUrl", "首页推荐链接"]),
            category: pick(&["category", "categoryUrl", "分类链接"]),
            search: pick(&["search", "searchUrl", "搜索链接", "搜索url"]),
            detail: pick(&["detail", "detailUrl", "详情链接"]),
            play: pick(&["play", "playUrl", "播放链接"]),
            item_regex: pick(&["itemRegex", "列表数组"]),
            id_regex: pick(&["idRegex", "链接"]),
            name_regex: pick(&["nameRegex", "标题"]),
            pic_regex: pick(&["picRegex", "图片"]),
            remark_regex: pick(&["remarkRegex", "副标题"]),
            list_path: pick(&["listPath", "数组路径"]),
            id_path: pick(&["idPath", "链接字段"]),
            name_path: pick(&["namePath", "标题字段"]),
            pic_path: pick(&["picPath", "图片字段"]),
            remark_path: pick(&["remarkPath", "副标题字段"]),
        }
    }

    fn apply_rule_template(base: &str, tpl: &str, vars: &[(&str, String)]) -> String {
        let mut out = if tpl.is_empty() { base.to_string() } else { tpl.to_string() };
        for (k, v) in vars {
            let enc: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            out = out.replace(&format!("{{{k}}}"), &enc).replace(&format!("[{k}]"), &enc);
        }
        if let Ok(b) = url::Url::parse(base) {
            if let Ok(joined) = b.join(&out) {
                return joined.to_string();
            }
        }
        out
    }

    fn path_value<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
        let mut cur = root;
        for seg in path.split('.').filter(|s| !s.is_empty()) {
            match cur {
                Value::Array(arr) => {
                    let idx: usize = seg.parse().ok()?;
                    cur = arr.get(idx)?;
                }
                Value::Object(map) => {
                    cur = map.get(seg)?;
                }
                _ => return None,
            }
        }
        Some(cur)
    }

    async fn rule_cards(&self, source: &Value, url: &str, spec: &RuleSpec, timeout_ms: u64) -> Result<Vec<Value>, String> {
        let text = self.http_get_text(source, url, timeout_ms).await?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            let list_val = if !spec.list_path.is_empty() {
                Self::path_value(&parsed, &spec.list_path)
            } else if parsed.is_array() {
                Some(&parsed)
            } else {
                None
            };
            if let Some(arr) = list_val.and_then(Value::as_array) {
                let mut cards = Vec::new();
                for row in arr {
                    let id = if !spec.id_path.is_empty() {
                        val_str(Self::path_value(row, &spec.id_path))
                    } else {
                        val_str(row.get("id").or_else(|| row.get("vod_id")))
                    };
                    let name = if !spec.name_path.is_empty() {
                        val_str(Self::path_value(row, &spec.name_path))
                    } else {
                        val_str(row.get("name").or_else(|| row.get("vod_name")))
                    };
                    if id.is_empty() || name.is_empty() {
                        continue;
                    }
                    let poster = if !spec.pic_path.is_empty() {
                        val_str(Self::path_value(row, &spec.pic_path))
                    } else {
                        val_str(row.get("pic").or_else(|| row.get("vod_pic")))
                    };
                    let remark = if !spec.remark_path.is_empty() {
                        val_str(Self::path_value(row, &spec.remark_path))
                    } else {
                        val_str(row.get("remark").or_else(|| row.get("vod_remarks")))
                    };
                    let mut o = Map::new();
                    o.insert("id".into(), Value::String(id));
                    o.insert("name".into(), Value::String(name));
                    if !poster.is_empty() { o.insert("poster".into(), Value::String(poster)); }
                    if !remark.is_empty() { o.insert("remark".into(), Value::String(remark)); }
                    cards.push(Value::Object(o));
                }
                if !cards.is_empty() {
                    return Ok(cards);
                }
            }
            let fallback = map_video_cards(json_list_slice(&parsed));
            if !fallback.is_empty() {
                return Ok(fallback);
            }
        }
        if spec.item_regex.is_empty() {
            return Ok(Vec::new());
        }
        let Some(item_re) = compile_limited_regex(&spec.item_regex) else {
            return Ok(Vec::new());
        };
        let id_re = compile_limited_regex(&spec.id_regex);
        let name_re = compile_limited_regex(&spec.name_regex);
        let pic_re = compile_limited_regex(&spec.pic_regex);
        let remark_re = compile_limited_regex(&spec.remark_regex);
        let capture_with = |re: Option<&Regex>, haystack: &str| -> String {
            re.and_then(|r| r.captures(haystack))
                .and_then(|c| c.get(1).or_else(|| c.get(0)))
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default()
        };
        let mut cards = Vec::new();
        for cap in item_re.captures_iter(&text) {
            if cards.len() >= 500 {
                break;
            }
            let block = cap.get(1).or_else(|| cap.get(0)).map(|m| m.as_str()).unwrap_or("");
            let id = capture_with(id_re.as_ref(), block);
            let name = capture_with(name_re.as_ref(), block);
            if id.is_empty() || name.is_empty() {
                continue;
            }
            let poster = capture_with(pic_re.as_ref(), block);
            let remark = capture_with(remark_re.as_ref(), block);
            let mut o = Map::new();
            o.insert("id".into(), Value::String(id));
            o.insert("name".into(), Value::String(name));
            if !poster.is_empty() { o.insert("poster".into(), Value::String(poster)); }
            if !remark.is_empty() { o.insert("remark".into(), Value::String(remark)); }
            cards.push(Value::Object(o));
        }
        Ok(cards)
    }

    async fn rule_home(&self, source: &Value) -> Result<Value, String> {
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let spec = Self::parse_rule_spec(source);
        let url = Self::apply_rule_template(ep, &spec.home, &[]);
        let items = self.rule_cards(source, &url, &spec, 15_000).await?;
        Ok(json!({ "items": items }))
    }

    async fn rule_category(&self, source: &Value, category_id: &str, page: u32, filters: &Value) -> Result<Value, String> {
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let spec = Self::parse_rule_spec(source);
        let tpl = if !spec.category.is_empty() { &spec.category } else { &spec.home };
        let mut out = if tpl.is_empty() { ep.to_string() } else { tpl.to_string() };
        let enc_cid: String = url::form_urlencoded::byte_serialize(category_id.as_bytes()).collect();
        out = out
            .replace("{categoryId}", &enc_cid)
            .replace("[categoryId]", &enc_cid)
            .replace("{tid}", &enc_cid)
            .replace("[tid]", &enc_cid)
            .replace("{page}", &page.to_string())
            .replace("[page]", &page.to_string());
        if let Some(obj) = filters.as_object() {
            for (k, v) in obj {
                let sv = val_str(Some(v));
                if !sv.is_empty() {
                    let enc: String = url::form_urlencoded::byte_serialize(sv.as_bytes()).collect();
                    out = out.replace(&format!("{{{k}}}"), &enc).replace(&format!("[{k}]"), &enc);
                }
            }
        }
        let url = url::Url::parse(ep)
            .ok()
            .and_then(|b| b.join(&out).ok())
            .map(|u| u.to_string())
            .unwrap_or(out);
        let items = self.rule_cards(source, &url, &spec, 15_000).await?;
        Ok(json!({ "page": page, "hasMore": !items.is_empty(), "items": items }))
    }

    async fn rule_search(&self, source: &Value, keyword: &str, page: u32, timeout_ms: u64) -> Result<Value, String> {
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let spec = Self::parse_rule_spec(source);
        if spec.search.is_empty() {
            return Ok(json!({ "page": page, "items": [] }));
        }
        let url = Self::apply_rule_template(
            ep,
            &spec.search,
            &[("keyword", keyword.to_string()), ("wd", keyword.to_string()), ("page", page.to_string())],
        );
        let items = self.rule_cards(source, &url, &spec, timeout_ms).await?;
        Ok(json!({ "page": page, "items": items }))
    }

    async fn rule_detail(&self, source: &Value, ids: &[String]) -> Result<Value, String> {
        let id = ids.first().map(String::as_str).unwrap_or("");
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let spec = Self::parse_rule_spec(source);
        if spec.detail.is_empty() {
            return Ok(json!({ "id": id, "name": id, "episodes": [{ "flag": "直连", "id": id, "name": "播放" }] }));
        }
        let url = Self::apply_rule_template(ep, &spec.detail, &[("id", id.to_string())]);
        let text = self.http_get_text(source, &url, 15_000).await?;
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            if let Some(first) = json_list_slice(&parsed).first() {
                return Ok(json_detail(first));
            }
        }
        let stripped = html_tag_strip_re().replace_all(&text, " ").into_owned();
        let desc: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1200).collect();
        let play_id = if spec.play.is_empty() {
            id.to_string()
        } else {
            Self::apply_rule_template(ep, &spec.play, &[("id", id.to_string())])
        };
        Ok(json!({
            "id": id,
            "name": id,
            "description": desc,
            "episodes": [{ "flag": "规则", "id": play_id, "name": "播放" }]
        }))
    }

    fn rule_play_url(&self, source: &Value, id: &str) -> String {
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let spec = Self::parse_rule_spec(source);
        if spec.play.is_empty() {
            id.to_string()
        } else {
            Self::apply_rule_template(ep, &spec.play, &[("id", id.to_string())])
        }
    }
}

#[derive(Default)]
struct RuleSpec {
    home: String,
    category: String,
    search: String,
    detail: String,
    play: String,
    item_regex: String,
    id_regex: String,
    name_regex: String,
    pic_regex: String,
    remark_regex: String,
    list_path: String,
    id_path: String,
    name_path: String,
    pic_path: String,
    remark_path: String,
}

fn is_douban_source(source: &Value) -> bool {
    let joined = format!(
        "{} {} {}",
        source.get("id").and_then(Value::as_str).unwrap_or(""),
        source.get("name").and_then(Value::as_str).unwrap_or(""),
        source.get("endpoint").and_then(Value::as_str).unwrap_or("")
    )
    .to_ascii_lowercase();
    joined.contains("douban") || joined.contains("doudou") || joined.contains("豆瓣")
}

fn is_config_center_like(source: &Value) -> bool {
    let joined = format!(
        "{} {} {}",
        source.get("id").and_then(Value::as_str).unwrap_or(""),
        source.get("name").and_then(Value::as_str).unwrap_or(""),
        source.get("endpoint").and_then(Value::as_str).unwrap_or("")
    )
    .to_ascii_lowercase();
    joined.contains("配置中心")
        || joined.contains("设置中心")
        || joined.contains("fishconfig")
        || joined.contains("wexconfig")
        || joined.contains("panconfig")
        || joined.contains("设置|中心")
        || joined.contains("设置｜中心")
        || joined.contains("设置·中心")
}

fn is_cloud_drive_auth_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    msg.contains("未登录")
        || msg.contains("配置中心")
        || msg.contains("扫码登录")
        || (msg.contains("网盘") && (msg.contains("配置") || msg.contains("登录")))
        || lower.contains("cookie")
        || lower.contains("token")
}

pub fn apply_visible_categories(home: &mut Value, source: &Value) {
    let Some(allow_arr) = source.get("categories").and_then(Value::as_array) else {
        return;
    };
    let allow: Vec<String> = allow_arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if allow.is_empty() {
        return;
    }
    let Some(cats) = home.get("categories").and_then(Value::as_array).cloned() else {
        return;
    };
    if cats.is_empty() {
        return;
    }
    let mut ordered: Vec<Value> = Vec::new();
    let mut kept_ids: HashSet<String> = HashSet::new();
    for want in &allow {
        for c in &cats {
            let cid = c.get("id").and_then(Value::as_str).unwrap_or("").trim();
            let cname = c.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if (cname == want || cid == want) && !cid.is_empty() && kept_ids.insert(cid.to_string()) {
                ordered.push(c.clone());
            }
        }
    }
    if ordered.is_empty() {
        return;
    }
    if let Some(obj) = home.as_object_mut() {
        obj.insert("categories".into(), Value::Array(ordered));
        if let Some(filters) = obj.get("filters").and_then(Value::as_object).cloned() {
            let filtered: Map<String, Value> = filters
                .into_iter()
                .filter(|(k, _)| kept_ids.contains(k))
                .collect();
            obj.insert("filters".into(), Value::Object(filtered));
        }
    }
}

fn douban_subject_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"subject/(\d+)").expect("douban id re"))
}

fn douban_cover(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    for k in ["large", "cover_url", "cover", "img", "medium", "image", "url"] {
        if let Some(s) = v.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    None
}

fn douban_rating(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(n) = v.as_f64() {
        return Some(format!("{n}"));
    }
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    v.get("value").and_then(Value::as_f64).map(|n| format!("{n}"))
}

fn douban_subject_id(v: &Value) -> String {
    if let Some(s) = v.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    if let Some(n) = v.get("id").and_then(Value::as_i64) {
        return n.to_string();
    }
    let uri = v
        .get("uri")
        .or_else(|| v.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    douban_subject_id_re()
        .captures(uri)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

pub fn douban_collect_cards(data: &Value) -> Vec<Value> {
    let nodes: Vec<&Value> = if let Some(arr) = data.as_array() {
        arr.iter().collect()
    } else {
        ["items", "subjects"]
            .iter()
            .find_map(|k| data.get(*k).and_then(Value::as_array))
            .map(|arr| arr.iter().collect())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for node in nodes {
        let target = node.get("target").or_else(|| node.get("subject")).unwrap_or(node);
        let name = target
            .get("title")
            .or_else(|| target.get("name"))
            .or_else(|| node.get("title"))
            .or_else(|| node.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(name) = name else { continue };
        let id = {
            let a = douban_subject_id(target);
            if !a.is_empty() { a } else { douban_subject_id(node) }
        };
        if id.is_empty() {
            continue;
        }
        let mut card = Map::new();
        card.insert("id".into(), Value::String(id));
        card.insert("name".into(), Value::String(name.to_string()));
        let poster = douban_cover(
            target
                .get("cover")
                .or_else(|| node.get("cover"))
                .or_else(|| target.get("pic"))
                .or_else(|| node.get("pic"))
                .or_else(|| target.get("img"))
                .or_else(|| node.get("img"))
                .or_else(|| target.get("images"))
                .or_else(|| node.get("images")),
        );
        if let Some(p) = poster {
            card.insert("poster".into(), Value::String(p));
        }
        if let Some(r) = douban_rating(target.get("rating").or_else(|| node.get("rating"))) {
            card.insert("rating".into(), Value::String(r));
        }
        if let Some(rem) = target
            .get("sub_title")
            .or_else(|| target.get("card_subtitle"))
            .or_else(|| node.get("sub_title"))
            .or_else(|| node.get("card_subtitle"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            card.insert("remark".into(), Value::String(rem.to_string()));
        }
        out.push(Value::Object(card));
    }
    out
}

pub fn douban_map_detail(id: &str, record: &Value) -> Value {
    let name = record
        .get("title")
        .or_else(|| record.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("未知条目");
    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.to_string()));
    out.insert("name".into(), Value::String(name.to_string()));
    if let Some(p) = douban_cover(
        record
            .get("pic")
            .or_else(|| record.get("images"))
            .or_else(|| record.get("cover")),
    ) {
        out.insert("poster".into(), Value::String(p));
    }
    if let Some(r) = douban_rating(record.get("rating")) {
        out.insert("rating".into(), Value::String(r));
    }
    if let Some(y) = record.get("year").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        out.insert("year".into(), Value::String(y.to_string()));
    }
    if let Some(countries) = record.get("countries").and_then(Value::as_array) {
        let joined: Vec<&str> = countries.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            out.insert("area".into(), Value::String(joined.join(" / ")));
        }
    }
    if let Some(genres) = record.get("genres").and_then(Value::as_array) {
        let joined: Vec<&str> = genres.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            out.insert("type".into(), Value::String(joined.join(" / ")));
        }
    }
    if let Some(dirs) = record.get("directors").and_then(Value::as_array) {
        let joined: Vec<&str> = dirs
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str).or_else(|| d.as_str()))
            .take(8)
            .collect();
        if !joined.is_empty() {
            out.insert("director".into(), Value::String(joined.join(" / ")));
        }
    }
    if let Some(casts) = record.get("casts").and_then(Value::as_array) {
        let actors: Vec<Value> = casts
            .iter()
            .filter_map(|c| c.get("name").and_then(Value::as_str).or_else(|| c.as_str()))
            .take(20)
            .map(|s| Value::String(s.to_string()))
            .collect();
        if !actors.is_empty() {
            out.insert("actors".into(), Value::Array(actors));
        }
    }
    let desc = record
        .get("intro")
        .and_then(|v| v.as_str().or_else(|| v.get("plain").and_then(Value::as_str)))
        .or_else(|| record.get("description").and_then(Value::as_str));
    if let Some(d) = desc.filter(|s| !s.trim().is_empty()) {
        out.insert("description".into(), Value::String(d.trim().to_string()));
    }
    let mut episodes = Vec::new();
    for key in ["trailers", "clips"] {
        if let Some(arr) = record.get(key).and_then(Value::as_array) {
            for (i, node) in arr.iter().enumerate() {
                let url = ["resource_url", "url", "video_url", "mp4_url"]
                    .iter()
                    .find_map(|k| node.get(*k).and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(u) = url {
                    let title = node
                        .get("title")
                        .or_else(|| node.get("name"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| format!("预告片 {}", i + 1));
                    episodes.push(json!({ "flag": "预告片", "id": u, "name": title }));
                }
            }
        }
    }
    out.insert("episodes".into(), Value::Array(episodes));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_visible_categories_filter_and_ordering() {
        let mut home = json!({
            "items": [],
            "categories": [
                { "id": "1", "name": "伦理" },
                { "id": "2", "name": "动漫" },
                { "id": "3", "name": "电影" },
                { "id": "4", "name": "剧集" }
            ],
            "filters": {
                "1": [{ "key": "area", "value": [] }],
                "3": [{ "key": "year", "value": [] }]
            }
        });
        let src = json!({ "categories": ["电影", "动漫"] });
        apply_visible_categories(&mut home, &src);
        let cats = home["categories"].as_array().unwrap();
        assert_eq!(cats.len(), 2);
        assert_eq!(cats[0]["name"], "电影");
        assert_eq!(cats[1]["name"], "动漫");
        assert!(home["filters"].get("1").is_none());
        assert!(home["filters"].get("3").is_some());
    }

    #[test]
    fn test_douban_card_and_detail_mapping() {
        let cards = douban_collect_cards(&json!({
            "items": [{
                "id": "1292052",
                "title": "肖申克的救赎",
                "pic": { "large": "https://img.doubanio.com/p.jpg" },
                "rating": { "value": 9.7 },
                "card_subtitle": "1994 / 美国"
            }]
        }));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], "1292052");
        assert_eq!(cards[0]["rating"], "9.7");

        let detail = douban_map_detail(
            "1292052",
            &json!({
                "title": "肖申克的救赎",
                "year": "1994",
                "countries": ["美国"],
                "genres": ["剧情", "犯罪"],
                "trailers": [{ "title": "官方预告", "video_url": "https://vt.doubanio.com/1.mp4" }]
            }),
        );
        assert_eq!(detail["episodes"][0]["flag"], "预告片");
        assert_eq!(detail["episodes"][0]["id"], "https://vt.doubanio.com/1.mp4");
    }
}
