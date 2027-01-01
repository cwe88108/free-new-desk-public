use crate::db::{now_iso, AppDatabase};
use crate::native_proxy::NativeProxyService;
use crate::ssrf_proxy;
use aes::cipher::{
    block_padding::{NoPadding, Pkcs7, ZeroPadding},
    BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit,
};
use base64::Engine as _;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use hmac::{Hmac, Mac};
use md5::Md5;
use regex::Regex;
use rquickjs::loader::{Loader, Resolver};
use rquickjs::{Context, Ctx, Error as JsError, Function, Module, Promise, Runtime, Value as JsValue};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use scraper::{ElementRef, Html, Selector};
use serde_json::{json, Map, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

const MAX_CODE_BYTES: usize = 2 * 1024 * 1024;
const MAX_JAR_BYTES: usize = 64 * 1024 * 1024;
const MAX_INFLATE_BYTES: usize = 16 * 1024 * 1024;
const QJS_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const QJS_STACK_LIMIT: usize = 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_ENTRY_BYTES: usize = 32 * 1024 * 1024;

type HmacSha256 = Hmac<Sha256>;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn md5_hex(bytes: &[u8]) -> String {
    let mut h = Md5::new();
    h.update(bytes);
    let d = h.finalize();
    let mut s = String::with_capacity(32);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn stable_json(v: &Value) -> String {
    match v {
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(stable_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let mut sorted: BTreeMap<&String, &Value> = BTreeMap::new();
            for (k, val) in map {
                sorted.insert(k, val);
            }
            let items: Vec<String> = sorted
                .into_iter()
                .map(|(k, val)| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_else(|_| "\"\"".into()),
                        stable_json(val)
                    )
                })
                .collect();
            format!("{{{}}}", items.join(","))
        }
        _ => serde_json::to_string(v).unwrap_or_else(|_| "null".into()),
    }
}

pub fn requires_executable_approval(source: &Value) -> bool {
    let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
    if matches!(kind, "PLUGIN" | "T3_PY" | "T3_JAR" | "T3_JS") {
        return true;
    }
    if kind == "T4_CATVOD" {
        let target = source
            .get("ext")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| source.get("endpoint").and_then(Value::as_str))
            .unwrap_or("")
            .to_ascii_lowercase();
        let path_part = target.split(['?', '#']).next().unwrap_or("");
        return path_part.ends_with(".js") || path_part.ends_with(".mjs");
    }
    false
}

pub fn executable_config_digest(source: &Value) -> String {
    let mut obj = source.as_object().cloned().unwrap_or_default();
    for drop_key in ["enabled", "trust", "name", "importedAt", "importGroupId", "sourceLabel"] {
        obj.remove(drop_key);
    }
    sha256_hex(stable_json(&Value::Object(obj)).as_bytes())
}

// ─── Strict ZIP / JAR Inspector (Replicates jar-inspector.ts) ────────────────

#[derive(Clone, Debug)]
struct ZipEntryInfo {
    name: String,
    method: u16,
    compressed_size: usize,
    size: usize,
    local_offset: usize,
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(off)?, *b.get(off + 1)?]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(off)?,
        *b.get(off + 1)?,
        *b.get(off + 2)?,
        *b.get(off + 3)?,
    ]))
}

fn strict_zip_entries(bytes: &[u8]) -> Result<Vec<ZipEntryInfo>, String> {
    if bytes.len() < 22 {
        return Err("JAR central directory cannot be safely inspected".into());
    }
    let min_i = bytes.len().saturating_sub(65_557);
    let mut end: Option<usize> = None;
    for i in (min_i..=bytes.len() - 22).rev() {
        if read_u32_le(bytes, i) == Some(0x0605_4b50) {
            let comment_len = read_u16_le(bytes, i + 20).unwrap_or(0) as usize;
            if i + 22 + comment_len == bytes.len() {
                end = Some(i);
                break;
            }
        }
    }
    let end = end.ok_or_else(|| "JAR central directory cannot be safely inspected".to_string())?;
    if read_u16_le(bytes, end + 4) != Some(0) || read_u16_le(bytes, end + 6) != Some(0) {
        return Err("JAR central directory cannot be safely inspected".into());
    }
    let count = read_u16_le(bytes, end + 10).unwrap_or(0) as usize;
    let disk_count = read_u16_le(bytes, end + 8).unwrap_or(0) as usize;
    let size = read_u32_le(bytes, end + 12).unwrap_or(0) as usize;
    let offset = read_u32_le(bytes, end + 16).unwrap_or(0) as usize;
    if count > MAX_ZIP_ENTRIES || count != disk_count || offset.checked_add(size) != Some(end) {
        return Err("JAR central directory limits or bounds are invalid".into());
    }
    let mut entries = Vec::with_capacity(count.min(4096));
    let mut cursor = offset;
    for _ in 0..count {
        if cursor + 46 > end || read_u32_le(bytes, cursor) != Some(0x0201_4b50) {
            return Err("JAR central directory entry is invalid".into());
        }
        let method = read_u16_le(bytes, cursor + 10).unwrap_or(0);
        let compressed_size = read_u32_le(bytes, cursor + 20).unwrap_or(0) as usize;
        let orig_size = read_u32_le(bytes, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16_le(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(bytes, cursor + 32).unwrap_or(0) as usize;
        let local_offset = read_u32_le(bytes, cursor + 42).unwrap_or(0) as usize;
        let next = cursor + 46 + name_len + extra_len + comment_len;
        if next > end {
            return Err("JAR central directory entry is truncated".into());
        }
        let name = String::from_utf8_lossy(&bytes[cursor + 46..cursor + 46 + name_len]).into_owned();
        entries.push(ZipEntryInfo {
            name,
            method,
            compressed_size,
            size: orig_size,
            local_offset,
        });
        cursor = next;
    }
    if cursor != end {
        return Err("JAR central directory size is inconsistent".into());
    }
    Ok(entries)
}

fn read_zip_entry_bytes(bytes: &[u8], entry: &ZipEntryInfo) -> Vec<u8> {
    if entry.size > MAX_ZIP_ENTRY_BYTES || entry.compressed_size > MAX_ZIP_ENTRY_BYTES {
        return Vec::new();
    }
    let i = entry.local_offset;
    if i + 30 > bytes.len() || read_u32_le(bytes, i) != Some(0x0403_4b50) {
        return Vec::new();
    }
    let name_len = read_u16_le(bytes, i + 26).unwrap_or(0) as usize;
    let extra_len = read_u16_le(bytes, i + 28).unwrap_or(0) as usize;
    let start = i + 30 + name_len + extra_len;
    let Some(end) = start.checked_add(entry.compressed_size) else {
        return Vec::new();
    };
    if end > bytes.len() {
        return Vec::new();
    }
    let raw = &bytes[start..end];
    match entry.method {
        0 => raw.to_vec(),
        8 => {
            let dec = flate2::read::DeflateDecoder::new(raw);
            let mut out = Vec::new();
            if dec
                .take((MAX_ZIP_ENTRY_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .is_ok()
                && out.len() <= MAX_ZIP_ENTRY_BYTES
            {
                out
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

pub fn inspect_jar_strict(bytes: &[u8]) -> Value {
    if bytes.len() < 4 || read_u32_le(bytes, 0) != Some(0x0403_4b50) {
        return json!({ "kind": "INVALID", "entries": 0 });
    }
    let Ok(entries) = strict_zip_entries(bytes) else {
        return json!({ "kind": "INVALID", "entries": 0 });
    };
    let class_entries = entries.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(".class")).count();
    let dex_entries = entries
        .iter()
        .filter(|e| {
            let l = e.name.to_ascii_lowercase();
            l.ends_with(".dex") && (l.starts_with("classes") || l.contains("/classes"))
        })
        .count();
    let native_count = entries
        .iter()
        .filter(|e| {
            let l = e.name.to_ascii_lowercase();
            l.starts_with("lib/") && l.ends_with(".so")
        })
        .count();
    let kind = if native_count > 0 {
        "NATIVE"
    } else if class_entries > 0 && dex_entries > 0 {
        "HYBRID"
    } else if dex_entries > 0 {
        "DEX"
    } else if class_entries > 0 {
        "JVM"
    } else {
        "INVALID"
    };
    json!({
        "kind": kind,
        "classEntries": class_entries,
        "dexEntries": dex_entries,
        "entries": entries.len()
    })
}

pub fn jar_class_path(bytes: &[u8]) -> Result<Vec<String>, String> {
    let entries = strict_zip_entries(bytes)?;
    let manifests: Vec<&ZipEntryInfo> = entries
        .iter()
        .filter(|e| e.name.eq_ignore_ascii_case("META-INF/MANIFEST.MF"))
        .collect();
    if manifests.len() > 1 {
        return Err("JAR manifest is ambiguous".into());
    }
    let Some(entry) = manifests.first() else {
        return Ok(Vec::new());
    };
    let raw = read_zip_entry_bytes(bytes, entry);
    if raw.is_empty() && entry.size > 0 {
        return Err("JAR manifest cannot be safely inspected".into());
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n').map(|l| l.trim_end_matches('\r')) {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(' ') {
            let Some(last) = lines.last_mut() else {
                return Err("JAR manifest continuation is invalid".into());
            };
            last.push_str(rest);
        } else {
            lines.push(line.to_string());
        }
    }
    let cp_lines: Vec<&String> = lines
        .iter()
        .filter(|l| l.to_ascii_lowercase().starts_with("class-path:"))
        .collect();
    if cp_lines.len() > 1 {
        return Err("JAR manifest has duplicate Class-Path".into());
    }
    let Some(first) = cp_lines.first() else {
        return Ok(Vec::new());
    };
    let Some((_, val)) = first.split_once(':') else {
        return Err("JAR manifest Class-Path is invalid".into());
    };
    let items: Vec<String> = val
        .trim()
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    for item in &items {
        let valid_chars = item
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'));
        let lower = item.to_ascii_lowercase();
        let bad_seg = item
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == ".." || seg.ends_with('.') || is_win_reserved_name(seg));
        if !valid_chars || !lower.ends_with(".jar") || bad_seg {
            return Err("JAR_CLASSPATH_UNREVIEWABLE: dependencies must be relative JAR paths".into());
        }
    }
    Ok(items)
}

fn is_win_reserved_name(seg: &str) -> bool {
    let base = seg.split('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        base.as_str(),
        "con" | "prn" | "aux" | "nul"
            | "com1" | "com2" | "com3" | "com4" | "com5" | "com6" | "com7" | "com8" | "com9"
            | "lpt1" | "lpt2" | "lpt3" | "lpt4" | "lpt5" | "lpt6" | "lpt7" | "lpt8" | "lpt9"
    )
}

fn esm_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:(?:import|export)\s+(?:[^'"]*?\s+from\s+)?|import\s*\(\s*)['"](\.\.?/[^'"]+)['"]"#)
            .expect("esm import re")
    })
}

fn dollar_require_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"\$require\s*\(\s*['"](https?://[^'"\s]+)['"]\s*\)"#)
            .expect("dollar require re")
    })
}

fn looks_like_esm(code: &str) -> bool {
    code.contains("export default")
        || code.contains("export function")
        || code.contains("export const")
        || code.contains("export async")
        || code.contains("export {")
        || esm_import_re().is_match(code)
}

fn patch_dollar_require(code: &str) -> String {
    code.replace(
        "function $require(url) {\n    eval(request(url))\n}",
        "function $require(url) {\n    eval(request(url, {fndExecutable: true}))\n}",
    )
    .replace(
        "function $require(url){eval(request(url))}",
        "function $require(url){eval(request(url,{fndExecutable:true}))}",
    )
}

// ─── Native Drpy Host Parser (pdfh / pdfa / pd / joinUrl) via `scraper` ──────

fn no_add_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r":eq|:lt|:gt|:first|:last|:not|:even|:odd|:has|:contains|:matches|:empty|^body$|^#")
            .expect("no_add re")
    })
}

fn eq_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(.*):eq\((-?\d+)\)$").expect("eq suffix re"))
}

fn join_url_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(url|src|href|-original|-src|-play|-url|style)$|^(data-|url-|src-)")
            .expect("join url attr re")
    })
}

fn special_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(ftp|magnet|thunder|ws):").expect("special url re"))
}

fn style_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)url\((.*?)\)").expect("style url re"))
}

fn split_chain(parse: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut square = 0usize;
    let mut paren = 0usize;
    let chars: Vec<char> = parse.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q && (i == 0 || chars[i - 1] != '\\') {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            cur.push(ch);
            i += 1;
            continue;
        }
        match ch {
            '[' => square += 1,
            ']' if square > 0 => square -= 1,
            '(' => paren += 1,
            ')' if paren > 0 => paren -= 1,
            '&' if i + 1 < chars.len() && chars[i + 1] == '&' && square == 0 && paren == 0 => {
                let t = cur.trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
                cur.clear();
                i += 2;
                continue;
            }
            _ => {}
        }
        cur.push(ch);
        i += 1;
    }
    let t = cur.trim();
    if !t.is_empty() {
        parts.push(t.to_string());
    }
    parts
}

fn normalize_segments(parse: &str, first: bool) -> Vec<String> {
    let parts = split_chain(parse);
    let len = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(idx, val)| {
            let last = val.split_whitespace().last().unwrap_or("");
            let take_first = first || idx + 1 < len;
            if take_first && !no_add_re().is_match(last) {
                format!("{val}:eq(0)")
            } else {
                val
            }
        })
        .collect()
}

fn split_excludes(rule: &str) -> (String, Vec<String>) {
    let mut parts: Vec<String> = rule
        .split("--")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if parts.is_empty() {
        (String::new(), Vec::new())
    } else {
        let sel = parts.remove(0);
        (sel, parts)
    }
}

fn element_clean_text(el: ElementRef<'_>, excludes: &[Selector]) -> String {
    let mut chunks = Vec::new();
    fn walk_el(el: ElementRef<'_>, excludes: &[Selector], chunks: &mut Vec<String>) {
        let name = el.value().name();
        if name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style") {
            return;
        }
        if excludes.iter().any(|s| s.matches(&el)) {
            return;
        }
        for child in el.children() {
            match child.value() {
                scraper::Node::Element(_) => {
                    if let Some(child_el) = ElementRef::wrap(child) {
                        walk_el(child_el, excludes, chunks);
                    }
                }
                scraper::Node::Text(t) => {
                    let s: String = t.text.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !s.is_empty() {
                        chunks.push(s);
                    }
                }
                _ => {}
            }
        }
    }
    walk_el(el, excludes, &mut chunks);
    chunks.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn select_fragments(html: &str, parse: &str, first: bool) -> (Vec<String>, Vec<Selector>) {
    let segments = normalize_segments(parse, first);
    if segments.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut current_htmls: Vec<String> = vec![html.to_string()];
    let mut last_excludes: Vec<Selector> = Vec::new();
    for raw in segments {
        let mut working = raw.trim().to_string();
        let mut contains_filter: Option<String> = None;
        if let Some(pos) = working.find(":contains(") {
            if let Some(end_rel) = working[pos + 10..].find(')') {
                let inner = working[pos + 10..pos + 10 + end_rel]
                    .trim()
                    .trim_matches(|c| c == '\'' || c == '"')
                    .to_string();
                contains_filter = Some(inner);
                working = format!("{}{}", &working[..pos], &working[pos + 10 + end_rel + 1..])
                    .trim()
                    .to_string();
            }
        }
        let mut eq_idx: Option<isize> = None;
        if let Some(stripped) = working.strip_suffix(":first") {
            working = stripped.trim().to_string();
            eq_idx = Some(0);
        } else if let Some(stripped) = working.strip_suffix(":last") {
            working = stripped.trim().to_string();
            eq_idx = Some(-1);
        }
        let (base, parsed_eq) = if let Some(cap) = eq_suffix_re().captures(&working) {
            let b = cap.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            let n = cap.get(2).and_then(|m| m.as_str().parse::<isize>().ok());
            (b.to_string(), n)
        } else {
            (working, None)
        };
        if parsed_eq.is_some() {
            eq_idx = parsed_eq;
        }
        let (sel_str, exc_strs) = split_excludes(&base);
        let eff_sel_str = if sel_str.is_empty() && contains_filter.is_some() {
            "*".to_string()
        } else {
            sel_str
        };
        if eff_sel_str.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let Ok(sel) = Selector::parse(&eff_sel_str) else {
            return (Vec::new(), Vec::new());
        };
        last_excludes = exc_strs
            .iter()
            .filter_map(|s| Selector::parse(s).ok())
            .collect();

        let mut matched: Vec<String> = Vec::new();
        for chunk in &current_htmls {
            let doc = Html::parse_fragment(chunk);
            for el in doc.select(&sel) {
                if let Some(ref needle) = contains_filter {
                    let txt = element_clean_text(el, &last_excludes);
                    if !txt.contains(needle.as_str()) {
                        continue;
                    }
                }
                matched.push(el.html());
            }
        }
        if let Some(idx) = eq_idx {
            let len = matched.len() as isize;
            let resolved = if idx < 0 { len + idx } else { idx };
            if resolved >= 0 && (resolved as usize) < matched.len() {
                matched = vec![matched.swap_remove(resolved as usize)];
            } else {
                matched.clear();
            }
        }
        if matched.is_empty() {
            return (Vec::new(), last_excludes);
        }
        current_htmls = matched;
    }
    (current_htmls, last_excludes)
}

pub fn drpy_join_url(base: &str, value: &str) -> String {
    let target = value.trim();
    if target.is_empty() || special_url_re().is_match(target) {
        return target.to_string();
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return url::Url::parse(target)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| target.to_string());
    }
    if target.starts_with("//") {
        let proto = url::Url::parse(base)
            .map(|u| format!("{}:", u.scheme()))
            .unwrap_or_else(|_| "https:".into());
        return format!("{proto}{target}");
    }
    url::Url::parse(base)
        .ok()
        .and_then(|b| b.join(target).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| target.to_string())
}

pub fn drpy_pdfh(html: &str, rule: &str) -> String {
    let clean = rule.trim();
    if html.is_empty() || clean.is_empty() {
        return String::new();
    }
    let mut chain = split_chain(clean);
    if chain.len() == 1 && chain[0] == "Text" {
        let doc = Html::parse_fragment(html);
        return element_clean_text(doc.root_element(), &[]);
    }
    if chain.len() == 1 && chain[0] == "Html" {
        return html.to_string();
    }
    let option = if chain.len() > 1 {
        chain.pop().unwrap_or_default()
    } else {
        String::new()
    };
    let sel_rule = if chain.is_empty() {
        clean.to_string()
    } else {
        chain.join("&&")
    };
    let (frags, excludes) = select_fragments(html, &sel_rule, true);
    let Some(first_html) = frags.first() else {
        return String::new();
    };
    if option.is_empty() {
        return first_html.clone();
    }
    let frag_doc = Html::parse_fragment(first_html);
    let el = frag_doc
        .root_element()
        .children()
        .find_map(ElementRef::wrap)
        .unwrap_or_else(|| frag_doc.root_element());
    if option == "Text" {
        return element_clean_text(el, &excludes);
    }
    if option == "Html" {
        return el.inner_html();
    }
    for attr_name in option.split("||").map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(val) = el.value().attr(attr_name) {
            let mut result = val.to_string();
            if attr_name.to_ascii_lowercase().contains("style") {
                if let Some(cap) = style_url_re().captures(&result) {
                    if let Some(m) = cap.get(1) {
                        result = m.as_str().trim().trim_matches(|c| c == '\'' || c == '"').to_string();
                    }
                }
            }
            if !result.is_empty() {
                return result;
            }
        }
    }
    String::new()
}

pub fn drpy_pdfa(html: &str, rule: &str) -> Vec<String> {
    let clean = rule.trim();
    if html.is_empty() || clean.is_empty() {
        return Vec::new();
    }
    let (frags, _) = select_fragments(html, clean, false);
    frags
}

pub fn drpy_pd(html: &str, rule: &str, base_url: &str) -> String {
    let mut result = drpy_pdfh(html, rule);
    if result.is_empty() || base_url.is_empty() {
        return result;
    }
    let chain = split_chain(rule);
    let option = if chain.len() > 1 {
        chain.last().cloned().unwrap_or_default()
    } else {
        rule.split_whitespace().last().unwrap_or("").to_string()
    };
    if !join_url_attr_re().is_match(&option) || special_url_re().is_match(&result) {
        return result;
    }
    let lower = result.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        result = result.trim().to_string();
    } else {
        result = drpy_join_url(base_url, &result);
    }
    result
}

// ─── QuickJS-NG Sandbox Bootstrap JS ─────────────────────────────────────────

const SANDBOX_BOOTSTRAP_JS: &str = r#"
(function(g) {
  function toBytes(v) {
    if (v && v.__isWord && typeof v.__b64 === 'string') return v.__b64;
    if (v instanceof Uint8Array) {
      let s = ''; for (let i = 0; i < v.length; i++) s += String.fromCharCode(v[i]);
      return __host_b64_encode_latin1(s);
    }
    return __host_b64_encode_utf8(String(v ?? ''));
  }
  function Word(b64) { this.__isWord = true; this.__b64 = String(b64 || ''); }
  Word.prototype.toString = function(encoder) {
    const name = typeof encoder === 'string' ? encoder : (encoder && encoder.name) || 'hex';
    return __host_word_to_string(this.__b64, name);
  };
  const enc = {
    Hex: { name: 'hex', parse: (s) => new Word(__host_hex_to_b64(String(s || ''))) },
    Base64: { name: 'base64', parse: (s) => new Word(String(s || '')) },
    Utf8: { name: 'utf8', parse: (s) => new Word(__host_b64_encode_utf8(String(s || ''))) },
    Latin1: { name: 'latin1', parse: (s) => new Word(__host_b64_encode_latin1(String(s || ''))) }
  };
  const mode = { CBC: 'cbc', ECB: 'ecb' };
  const pad = { Pkcs7: 'pkcs7', NoPadding: 'nopadding', ZeroPadding: 'zeropadding' };
  g.CryptoJS = {
    enc,
    mode,
    pad,
    MD5: (v) => new Word(__host_crypto_hash('md5', toBytes(v))),
    SHA1: (v) => new Word(__host_crypto_hash('sha1', toBytes(v))),
    SHA256: (v) => new Word(__host_crypto_hash('sha256', toBytes(v))),
    SHA512: (v) => new Word(__host_crypto_hash('sha512', toBytes(v))),
    HmacMD5: (v, k) => new Word(__host_hmac('md5', toBytes(v), toBytes(k))),
    HmacSHA1: (v, k) => new Word(__host_hmac('sha1', toBytes(v), toBytes(k))),
    HmacSHA256: (v, k) => new Word(__host_hmac_sha256(toBytes(v), toBytes(k))),
    RC4: {
      encrypt: (data, key) => {
        const ctB64 = __host_rc4_op(toBytes(data), toBytes(key));
        const w = new Word(ctB64);
        return { ciphertext: w, toString: (fmt) => (fmt && fmt.name ? w.toString(fmt) : ctB64) };
      },
      decrypt: (cipher, key) => {
        let ctB64 = '';
        if (cipher && cipher.ciphertext && cipher.ciphertext.__isWord) ctB64 = cipher.ciphertext.__b64;
        else if (cipher && cipher.__isWord) ctB64 = cipher.__b64;
        else ctB64 = String(cipher ?? '').trim();
        return new Word(__host_rc4_op(ctB64, toBytes(key)));
      }
    },
    AES: {
      encrypt: (data, key, cfg) => {
        const c = cfg || {};
        const ivB64 = c.iv ? toBytes(c.iv) : '';
        const m = typeof c.mode === 'string' ? c.mode : 'cbc';
        const p = typeof c.padding === 'string' ? c.padding : 'pkcs7';
        const ctB64 = __host_aes_op('encrypt', toBytes(data), toBytes(key), ivB64, m, p);
        const w = new Word(ctB64);
        return {
          ciphertext: w,
          toString: (fmt) => (fmt && fmt.name ? w.toString(fmt) : ctB64)
        };
      },
      decrypt: (cipher, key, cfg) => {
        const c = cfg || {};
        const ivB64 = c.iv ? toBytes(c.iv) : '';
        const m = typeof c.mode === 'string' ? c.mode : 'cbc';
        const p = typeof c.padding === 'string' ? c.padding : 'pkcs7';
        let ctB64 = '';
        if (cipher && cipher.ciphertext && cipher.ciphertext.__isWord) ctB64 = cipher.ciphertext.__b64;
        else if (cipher && cipher.__isWord) ctB64 = cipher.__b64;
        else ctB64 = String(cipher ?? '').trim();
        return new Word(__host_aes_op('decrypt', ctB64, toBytes(key), ivB64, m, p));
      }
    }
  };
  g.JSEncrypt = function JSEncrypt() {
    this._pub = ''; this._priv = '';
    this.setPublicKey = (k) => { this._pub = String(k || ''); };
    this.setPrivateKey = (k) => { this._priv = String(k || ''); };
    this.encrypt = (v) => { const r = __host_rsa_encrypt(this._pub, String(v ?? '')); return r || false; };
    this.decrypt = (v) => { const r = __host_rsa_decrypt(this._priv, String(v ?? '')); return r || false; };
  };
  function b64ToU8(b64) {
    const raw = __host_b64_decode_latin1(b64);
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
  }
  g.pako = {
    gzip: (v) => b64ToU8(__host_pako_op('gzip', toBytes(v))),
    ungzip: (v, opts) => {
      const b64 = __host_pako_op('ungzip', toBytes(v));
      return opts && opts.to === 'string' ? __host_word_to_string(b64, 'utf8') : b64ToU8(b64);
    },
    deflate: (v) => b64ToU8(__host_pako_op('deflate', toBytes(v))),
    inflate: (v, opts) => {
      const b64 = __host_pako_op('inflate', toBytes(v));
      return opts && opts.to === 'string' ? __host_word_to_string(b64, 'utf8') : b64ToU8(b64);
    }
  };
  g.atob = (s) => __host_b64_decode_latin1(String(s || ''));
  g.btoa = (s) => __host_b64_encode_latin1(String(s || ''));
  g.TextEncoder = function TextEncoder() {
    this.encode = (s) => b64ToU8(__host_b64_encode_utf8(String(s ?? '')));
  };
  g.TextDecoder = function TextDecoder() {
    this.decode = (u8) => __host_word_to_string(toBytes(u8), 'utf8');
  };
  g.pdfh = (html, rule) => __host_pdfh(String(html || ''), String(rule || ''));
  g.pdfa = (html, rule) => JSON.parse(__host_pdfa(String(html || ''), String(rule || '')));
  g.pd = (html, rule, base) => __host_pd(String(html || ''), String(rule || ''), String(base || ''));
  g.joinUrl = (base, val) => __host_join_url(String(base || ''), String(val || ''));
  g.cheerio = {
    load: (html) => {
      const src = String(html || '');
      const wrap = (items) => ({
        length: items.length,
        text: () => items.map(x => __host_pdfh(x, 'Text')).join(' ').trim(),
        html: () => items[0] ? __host_pdfh(items[0], 'Html') : '',
        attr: (name) => items[0] ? (__host_pdfh(items[0], '*&&' + String(name)) || undefined) : undefined,
        eq: (i) => wrap(items[i] !== undefined ? [items[i]] : []),
        each: (fn) => { items.forEach((it, idx) => fn(idx, it)); return wrap(items); },
        toArray: () => [...items]
      });
      return (sel) => wrap(JSON.parse(__host_pdfa(src, String(sel || ''))));
    }
  };
  g.local = {
    get: (ns, name) => __host_local_get(String(ns ?? ''), name === undefined ? '' : String(name), name !== undefined),
    set: (ns, name, val) => { __host_local_set(String(ns ?? ''), String(name ?? ''), val === undefined ? '' : String(val), val !== undefined); return true; },
    delete: (ns, name) => __host_local_delete(String(ns ?? ''), name === undefined ? '' : String(name), name !== undefined)
  };
  g.js2Proxy = (url) => __host_proxy_url(String(url || ''));
  g.req = (url, opts) => {
    const res = JSON.parse(__host_req(String(url || ''), JSON.stringify(opts || {})));
    if (res && typeof res === 'object') {
      const plain = Object.assign({}, res);
      Object.defineProperty(res, 'then', {
        enumerable: false,
        configurable: true,
        value: (onFulfilled, onRejected) => Promise.resolve(plain).then(onFulfilled, onRejected)
      });
    }
    return res;
  };
  g.request = g.req;
  g.$fetch = async (url, opts) => {
    const r = g.req(url, opts);
    return r && typeof r.content === 'string' ? r.content : '';
  };
  g.console = { log: () => {}, warn: () => {}, error: () => {}, info: () => {} };
  g.setTimeout = (fn) => { try { if (typeof fn === 'function') fn(); } catch {} return 0; };
  g.clearTimeout = () => {};
  g.URLSearchParams = function URLSearchParams(init) {
    this._pairs = [];
    if (typeof init === 'string') {
      init.replace(/^\?/, '').split('&').filter(Boolean).forEach(p => {
        const i = p.indexOf('=');
        this._pairs.push(i >= 0 ? [decodeURIComponent(p.slice(0, i)), decodeURIComponent(p.slice(i + 1))] : [decodeURIComponent(p), '']);
      });
    } else if (init && typeof init === 'object') {
      Object.entries(init).forEach(([k, v]) => this._pairs.push([k, String(v ?? '')]));
    }
    this.set = (k, v) => { this._pairs = this._pairs.filter(([x]) => x !== k); this._pairs.push([k, String(v)]); };
    this.append = (k, v) => { this._pairs.push([k, String(v)]); };
    this.get = (k) => { const f = this._pairs.find(([x]) => x === k); return f ? f[1] : null; };
    this.toString = () => this._pairs.map(([k, v]) => encodeURIComponent(k) + '=' + encodeURIComponent(v)).join('&');
  };
  g.URL = function URL(input, base) {
    const resolved = base ? __host_join_url(String(base), String(input)) : String(input || '');
    const m = /^([a-zA-Z][a-zA-Z0-9+.-]*:)\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/.exec(resolved);
    this.href = resolved;
    this.protocol = m ? m[1] : 'https:';
    this.host = m ? m[2] : '';
    this.hostname = this.host.split(':')[0] || '';
    this.port = this.host.includes(':') ? this.host.split(':')[1] : '';
    this.origin = this.protocol + '//' + this.host;
    this.pathname = m ? (m[3] || '/') : '/';
    this.search = m && m[4] ? m[4] : '';
    this.hash = m && m[5] ? m[5] : '';
    this.searchParams = new g.URLSearchParams(this.search);
    this.toString = () => this.href;
  };
})(globalThis);
"#;

struct MemoryModuleResolver {
    entry_url: String,
    entry_origin: String,
    modules: HashMap<String, String>,
}

impl Resolver for MemoryModuleResolver {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str) -> rquickjs::Result<String> {
        if name == self.entry_url {
            return Ok(name.to_string());
        }
        if !name.starts_with("./") && !name.starts_with("../") {
            return Err(JsError::new_resolving_message(base, name, "DRPY_ENGINE_IMPORT_BLOCKED"));
        }
        let resolved = drpy_join_url(base, name);
        let origin = url::Url::parse(&resolved)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        if origin != self.entry_origin {
            return Err(JsError::new_resolving_message(base, name, "DRPY_ENGINE_IMPORT_BLOCKED: cross-origin"));
        }
        if !self.modules.contains_key(&resolved) {
            return Err(JsError::new_resolving_message(base, name, "DRPY_ENGINE_LINK_FAILED: module missing"));
        }
        Ok(resolved)
    }
}

struct MemoryModuleLoader {
    modules: HashMap<String, String>,
}

impl Loader for MemoryModuleLoader {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Module<'js, rquickjs::module::Declared>> {
        let Some(code) = self.modules.get(name) else {
            return Err(JsError::new_loading_message(name, "DRPY_ENGINE_LINK_FAILED: module missing"));
        };
        Module::declare(ctx.clone(), name, code.as_str())
    }
}

#[derive(Clone)]
pub struct ExecutableArtifact {
    pub location: String,
    pub sha256: String,
    pub size: usize,
    pub role: String,
}

#[derive(Clone)]
pub struct ExecutableReview {
    pub source_id: String,
    pub name: String,
    pub kind: String,
    pub revision: String,
    pub config_digest: String,
    pub digest: String,
    pub artifacts: Vec<ExecutableArtifact>,
}

#[derive(Clone)]
struct PreparedBundle {
    review: ExecutableReview,
    entry_url: String,
    entry_code: String,
    esm_modules: HashMap<String, String>,
    code_responses: HashMap<String, String>,
    jar_files: Vec<(String, Vec<u8>)>,
}

const BUNDLE_CACHE_TTL: Duration = Duration::from_secs(180);
const BUNDLE_CACHE_CAP: usize = 32;

pub struct NativeQuickJsService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    proxy: Arc<NativeProxyService>,
    approval_dir: PathBuf,
    legacy_approval_dir: PathBuf,
    resource_dir: PathBuf,
    pending_reviews: Arc<Mutex<HashMap<String, ExecutableReview>>>,
    bundle_cache: Arc<Mutex<HashMap<String, (Instant, PreparedBundle)>>>,
    local_stores: Arc<StdMutex<HashMap<String, HashMap<String, String>>>>,
}

impl NativeQuickJsService {
    pub fn new(
        db: Arc<AppDatabase>,
        _http: reqwest::Client,
        proxy: Arc<NativeProxyService>,
        user_data_dir: PathBuf,
        resource_dir: PathBuf,
    ) -> Self {
        let public_http = ssrf_proxy::build_safe_http_client(
            ssrf_proxy::OutboundPolicy::PublicOnly,
            false,
            5,
        );
        Self {
            db,
            http: public_http,
            proxy,
            approval_dir: user_data_dir.join("executable-approvals"),
            legacy_approval_dir: user_data_dir.join("source-engine").join("executable-approvals"),
            resource_dir,
            pending_reviews: Arc::new(Mutex::new(HashMap::new())),
            bundle_cache: Arc::new(Mutex::new(HashMap::new())),
            local_stores: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    fn approval_path(&self, source_id: &str) -> PathBuf {
        self.approval_dir
            .join(format!("{}.json", sha256_hex(source_id.as_bytes())))
    }

    fn legacy_approval_path(&self, source_id: &str) -> PathBuf {
        self.legacy_approval_dir
            .join(format!("{}.json", sha256_hex(source_id.as_bytes())))
    }

    pub async fn has_any_approvals(&self) -> bool {
        for dir in [&self.approval_dir, &self.legacy_approval_dir] {
            if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
                if matches!(rd.next_entry().await, Ok(Some(_))) {
                    return true;
                }
            }
        }
        false
    }

    async fn read_approval(&self, source_id: &str) -> Option<Value> {
        let raw = match tokio::fs::read_to_string(self.approval_path(source_id)).await {
            Ok(s) => s,
            Err(_) => tokio::fs::read_to_string(self.legacy_approval_path(source_id)).await.ok()?,
        };
        let v: Value = serde_json::from_str(&raw).ok()?;
        if v.get("schema").and_then(Value::as_i64) != Some(1)
            || v.get("sourceId").and_then(Value::as_str) != Some(source_id)
        {
            return None;
        }
        let d = v.get("digest").and_then(Value::as_str)?;
        let cd = v.get("configDigest").and_then(Value::as_str)?;
        if d.len() == 64 && cd.len() == 64 && v.get("approvedAt").and_then(Value::as_str).is_some() {
            Some(v)
        } else {
            None
        }
    }

    async fn write_approval(&self, review: &ExecutableReview) -> Result<Value, String> {
        tokio::fs::create_dir_all(&self.approval_dir)
            .await
            .map_err(|e| e.to_string())?;
        let val = json!({
            "schema": 1,
            "sourceId": review.source_id,
            "revision": review.revision,
            "configDigest": review.config_digest,
            "digest": review.digest,
            "approvedAt": now_iso()
        });
        let target = self.approval_path(&review.source_id);
        let temp = target.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
        let body = serde_json::to_string(&val).map_err(|e| e.to_string())?;
        tokio::fs::write(&temp, body).await.map_err(|e| e.to_string())?;
        tokio::fs::rename(&temp, &target).await.map_err(|e| e.to_string())?;
        Ok(val)
    }

    pub async fn executable_status(&self) -> Result<Value, String> {
        let list = self.db.list_sources().map_err(|e| e.to_string())?;
        let has_files = self.has_any_approvals().await;
        let pending = self.pending_reviews.lock().await.clone();
        let mut out = Vec::with_capacity(list.len());
        for source in list {
            let sid = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if !requires_executable_approval(&source) {
                out.push(json!({
                    "sourceId": sid,
                    "required": false,
                    "approved": true,
                    "reviewReady": false
                }));
                continue;
            }
            let approval = if has_files {
                self.read_approval(&sid).await
            } else {
                None
            };
            let pend = pending.get(&sid);
            if approval.is_none() && pend.is_none() {
                out.push(json!({
                    "sourceId": sid,
                    "required": true,
                    "approved": false,
                    "reviewReady": false
                }));
                continue;
            }
            let digest = executable_config_digest(&source);
            let approved = approval
                .as_ref()
                .and_then(|a| a.get("configDigest"))
                .and_then(Value::as_str)
                == Some(digest.as_str());
            let review_ready = pend.map(|p| p.config_digest == digest).unwrap_or(false);
            let mut row = json!({
                "sourceId": sid,
                "required": true,
                "approved": approved,
                "reviewReady": review_ready
            });
            if let Some(at) = approval.as_ref().and_then(|a| a.get("approvedAt")).and_then(Value::as_str) {
                row["approvedAt"] = Value::String(at.to_string());
            }
            out.push(row);
        }
        Ok(Value::Array(out))
    }

    async fn fetch_artifact_bytes(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        ssrf_proxy::validate_outbound_url(url, true, None).map_err(|e| e.to_string())?;
        let resp = self
            .http
            .get(url)
            .header("User-Agent", "okhttp/3.15")
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("拉取脚本失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} while preparing executable review", resp.status().as_u16()));
        }
        let bytes = ssrf_proxy::read_response_capped(resp, max_bytes)
            .await
            .map_err(|e| format!("Executable artifact size is outside the review limit: {e}"))?;
        if bytes.is_empty() {
            return Err("Executable artifact size is outside the review limit".into());
        }
        Ok(bytes)
    }

    async fn prepare_bundle(&self, source: &Value) -> Result<PreparedBundle, String> {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let name = source.get("name").and_then(Value::as_str).unwrap_or(&sid).to_string();
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
        let revision = source
            .get("configRevision")
            .and_then(Value::as_str)
            .unwrap_or("legacy")
            .to_string();
        let config_digest = executable_config_digest(source);
        let mut artifacts: Vec<ExecutableArtifact> = Vec::new();
        let mut entry_url = String::new();
        let mut entry_code = String::new();
        let mut esm_modules: HashMap<String, String> = HashMap::new();
        let mut code_responses: HashMap<String, String> = HashMap::new();
        let mut jar_files: Vec<(String, Vec<u8>)> = Vec::new();

        if requires_executable_approval(source) {
            if kind == "T3_JAR" {
                let jar_spec = source.get("jar").and_then(Value::as_str).unwrap_or("");
                let parts: Vec<&str> = jar_spec.split(';').map(str::trim).collect();
                let loc = parts.first().copied().unwrap_or("");
                if !loc.is_empty() {
                    let expected_md5 = parts
                        .iter()
                        .position(|p| p.eq_ignore_ascii_case("md5"))
                        .and_then(|i| parts.get(i + 1))
                        .map(|s| s.to_ascii_lowercase())
                        .filter(|s| !s.is_empty());
                    let mut seen_locs: HashSet<String> = HashSet::new();
                    let mut seen_rel: HashSet<String> = HashSet::new();
                    let mut queue: VecDeque<(String, String, &'static str)> = VecDeque::new();
                    queue.push_back((loc.to_string(), "source.jar".to_string(), "entry"));
                    let mut total_jar_bytes = 0usize;

                    while let Some((target, rel_path, role)) = queue.pop_front() {
                        if !seen_locs.insert(target.clone()) {
                            continue;
                        }
                        if seen_locs.len() > 32 {
                            return Err("JAR dependency count exceeds review limit".into());
                        }
                        let folded_rel = rel_path.to_ascii_lowercase();
                        if !seen_rel.insert(folded_rel) {
                            return Err("JAR_CLASSPATH_UNREVIEWABLE: Windows path collision".into());
                        }
                        let bytes = if target.starts_with("http://") || target.starts_with("https://") {
                            self.fetch_artifact_bytes(&target, MAX_JAR_BYTES).await?
                        } else {
                            let b = tokio::fs::read(&target).await.map_err(|e| e.to_string())?;
                            if b.is_empty() || b.len() > MAX_JAR_BYTES {
                                return Err("JAR exceeds 64 MB review limit".into());
                            }
                            b
                        };
                        total_jar_bytes = total_jar_bytes.saturating_add(bytes.len());
                        if total_jar_bytes > 128 * 1024 * 1024 {
                            return Err("JAR graph exceeds 128 MB review limit".into());
                        }
                        if role == "entry" {
                            if let Some(ref exp) = expected_md5 {
                                if md5_hex(&bytes) != *exp {
                                    return Err("Spider JAR MD5 mismatch".into());
                                }
                            }
                            entry_url = target.clone();
                        }
                        let deps = jar_class_path(&bytes)?;
                        artifacts.push(ExecutableArtifact {
                            location: target.clone(),
                            sha256: sha256_hex(&bytes),
                            size: bytes.len(),
                            role: role.into(),
                        });
                        jar_files.push((rel_path.clone(), bytes));

                        let parent_rel = Path::new(&rel_path)
                            .parent()
                            .and_then(|p| p.to_str())
                            .unwrap_or("");
                        for dep in deps {
                            let child_loc = if target.starts_with("http://") || target.starts_with("https://") {
                                drpy_join_url(&target, &dep)
                            } else {
                                Path::new(&target)
                                    .parent()
                                    .unwrap_or(Path::new("."))
                                    .join(&dep)
                                    .to_string_lossy()
                                    .into_owned()
                            };
                            let child_rel = if parent_rel.is_empty() {
                                dep
                            } else {
                                format!("{parent_rel}/{dep}")
                            };
                            queue.push_back((child_loc, child_rel, "dependency"));
                        }
                    }
                }
            } else if kind == "PLUGIN" {
                let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
                if ep.starts_with("http://") || ep.starts_with("https://") {
                    return Err("Plugins must be installed from a local directory".into());
                }
                let manifest_bytes = tokio::fs::read(ep).await.map_err(|e| e.to_string())?;
                if manifest_bytes.len() > MAX_CODE_BYTES {
                    return Err("Plugin manifest exceeds review limit".into());
                }
                let manifest: Value =
                    serde_json::from_slice(&manifest_bytes).map_err(|e| format!("无效插件清单: {e}"))?;
                let entry_rel = manifest.get("entry").and_then(Value::as_str).unwrap_or("index.js").trim();
                let entry_rel_path = Path::new(entry_rel);
                if entry_rel.is_empty()
                    || entry_rel_path.is_absolute()
                    || entry_rel_path.components().any(|c| {
                        matches!(c, std::path::Component::ParentDir | std::path::Component::Prefix(_))
                    })
                {
                    return Err("安全保护：插件清单 entry 路径不允许绝对路径或上级目录穿越".into());
                }
                let base_dir = Path::new(ep).parent().unwrap_or(Path::new("."));
                let base_canon = base_dir
                    .canonicalize()
                    .map_err(|e| format!("无法解析插件根目录: {e}"))?;
                let entry_path = base_dir.join(entry_rel_path);
                let entry_canon = entry_path
                    .canonicalize()
                    .map_err(|e| format!("无法解析插件入口文件: {e}"))?;
                if !entry_canon.starts_with(&base_canon) {
                    return Err("安全保护：插件入口文件逃逸出插件根目录".into());
                }
                let code_bytes = tokio::fs::read(&entry_canon).await.map_err(|e| e.to_string())?;
                if code_bytes.len() > MAX_CODE_BYTES {
                    return Err("Plugin entry exceeds review limit".into());
                }
                entry_url = entry_canon.to_string_lossy().into_owned();
                entry_code = String::from_utf8_lossy(&code_bytes).into_owned();
                artifacts.push(ExecutableArtifact {
                    location: ep.to_string(),
                    sha256: sha256_hex(&manifest_bytes),
                    size: manifest_bytes.len(),
                    role: "manifest".into(),
                });
                artifacts.push(ExecutableArtifact {
                    location: entry_url.clone(),
                    sha256: sha256_hex(&code_bytes),
                    size: code_bytes.len(),
                    role: "entry".into(),
                });
            } else {
                let script_url = self.resolve_script_url(source)?;
                let entry_bytes = self.fetch_artifact_bytes(&script_url, MAX_CODE_BYTES).await?;
                let raw_entry = String::from_utf8_lossy(&entry_bytes).into_owned();
                entry_url = script_url.clone();
                entry_code = patch_dollar_require(&raw_entry);
                artifacts.push(ExecutableArtifact {
                    location: script_url.clone(),
                    sha256: sha256_hex(&entry_bytes),
                    size: entry_bytes.len(),
                    role: "entry".into(),
                });

                let mut total_code_bytes = entry_bytes.len();
                let mut scan_queue: VecDeque<String> = VecDeque::new();
                scan_queue.push_back(raw_entry.clone());

                // Recursively fetch same-origin relative ESM module graph (for multi-file Drpy2)
                if kind != "T3_PY" && looks_like_esm(&raw_entry) {
                    let entry_origin = url::Url::parse(&script_url)
                        .map(|u| u.origin().ascii_serialization())
                        .unwrap_or_default();
                    esm_modules.insert(script_url.clone(), entry_code.clone());
                    let mut mod_queue: VecDeque<(String, String)> = VecDeque::new();
                    mod_queue.push_back((script_url.clone(), raw_entry.clone()));
                    while let Some((parent_url, parent_code)) = mod_queue.pop_front() {
                        for cap in esm_import_re().captures_iter(&parent_code) {
                            let Some(spec) = cap.get(1).map(|m| m.as_str()) else { continue };
                            let resolved = drpy_join_url(&parent_url, spec);
                            let origin = url::Url::parse(&resolved)
                                .map(|u| u.origin().ascii_serialization())
                                .unwrap_or_default();
                            if origin != entry_origin {
                                return Err(format!("DRPY_ENGINE_IMPORT_BLOCKED: cross-origin {resolved}"));
                            }
                            if esm_modules.contains_key(&resolved) {
                                continue;
                            }
                            if esm_modules.len() >= 48 {
                                return Err("Executable dependency count exceeds review limit".into());
                            }
                            let dep_bytes = self.fetch_artifact_bytes(&resolved, MAX_CODE_BYTES).await?;
                            total_code_bytes = total_code_bytes.saturating_add(dep_bytes.len());
                            if total_code_bytes > 16 * 1024 * 1024 {
                                return Err("Executable dependency graph exceeds review limit".into());
                            }
                            let dep_raw = String::from_utf8_lossy(&dep_bytes).into_owned();
                            let dep_patched = patch_dollar_require(&dep_raw);
                            artifacts.push(ExecutableArtifact {
                                location: resolved.clone(),
                                sha256: sha256_hex(&dep_bytes),
                                size: dep_bytes.len(),
                                role: "dependency".into(),
                            });
                            esm_modules.insert(resolved.clone(), dep_patched);
                            scan_queue.push_back(dep_raw.clone());
                            mod_queue.push_back((resolved, dep_raw));
                        }
                    }
                }

                // Remote or inline rule ext
                if let Some(ext) = source.get("ext").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    if ext.starts_with("http://") || ext.starts_with("https://") {
                        if artifacts.iter().all(|a| a.location != ext) {
                            let eb = self.fetch_artifact_bytes(ext, MAX_CODE_BYTES).await?;
                            total_code_bytes = total_code_bytes.saturating_add(eb.len());
                            let etext = String::from_utf8_lossy(&eb).into_owned();
                            code_responses.insert(ext.to_string(), etext.clone());
                            scan_queue.push_back(etext);
                            artifacts.push(ExecutableArtifact {
                                location: ext.to_string(),
                                sha256: sha256_hex(&eb),
                                size: eb.len(),
                                role: "rule".into(),
                            });
                        }
                    } else if ext.to_ascii_lowercase().starts_with("file:") {
                        return Err("DRPY_RULE_FILE_UNREVIEWABLE: use inline rule or HTTP(S) URL".into());
                    } else {
                        scan_queue.push_back(ext.to_string());
                        artifacts.push(ExecutableArtifact {
                            location: "inline:rule".into(),
                            sha256: sha256_hex(ext.as_bytes()),
                            size: ext.len(),
                            role: "rule".into(),
                        });
                    }
                }

                // Review literal $require('https://...') dependencies into immutable whitelist
                while let Some(code_chunk) = scan_queue.pop_front() {
                    for cap in dollar_require_re().captures_iter(&code_chunk) {
                        let Some(raw_dep) = cap.get(1).map(|m| m.as_str()) else { continue };
                        let Ok(u) = url::Url::parse(raw_dep) else { continue };
                        let loc = u.to_string();
                        if code_responses.contains_key(&loc) {
                            continue;
                        }
                        if artifacts.len() >= 48 {
                            return Err("Executable dependency count exceeds review limit".into());
                        }
                        let dep_bytes = self.fetch_artifact_bytes(&loc, MAX_CODE_BYTES).await?;
                        total_code_bytes = total_code_bytes.saturating_add(dep_bytes.len());
                        if total_code_bytes > 16 * 1024 * 1024 {
                            return Err("Executable dependency graph exceeds review limit".into());
                        }
                        let dep_text = String::from_utf8_lossy(&dep_bytes).into_owned();
                        code_responses.insert(loc.clone(), dep_text.clone());
                        scan_queue.push_back(dep_text);
                        artifacts.push(ExecutableArtifact {
                            location: loc,
                            sha256: sha256_hex(&dep_bytes),
                            size: dep_bytes.len(),
                            role: "dependency".into(),
                        });
                    }
                }
            }
        }

        artifacts.sort_by(|a, b| a.location.cmp(&b.location));
        let digest_input = json!({
            "configDigest": config_digest,
            "artifacts": artifacts.iter().map(|a| json!({
                "location": a.location,
                "sha256": a.sha256,
                "role": a.role
            })).collect::<Vec<_>>()
        });
        let digest = sha256_hex(stable_json(&digest_input).as_bytes());
        let review = ExecutableReview {
            source_id: sid,
            name,
            kind,
            revision,
            config_digest,
            digest,
            artifacts,
        };
        Ok(PreparedBundle {
            review,
            entry_url,
            entry_code,
            esm_modules,
            code_responses,
            jar_files,
        })
    }

    async fn prepare_review(&self, source: &Value) -> Result<ExecutableReview, String> {
        Ok(self.prepare_bundle(source).await?.review)
    }

    pub async fn review_executable(&self, source_id: &str, save_path: &str) -> Result<Value, String> {
        let source = self
            .db
            .get_source(source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "来源不存在".to_string())?;
        let review = self.prepare_review(&source).await?;
        self.pending_reviews
            .lock()
            .await
            .insert(source_id.to_string(), review.clone());
        if !save_path.is_empty() {
            let mut lines = vec![
                format!("# 外部代码审核报告：{}", review.name),
                String::new(),
                format!("- Source ID: `{}`", review.source_id),
                format!("- Type: `{}`", review.kind),
                format!("- Config Digest: `{}`", review.config_digest),
                String::new(),
            ];
            for art in &review.artifacts {
                lines.push(format!("## {}: {}", art.role, art.location));
                lines.push(format!("- SHA256: `{}` ({} bytes)", art.sha256, art.size));
                lines.push(String::new());
            }
            tokio::fs::write(save_path, lines.join("\n"))
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({
            "canceled": false,
            "path": save_path,
            "digest": review.config_digest
        }))
    }

    pub async fn approve_executable(&self, source_id: &str) -> Result<Value, String> {
        let source = self
            .db
            .get_source(source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "来源不存在".to_string())?;
        let current_config_digest = executable_config_digest(&source);
        let review = match self.pending_reviews.lock().await.get(source_id).cloned() {
            Some(r) if r.config_digest == current_config_digest => r,
            _ => self.prepare_review(&source).await?,
        };
        self.write_approval(&review).await?;
        self.bundle_cache.lock().await.retain(|k, _| !k.starts_with(&format!("{source_id}\0")));
        Ok(json!({
            "approved": true,
            "digest": review.config_digest
        }))
    }

    pub async fn revoke_executable(&self, source_id: &str) -> Result<Value, String> {
        self.pending_reviews.lock().await.remove(source_id);
        self.bundle_cache.lock().await.retain(|k, _| !k.starts_with(&format!("{source_id}\0")));
        let _ = tokio::fs::remove_file(self.approval_path(source_id)).await;
        let _ = tokio::fs::remove_file(self.legacy_approval_path(source_id)).await;
        Ok(Value::Bool(true))
    }

    fn resolve_script_url(&self, source: &Value) -> Result<String, String> {
        let ext = source.get("ext").and_then(Value::as_str).unwrap_or("").trim();
        let ep = source.get("endpoint").and_then(Value::as_str).unwrap_or("").trim();
        for cand in [ep, ext] {
            if (cand.starts_with("http://") || cand.starts_with("https://"))
                && (cand.to_ascii_lowercase().contains(".js") || cand.to_ascii_lowercase().contains(".py"))
            {
                return Ok(cand.to_string());
            }
        }
        for cand in [ext, ep] {
            if cand.starts_with("http://") || cand.starts_with("https://") {
                return Ok(cand.to_string());
            }
        }
        Err("脚本源缺少有效的 HTTP(S) 脚本地址".into())
    }

    async fn load_verified_bundle(&self, source: &Value) -> Result<PreparedBundle, String> {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let allow_cache = kind != "PLUGIN" && kind != "T3_JAR";
        let cfg_digest = executable_config_digest(source);
        let cache_key = format!("{sid}\0{cfg_digest}");
        let cached_bundle = if allow_cache {
            let guard = self.bundle_cache.lock().await;
            guard
                .get(&cache_key)
                .filter(|(ts, _)| ts.elapsed() < BUNDLE_CACHE_TTL)
                .map(|(_, b)| b.clone())
        } else {
            None
        };
        let bundle = match cached_bundle {
            Some(b) => b,
            None => {
                let prepared = self.prepare_bundle(source).await?;
                if allow_cache {
                    let mut guard = self.bundle_cache.lock().await;
                    guard.retain(|_, (ts, _)| ts.elapsed() < BUNDLE_CACHE_TTL);
                    if guard.len() >= BUNDLE_CACHE_CAP {
                        if let Some(old_k) = guard.iter().min_by_key(|(_, (ts, _))| *ts).map(|(k, _)| k.clone()) {
                            guard.remove(&old_k);
                        }
                    }
                    guard.insert(cache_key, (Instant::now(), prepared.clone()));
                }
                prepared
            }
        };
        if requires_executable_approval(source) {
            let approval = self.read_approval(sid).await;
            let trusted = approval.as_ref().map(|a| {
                a.get("configDigest").and_then(Value::as_str) == Some(bundle.review.config_digest.as_str())
                    && a.get("digest").and_then(Value::as_str) == Some(bundle.review.digest.as_str())
                    && a.get("revision").and_then(Value::as_str) == Some(bundle.review.revision.as_str())
            }) == Some(true);
            if !trusted {
                return Err("[SOURCE_EXECUTABLE_NOT_APPROVED] 此版本代码尚未审核授权或代码已更新（SHA256 不一致）。请在来源页面导出代码审核后，批准该版本。".into());
            }
        }
        Ok(bundle)
    }

    pub async fn call_js_source(
        &self,
        source: &Value,
        attempts: &[(&str, Vec<Value>)],
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "T3_PY" {
            return self.call_python_source(source, attempts, timeout_ms).await;
        }
        if kind == "T3_JAR" {
            return self.call_jvm_jar_source(source, attempts, timeout_ms).await;
        }
        let bundle = self.load_verified_bundle(source).await?;
        let ext_str = source.get("ext").and_then(Value::as_str).unwrap_or("").to_string();
        let proxy_base = self
            .proxy
            .descriptor()
            .await
            .ok()
            .and_then(|v| v.get("baseUrl").and_then(Value::as_str).map(String::from))
            .unwrap_or_default();
        let owned_attempts: Vec<(String, Vec<Value>)> = attempts
            .iter()
            .map(|(m, a)| ((*m).to_string(), a.clone()))
            .collect();
        let http = self.http.clone();
        let local_stores = Arc::clone(&self.local_stores);
        let handle = tokio::runtime::Handle::current();

        tokio::task::spawn_blocking(move || {
            execute_in_quickjs_sandbox(
                &sid,
                &bundle.entry_url,
                &bundle.entry_code,
                bundle.esm_modules,
                bundle.code_responses,
                &ext_str,
                &owned_attempts,
                &proxy_base,
                timeout_ms.clamp(2_000, 30_000),
                http,
                local_stores,
                handle,
            )
        })
        .await
        .map_err(|e| format!("QuickJS 沙箱执行线程异常: {e}"))?
    }

    fn resolve_jvm_host_jar(&self) -> Option<PathBuf> {
        let mut candidates = vec![
            self.resource_dir.join("jvm").join("jvm-spider-host.jar"),
            self.resource_dir.join("jvm-spider-host.jar"),
        ];
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("services").join("jvm-spider-host").join("dist").join("jvm-spider-host.jar"));
            candidates.push(cwd.join("..").join("..").join("services").join("jvm-spider-host").join("dist").join("jvm-spider-host.jar"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("jvm").join("jvm-spider-host.jar"));
                candidates.push(dir.join("resources").join("jvm").join("jvm-spider-host.jar"));
            }
        }
        candidates.into_iter().find(|p| p.is_file())
    }

    fn resolve_csp_class_name(source: &Value) -> Result<String, String> {
        let api = source.get("endpoint").and_then(Value::as_str).unwrap_or("").trim();
        let resolve = |raw: &str| -> String {
            let trimmed = raw
                .strip_prefix("csp_")
                .or_else(|| raw.strip_prefix("CSP_"))
                .unwrap_or(raw)
                .trim();
            if trimmed.contains('.') {
                trimmed.to_string()
            } else {
                format!("com.github.catvod.spider.{trimmed}")
            }
        };
        if api.to_ascii_lowercase().starts_with("csp_") && api.len() > 4 {
            return Ok(resolve(api));
        }
        let ext = source.get("ext").and_then(Value::as_str).unwrap_or("").trim();
        if let Ok(v) = serde_json::from_str::<Value>(ext) {
            if let Some(cls) = v.get("class").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Ok(resolve(cls));
            }
        }
        if let Some(rest) = ext.strip_prefix("class:").map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(resolve(rest));
        }
        Err("Java Spider requires endpoint csp_ClassName or ext {\"class\":\"...\"}".into())
    }

    pub async fn call_jvm_jar_source(
        &self,
        source: &Value,
        attempts: &[(&str, Vec<Value>)],
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let bundle = self.load_verified_bundle(source).await?;
        let Some((_, entry_bytes)) = bundle.jar_files.first() else {
            return Err("[ANDROID_COMPANION_REQUIRED] 该来源缺少 JAR 附件，请在设置中连接 Android 伴侣设备后使用。".into());
        };
        let inspected = inspect_jar_strict(entry_bytes);
        let jar_kind = inspected.get("kind").and_then(Value::as_str).unwrap_or("INVALID");
        if jar_kind != "JVM" {
            return Err(format!(
                "[ANDROID_COMPANION_REQUIRED] 该 JAR 为 {jar_kind}（Android DEX/原生库），无法在桌面 JVM 直接运行，请在设置中连接 Android 伴侣设备后使用。"
            ));
        }
        let host_jar = self
            .resolve_jvm_host_jar()
            .ok_or_else(|| "缺少 jvm-spider-host.jar，无法启动纯 JVM 爬虫宿主".to_string())?;
        let class_name = Self::resolve_csp_class_name(source)?;
        let sid = source.get("id").and_then(Value::as_str).unwrap_or("jar").to_string();
        let ext = source.get("ext").and_then(Value::as_str).unwrap_or("").to_string();

        let stage_dir = std::env::temp_dir().join(format!("fnd-jvm-{}", uuid::Uuid::new_v4().simple()));
        tokio::fs::create_dir_all(&stage_dir)
            .await
            .map_err(|e| e.to_string())?;
        for (rel, bytes) in &bundle.jar_files {
            let target = stage_dir.join(rel);
            if let Some(parent) = target.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            tokio::fs::write(&target, bytes).await.map_err(|e| e.to_string())?;
        }
        let staged_jar = stage_dir.join("source.jar").to_string_lossy().into_owned();

        let run_result = async {
            let mut cmd = tokio::process::Command::new("java");
            cmd.args([
                "-Xms16m",
                "-Xmx128m",
                "-Djava.awt.headless=true",
                "-cp",
                &host_jar.to_string_lossy(),
                "com.freenewdesk.jvm.SpiderHost",
            ])
            .current_dir(&stage_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = cmd.spawn().map_err(|_| {
                "[SRC_JAVA_RUNTIME_MISSING] 该源为纯 JVM JAR，但本机未检测到 Java (JRE 17+)，请安装 Java 或连接 Android 伴侣。".to_string()
            })?;

            let mut stdin = child.stdin.take().ok_or_else(|| "JVM 管道不可用".to_string())?;
            let stdout = child.stdout.take().ok_or_else(|| "JVM 输出不可用".to_string())?;
            let mut lines = BufReader::new(stdout).lines();

            let b64u = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s.as_bytes());
            let rpc = |op: &str, args: &[String]| {
                let id = uuid::Uuid::new_v4().to_string();
                let mut parts = vec![op.to_string(), id.clone()];
                for a in args {
                    parts.push(b64u(a));
                }
                (id, format!("{}\n", parts.join("\t")))
            };

            let (pid, pline) = rpc("PING", &[]);
            jvm_send_and_recv(&mut stdin, &mut lines, &pid, &pline, 8_000).await?;
            let (iid, iline) = rpc("INIT", &[sid.clone(), staged_jar, class_name, ext]);
            jvm_send_and_recv(&mut stdin, &mut lines, &iid, &iline, 15_000).await?;

            let mut last_err = String::from("JVM Spider method failed");
            let mut result_val: Option<Value> = None;
            for (method, raw_args) in attempts {
                let str_args: Vec<String> = raw_args
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Number(n) => n.to_string(),
                        Value::Array(arr) if *method == "detailContent" => arr
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\u{001f}"),
                        _ => v.to_string(),
                    })
                    .collect();
                let mut call_args = vec![sid.clone(), (*method).to_string(), str_args.len().to_string()];
                call_args.extend(str_args);
                let (cid, cline) = rpc("CALL", &call_args);
                match jvm_send_and_recv(&mut stdin, &mut lines, &cid, &cline, timeout_ms.clamp(3_000, 25_000)).await {
                    Ok(raw) => {
                        let t = raw.trim();
                        result_val = Some(if t.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str::<Value>(t).unwrap_or_else(|_| Value::String(t.to_string()))
                        });
                        break;
                    }
                    Err(e) => last_err = e,
                }
            }

            let (_did, dline) = rpc("DESTROY", &[sid]);
            let _ = stdin.write_all(dline.as_bytes()).await;
            let _ = child.kill().await;
            result_val.ok_or(last_err)
        }
        .await;

        let _ = tokio::fs::remove_dir_all(&stage_dir).await;
        run_result
    }

    async fn call_python_source(
        &self,
        source: &Value,
        attempts: &[(&str, Vec<Value>)],
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let bundle = self.load_verified_bundle(source).await?;
        let code = bundle.entry_code;
        let attempt_list: Vec<Value> = attempts
            .iter()
            .map(|(m, a)| json!({ "method": m, "args": a }))
            .collect();
        let payload = json!({
            "code": code,
            "attempts": attempt_list,
            "ext": source.get("ext").and_then(Value::as_str).unwrap_or("")
        });
        let runner = r#"
import sys, json, types, base64, hashlib, re, time
from urllib import request, parse

class _Resp:
    def __init__(self, r):
        self.status_code = r.code
        self.headers = dict(r.headers)
        self.url = r.geturl()
        self.encoding = r.headers.get_content_charset() or 'utf-8'
        self.content = r.read(4 * 1024 * 1024 + 1)
        if len(self.content) > 4 * 1024 * 1024:
            raise ValueError('response limit')
    @property
    def ok(self): return self.status_code < 400
    @property
    def text(self): return self.content.decode(self.encoding, errors='replace')
    def json(self): return json.loads(self.text)
    def raise_for_status(self):
        if self.status_code >= 400: raise RuntimeError(f'HTTP {self.status_code}')

class Spider:
    def __init__(self): self._cache = {}
    def init(self, extend=''): pass
    def getName(self): return self.__class__.__name__
    def getDependence(self): return []
    def destroy(self): pass
    def homeVideoContent(self): return {'list': []}
    def isVideoFormat(self, url): return bool(re.search(r'\.(?:m3u8|mp4|mkv|flv|avi|mov|ts)(?:[?#]|$)', str(url), re.I))
    def manualVideoCheck(self): return False
    def log(self, message): pass
    def json2str(self, obj): return json.dumps(obj, ensure_ascii=False)
    def str2json(self, text): return json.loads(text)
    def base64Encode(self, text): return base64.b64encode(str(text).encode('utf-8')).decode('ascii')
    def base64Decode(self, text): return base64.b64decode(str(text)).decode('utf-8')
    def md5(self, text): return hashlib.md5(str(text).encode('utf-8')).hexdigest()
    def getCache(self, key):
        v, exp = getattr(self, '_cache', {}).get(key, (None, 0))
        if exp and exp <= time.monotonic():
            self.delCache(key)
            return None
        return v
    def setCache(self, key, value):
        if not hasattr(self, '_cache'): self._cache = {}
        exp = value.get('expires', 0) if isinstance(value, dict) else 0
        self._cache[key] = (value, time.monotonic() + max(0, float(exp) - time.time()) if exp else 0)
    def delCache(self, key): getattr(self, '_cache', {}).pop(key, None)
    def fetch(self, url, params=None, cookies=None, headers=None, timeout=10, verify=True, stream=False, allow_redirects=True):
        return self._request(url, None, params, cookies, headers, timeout, allow_redirects)
    def post(self, url, data=None, headers=None, cookies=None, timeout=10, verify=True, json=None, allow_redirects=True, params=None):
        hdrs = dict(headers or {})
        if json is not None:
            data = self.json2str(json).encode('utf-8')
            hdrs.setdefault('Content-Type', 'application/json')
        elif isinstance(data, dict):
            data = parse.urlencode(data, doseq=True).encode('utf-8')
        elif isinstance(data, str):
            data = data.encode('utf-8')
        return self._request(url, data if data is not None else b'', params, cookies, hdrs, timeout, allow_redirects)
    def _request(self, url, data, params, cookies, headers, timeout, allow_redirects):
        import ipaddress, socket
        parsed = parse.urlsplit(url)
        if parsed.scheme not in ('http', 'https'):
            raise ValueError('HTTP(S) required')
        host = (parsed.hostname or '').lower()
        if not host or host in ('localhost', 'metadata.google.internal', 'metadata.goog', 'metadata'):
            raise ValueError('Blocked host')
        try:
            for info in socket.getaddrinfo(host, None):
                ip = ipaddress.ip_address(info[4][0])
                if ip.is_loopback or ip.is_private or ip.is_link_local or ip.is_reserved or ip.is_multicast:
                    raise ValueError('Blocked non-public IP')
        except ValueError:
            raise
        except Exception:
            pass
        if params:
            p = parsed
            q = '&'.join(filter(None, [p.query, parse.urlencode(params, doseq=True)]))
            url = parse.urlunsplit(p._replace(query=q))
        hdrs = dict(headers or {})
        if cookies:
            hdrs['Cookie'] = '; '.join(f'{k}={v}' for k, v in cookies.items()) if isinstance(cookies, dict) else str(cookies)
        req = request.Request(url, data=data, headers=hdrs)
        with request.urlopen(req, timeout=max(1, min(20, float(timeout or 10)))) as resp:
            return _Resp(resp)

base_pkg = types.ModuleType('base')
spider_mod = types.ModuleType('base.spider')
spider_mod.Spider = Spider
spider_mod.Response = _Resp
base_pkg.spider = spider_mod
sys.modules['base'] = base_pkg
sys.modules['base.spider'] = spider_mod

data = json.loads(sys.stdin.read())
ns = {}
exec(compile(data["code"], "<spider.py>", "exec"), ns)
cls = None
for v in ns.values():
    if isinstance(v, type) and v is not Spider and (issubclass(v, Spider) or hasattr(v, "homeContent")):
        cls = v
        break
if cls is None:
    raise RuntimeError("Python Spider class not found")
inst = cls()
if hasattr(inst, "init"):
    inst.init(data.get("ext", ""))
last_err = None
for att in data.get("attempts", []):
    m = att["method"]
    if not hasattr(inst, m): continue
    try:
        res = getattr(inst, m)(*att.get("args", []))
        print(json.dumps(res, ensure_ascii=False))
        sys.exit(0)
    except Exception as e:
        last_err = e
raise RuntimeError(str(last_err or "Python Spider method failed"))
"#;
        let mut cmd = tokio::process::Command::new("python");
        cmd.kill_on_drop(true)
            .args(["-I", "-c", runner])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|_| "[SRC_PYTHON_RUNTIME_MISSING] 本机未检测到 Python 3 环境，无法运行 T3_PY 源。".to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(payload.to_string().as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        let output = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output())
            .await
            .map_err(|_| "Python 爬虫执行超时".to_string())?
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if err.is_empty() { "Python 爬虫执行失败".into() } else { err });
        }
        let out_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
        serde_json::from_str::<Value>(&out_str).map_err(|e| format!("Python 爬虫输出解析失败: {e}"))
    }
}

async fn jvm_send_and_recv(
    stdin: &mut tokio::process::ChildStdin,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    req_id: &str,
    line: &str,
    t_ms: u64,
) -> Result<String, String> {
    stdin.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;
    let resp = tokio::time::timeout(Duration::from_millis(t_ms), lines.next_line())
        .await
        .map_err(|_| "JVM SpiderHost 超时".to_string())?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "JVM SpiderHost 已退出".to_string())?;
    let cols: Vec<&str> = resp.trim_end_matches('\r').split('\t').collect();
    if cols.len() < 3 || cols[1] != req_id {
        return Err("JVM SpiderHost 协议响应无效".into());
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cols[2].trim_end_matches('='))
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default();
    if cols[0] == "OK" {
        Ok(decoded)
    } else {
        Err(decoded)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_in_quickjs_sandbox(
    source_id: &str,
    entry_url: &str,
    code: &str,
    mut esm_modules: HashMap<String, String>,
    code_responses: HashMap<String, String>,
    rule_ext: &str,
    attempts: &[(String, Vec<Value>)],
    proxy_base_url: &str,
    timeout_ms: u64,
    http: reqwest::Client,
    local_stores: Arc<StdMutex<HashMap<String, HashMap<String, String>>>>,
    rt_handle: tokio::runtime::Handle,
) -> Result<Value, String> {
    let rt = Runtime::new().map_err(|e| format!("创建 QuickJS 运行时失败: {e}"))?;
    rt.set_memory_limit(QJS_MEMORY_LIMIT);
    rt.set_max_stack_size(QJS_STACK_LIMIT);
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));

    let is_esm = looks_like_esm(code) || !esm_modules.is_empty();
    if is_esm {
        let entry_origin = url::Url::parse(entry_url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        esm_modules.entry(entry_url.to_string()).or_insert_with(|| code.to_string());
        rt.set_loader(
            MemoryModuleResolver {
                entry_url: entry_url.to_string(),
                entry_origin,
                modules: esm_modules.clone(),
            },
            MemoryModuleLoader { modules: esm_modules },
        );
    }

    let ctx = Context::full(&rt).map_err(|e| format!("创建 QuickJS 上下文失败: {e}"))?;
    let sid_owned = source_id.to_string();
    let proxy_owned = proxy_base_url.to_string();

    ctx.with(|ctx| -> Result<Value, String> {
        let globals = ctx.globals();

        // Base64 & hex helpers
        globals
            .set(
                "__host_b64_encode_utf8",
                Function::new(ctx.clone(), |s: String| {
                    base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_b64_encode_latin1",
                Function::new(ctx.clone(), |s: String| {
                    let bytes: Vec<u8> = s.chars().map(|c| (c as u32 & 0xFF) as u8).collect();
                    base64::engine::general_purpose::STANDARD.encode(&bytes)
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_b64_decode_latin1",
                Function::new(ctx.clone(), |b64: String| -> String {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .unwrap_or_default();
                    bytes.into_iter().map(|b| b as char).collect()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_hex_to_b64",
                Function::new(ctx.clone(), |hex: String| -> String {
                    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
                    let mut out = Vec::with_capacity(clean.len() / 2);
                    for pair in clean.as_bytes().chunks_exact(2) {
                        if let (Some(h), Some(l)) = (
                            (pair[0] as char).to_digit(16),
                            (pair[1] as char).to_digit(16),
                        ) {
                            out.push(((h << 4) | l) as u8);
                        }
                    }
                    base64::engine::general_purpose::STANDARD.encode(&out)
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_word_to_string",
                Function::new(ctx.clone(), |b64: String, enc: String| -> String {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .unwrap_or_default();
                    match enc.to_ascii_lowercase().as_str() {
                        "base64" => base64::engine::general_purpose::STANDARD.encode(&bytes),
                        "utf8" | "utf-8" => String::from_utf8_lossy(&bytes).into_owned(),
                        "latin1" => bytes.into_iter().map(|b| b as char).collect(),
                        _ => {
                            let mut h = String::with_capacity(bytes.len() * 2);
                            for b in bytes {
                                use std::fmt::Write;
                                let _ = write!(&mut h, "{b:02x}");
                            }
                            h
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // CryptoJS host bindings (MD5, SHA1, SHA256, SHA512, HMAC, RC4)
        globals
            .set(
                "__host_crypto_hash",
                Function::new(ctx.clone(), |alg: String, b64: String| -> String {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .unwrap_or_default();
                    let digest: Vec<u8> = match alg.as_str() {
                        "md5" => Md5::digest(&bytes).to_vec(),
                        "sha1" => Sha1::digest(&bytes).to_vec(),
                        "sha512" => sha2::Sha512::digest(&bytes).to_vec(),
                        _ => Sha256::digest(&bytes).to_vec(),
                    };
                    base64::engine::general_purpose::STANDARD.encode(&digest)
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_hmac",
                Function::new(ctx.clone(), |alg: String, data_b64: String, key_b64: String| -> String {
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(data_b64.trim())
                        .unwrap_or_default();
                    let key = base64::engine::general_purpose::STANDARD
                        .decode(key_b64.trim())
                        .unwrap_or_default();
                    let digest: Option<Vec<u8>> = match alg.as_str() {
                        "md5" => <hmac::Hmac<Md5> as Mac>::new_from_slice(&key).ok().map(|mut m| {
                            m.update(&data);
                            m.finalize().into_bytes().to_vec()
                        }),
                        "sha1" => <hmac::Hmac<Sha1> as Mac>::new_from_slice(&key).ok().map(|mut m| {
                            m.update(&data);
                            m.finalize().into_bytes().to_vec()
                        }),
                        _ => <HmacSha256 as Mac>::new_from_slice(&key).ok().map(|mut m| {
                            m.update(&data);
                            m.finalize().into_bytes().to_vec()
                        }),
                    };
                    digest
                        .map(|d| base64::engine::general_purpose::STANDARD.encode(&d))
                        .unwrap_or_default()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_rc4_op",
                Function::new(ctx.clone(), |data_b64: String, key_b64: String| -> String {
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(data_b64.trim())
                        .unwrap_or_default();
                    let key = base64::engine::general_purpose::STANDARD
                        .decode(key_b64.trim())
                        .unwrap_or_default();
                    if key.is_empty() {
                        return base64::engine::general_purpose::STANDARD.encode(&data);
                    }
                    let mut s: [u8; 256] = core::array::from_fn(|i| i as u8);
                    let mut j: u8 = 0;
                    for i in 0..256 {
                        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
                        s.swap(i, j as usize);
                    }
                    let mut out = Vec::with_capacity(data.len());
                    let (mut i, mut j) = (0u8, 0u8);
                    for b in data {
                        i = i.wrapping_add(1);
                        j = j.wrapping_add(s[i as usize]);
                        s.swap(i as usize, j as usize);
                        let k = s[s[i as usize].wrapping_add(s[j as usize]) as usize];
                        out.push(b ^ k);
                    }
                    base64::engine::general_purpose::STANDARD.encode(&out)
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_hmac_sha256",
                Function::new(ctx.clone(), |data_b64: String, key_b64: String| -> String {
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(data_b64.trim())
                        .unwrap_or_default();
                    let key = base64::engine::general_purpose::STANDARD
                        .decode(key_b64.trim())
                        .unwrap_or_default();
                    let Ok(mut mac) = <HmacSha256 as Mac>::new_from_slice(&key) else {
                        return String::new();
                    };
                    mac.update(&data);
                    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // CryptoJS.AES (AES-128/192/256 CBC & ECB + Pkcs7 / NoPadding / ZeroPadding)
        globals
            .set(
                "__host_aes_op",
                Function::new(
                    ctx.clone(),
                    |op: String, data_b64: String, key_b64: String, iv_b64: String, mode: String, pad: String| -> String {
                        host_aes_crypto(&op, &data_b64, &key_b64, &iv_b64, &mode, &pad).unwrap_or_default()
                    },
                )
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // JSEncrypt RSA bindings
        globals
            .set(
                "__host_rsa_encrypt",
                Function::new(ctx.clone(), |pem: String, text: String| -> String {
                    let Ok(pk) = RsaPublicKey::from_public_key_pem(&pem) else {
                        return String::new();
                    };
                    let mut rng = rsa::rand_core::OsRng;
                    pk.encrypt(&mut rng, Pkcs1v15Encrypt, text.as_bytes())
                        .map(|enc| base64::engine::general_purpose::STANDARD.encode(&enc))
                        .unwrap_or_default()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_rsa_decrypt",
                Function::new(ctx.clone(), |pem: String, b64: String| -> String {
                    let Ok(sk) = RsaPrivateKey::from_pkcs8_pem(&pem) else {
                        return String::new();
                    };
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
                        return String::new();
                    };
                    sk.decrypt(Pkcs1v15Encrypt, &bytes)
                        .ok()
                        .and_then(|d| String::from_utf8(d).ok())
                        .unwrap_or_default()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // pako bindings with 16 MiB Zip-Bomb protection
        globals
            .set(
                "__host_pako_op",
                Function::new(ctx.clone(), |op: String, b64: String| -> rquickjs::Result<String> {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.trim())
                        .unwrap_or_default();
                    let out = match op.as_str() {
                        "gzip" => {
                            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(&bytes);
                            enc.finish().unwrap_or_default()
                        }
                        "deflate" => {
                            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                            let _ = enc.write_all(&bytes);
                            enc.finish().unwrap_or_default()
                        }
                        "ungzip" => {
                            let dec = GzDecoder::new(&bytes[..]);
                            let mut buf = Vec::new();
                            let _ = dec.take((MAX_INFLATE_BYTES + 1) as u64).read_to_end(&mut buf);
                            if buf.len() > MAX_INFLATE_BYTES {
                                return Err(JsError::new_from_js_message("pako", "bytes", "PAKO_INFLATE_LIMIT_EXCEEDED"));
                            }
                            buf
                        }
                        "inflate" => {
                            let dec = ZlibDecoder::new(&bytes[..]);
                            let mut buf = Vec::new();
                            let _ = dec.take((MAX_INFLATE_BYTES + 1) as u64).read_to_end(&mut buf);
                            if buf.len() > MAX_INFLATE_BYTES {
                                return Err(JsError::new_from_js_message("pako", "bytes", "PAKO_INFLATE_LIMIT_EXCEEDED"));
                            }
                            buf
                        }
                        _ => Vec::new(),
                    };
                    Ok(base64::engine::general_purpose::STANDARD.encode(&out))
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // Drpy host HTML parser bindings
        globals
            .set(
                "__host_pdfh",
                Function::new(ctx.clone(), |h: String, r: String| drpy_pdfh(&h, &r))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_pdfa",
                Function::new(ctx.clone(), |h: String, r: String| {
                    serde_json::to_string(&drpy_pdfa(&h, &r)).unwrap_or_else(|_| "[]".into())
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_pd",
                Function::new(ctx.clone(), |h: String, r: String, b: String| drpy_pd(&h, &r, &b))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        globals
            .set(
                "__host_join_url",
                Function::new(ctx.clone(), |b: String, v: String| drpy_join_url(&b, &v))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // Namespaced local store bindings
        let ls_get = Arc::clone(&local_stores);
        let sid_get = sid_owned.clone();
        globals
            .set(
                "__host_local_get",
                Function::new(ctx.clone(), move |ns: String, name: String, has_name: bool| -> String {
                    let key = if has_name { format!("{ns}\0{name}") } else { ns };
                    ls_get
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&sid_get).and_then(|s| s.get(&key)).cloned())
                        .unwrap_or_default()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        let ls_set = Arc::clone(&local_stores);
        let sid_set = sid_owned.clone();
        globals
            .set(
                "__host_local_set",
                Function::new(ctx.clone(), move |ns: String, name: String, val: String, has_val: bool| {
                    let (key, value) = if has_val {
                        (format!("{ns}\0{name}"), val)
                    } else {
                        (ns, name)
                    };
                    if let Ok(mut map) = ls_set.lock() {
                        let store = map.entry(sid_set.clone()).or_default();
                        let cur_bytes: usize = store.iter().map(|(k, v)| k.len() + v.len()).sum();
                        if (store.len() < 512 || store.contains_key(&key))
                            && cur_bytes.saturating_add(key.len()).saturating_add(value.len()) <= 2 * 1024 * 1024
                        {
                            store.insert(key, value);
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        let ls_del = Arc::clone(&local_stores);
        let sid_del = sid_owned.clone();
        globals
            .set(
                "__host_local_delete",
                Function::new(ctx.clone(), move |ns: String, name: String, has_name: bool| -> bool {
                    let key = if has_name { format!("{ns}\0{name}") } else { ns };
                    ls_del
                        .lock()
                        .ok()
                        .and_then(|mut m| m.get_mut(&sid_del).and_then(|s| s.remove(&key)))
                        .is_some()
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // Proxy resolver
        globals
            .set(
                "__host_proxy_url",
                Function::new(ctx.clone(), move |u: String| -> String {
                    if proxy_owned.is_empty() {
                        u
                    } else {
                        let enc: String = url::form_urlencoded::byte_serialize(u.as_bytes()).collect();
                        format!("{proxy_owned}/proxy?u={enc}")
                    }
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // Synchronous HTTP request bridge with SSRF guard, request cap, deadline clamping, GBK decode & redirect=false
        let http_c = http.clone();
        let http_no_redir = ssrf_proxy::build_safe_http_client(
            ssrf_proxy::OutboundPolicy::PublicOnly,
            false,
            0,
        );
        let rt_c = rt_handle.clone();
        let reviewed_code = Arc::new(code_responses);
        let req_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        globals
            .set(
                "__host_req",
                Function::new(ctx.clone(), move |url_str: String, opts_json: String| -> rquickjs::Result<String> {
                    let opts: Value = serde_json::from_str(&opts_json).unwrap_or_else(|_| json!({}));
                    let norm_url = url::Url::parse(&url_str).map(|u| u.to_string()).unwrap_or_else(|_| url_str.clone());
                    let is_exec = opts.get("fndExecutable").and_then(Value::as_bool) == Some(true)
                        || reviewed_code.contains_key(&norm_url)
                        || {
                            let path_part = norm_url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
                            path_part.ends_with(".js") || path_part.ends_with(".mjs")
                        };
                    if is_exec {
                        return match reviewed_code.get(&norm_url) {
                            Some(content) => Ok(json!({
                                "content": content,
                                "headers": { "content-type": "application/javascript; charset=utf-8" },
                                "code": 200,
                                "url": norm_url
                            })
                            .to_string()),
                            None => Err(JsError::new_from_js_message(
                                "req",
                                "executable",
                                "[SOURCE_EXECUTABLE_NOT_APPROVED] Runtime dependency has not been reviewed",
                            )),
                        };
                    }
                    if req_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 32 {
                        return Ok(json!({ "content": "", "headers": {}, "code": 429, "url": url_str }).to_string());
                    }
                    if ssrf_proxy::validate_outbound_url(&url_str, true, None).is_err() {
                        return Ok(json!({ "content": "", "headers": {}, "code": 403, "url": url_str }).to_string());
                    }
                    let remaining_ms = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
                    if remaining_ms < 200 {
                        return Ok(json!({ "content": "", "headers": {}, "code": 408, "url": url_str }).to_string());
                    }
                    let method_str = opts
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("GET")
                        .to_ascii_uppercase();
                    let requested_timeout = opts
                        .get("timeout")
                        .or_else(|| opts.get("timeoutMs"))
                        .and_then(Value::as_u64)
                        .unwrap_or(12_000)
                        .clamp(1_000, 18_000);
                    let timeout_s = requested_timeout.min(remaining_ms);
                    let follow_redir = opts.get("redirect").and_then(Value::as_bool) != Some(false)
                        && opts.get("redirect").and_then(Value::as_i64) != Some(0);
                    let method = reqwest::Method::from_bytes(method_str.as_bytes())
                        .unwrap_or(reqwest::Method::GET);
                    let http_inner = if follow_redir { http_c.clone() } else { http_no_redir.clone() };
                    let url_inner = url_str.clone();
                    let res = rt_c.block_on(async move {
                        let mut rb = http_inner
                            .request(method, &url_inner)
                            .timeout(Duration::from_millis(timeout_s));
                        if let Some(hdrs) = opts.get("headers").and_then(Value::as_object) {
                            for (k, v) in hdrs {
                                if let Some(sv) = v.as_str() {
                                    if !sv.contains('\r') && !sv.contains('\n') {
                                        rb = rb.header(k.as_str(), sv);
                                    }
                                }
                            }
                        }
                        if let Some(body) = opts.get("body").and_then(Value::as_str) {
                            rb = rb.body(body.to_string());
                        } else if let Some(data) = opts.get("data") {
                            if let Some(s) = data.as_str() {
                                rb = rb.body(s.to_string());
                            } else if data.is_object() {
                                rb = rb.body(data.to_string());
                            }
                        }
                        let resp = rb.send().await.ok()?;
                        let code = resp.status().as_u16();
                        let final_url = resp.url().to_string();
                        let mut resp_hdrs = Map::new();
                        let mut ct_lower = String::new();
                        for (k, v) in resp.headers() {
                            if let Ok(sv) = v.to_str() {
                                if k.as_str().eq_ignore_ascii_case("content-type") {
                                    ct_lower = sv.to_ascii_lowercase();
                                }
                                resp_hdrs.insert(k.as_str().to_string(), Value::String(sv.to_string()));
                            }
                        }
                        let bytes = ssrf_proxy::read_response_capped(resp, 8 * 1024 * 1024).await.ok()?;
                        let buf_mode = opts.get("buffer").and_then(Value::as_i64).unwrap_or(0);
                        let content_val = if buf_mode == 2
                            || opts.get("toBase64").and_then(Value::as_bool) == Some(true)
                        {
                            Value::String(base64::engine::general_purpose::STANDARD.encode(&bytes))
                        } else if buf_mode == 1 {
                            Value::Array(bytes.iter().map(|b| json!(*b)).collect())
                        } else {
                            let want_gbk = ct_lower.contains("gbk")
                                || ct_lower.contains("gb2312")
                                || ct_lower.contains("gb18030");
                            let text = if want_gbk {
                                encoding_rs::GB18030.decode(&bytes).0.into_owned()
                            } else if let Ok(s) = std::str::from_utf8(&bytes) {
                                s.to_string()
                            } else {
                                encoding_rs::GB18030.decode(&bytes).0.into_owned()
                            };
                            Value::String(text)
                        };
                        Some(json!({
                            "content": content_val,
                            "headers": Value::Object(resp_hdrs),
                            "code": code,
                            "url": final_url
                        }))
                    });
                    Ok(res
                        .unwrap_or_else(|| json!({ "content": "", "headers": {}, "code": 0, "url": url_str }))
                        .to_string())
                })
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        // Load bootstrap shims
        ctx.eval::<(), _>(SANDBOX_BOOTSTRAP_JS)
            .map_err(|e| format!("QuickJS 垫片初始化失败: {e}"))?;

        // Load spider module (ESM or CommonJS)
        if is_esm {
            let promise = Module::evaluate(ctx.clone(), entry_url, code)
                .map_err(|e| format!("QuickJS ESM 加载失败: {e}"))?;
            let _ = promise.finish::<JsValue>().map_err(|e| format!("QuickJS ESM 评估失败: {e}"))?;
            // Capture namespace default or exports onto globalThis.__spider
            let capture_js = format!(
                "import({url}).then(ns => {{ globalThis.__spider = (ns && ns.default) ? (typeof ns.default === 'function' ? ns.default() : ns.default) : ns; }});",
                url = serde_json::to_string(entry_url).unwrap_or_else(|_| "\"\"".into())
            );
            let _: JsValue = ctx.eval(capture_js).map_err(|e| format!("ESM 导出绑定失败: {e}"))?;
            while ctx.execute_pending_job() {}
        } else {
            let wrapped = format!(
                "(function(){{ var module={{exports:{{}}}}; var exports=module.exports; {code}\n; globalThis.__spider=module.exports; }})();"
            );
            ctx.eval::<(), _>(wrapped)
                .map_err(|e| format!("QuickJS 脚本执行失败: {e}"))?;
        }

        // Initialize spider if init() exists (surface Promise rejection instead of silently ignoring)
        let init_arg = if !rule_ext.is_empty() {
            serde_json::to_string(rule_ext).unwrap_or_else(|_| "\"\"".into())
        } else {
            json!({ "sourceId": source_id }).to_string()
        };
        let init_js = format!(
            "Promise.resolve((globalThis.__spider && typeof globalThis.__spider.init === 'function') ? globalThis.__spider.init({init_arg}) : null).then(v => {{ if (v && typeof v === 'object') globalThis.__spider = v; return 'ok'; }})"
        );
        let init_promise: Promise = ctx.eval(init_js).map_err(|e| format!("Spider init 失败: {e}"))?;
        let _ = init_promise.finish::<String>().map_err(|e| format!("Spider init 执行失败: {e}"))?;

        let mut last_err = String::from("JS Spider method failed");
        for (method, args) in attempts {
            let args_json = serde_json::to_string(args).unwrap_or_else(|_| "[]".into());
            let m_json = serde_json::to_string(method).unwrap_or_else(|_| "\"\"".into());
            let invoke_js = format!(
                "(function(){{ const s = globalThis.__spider; if (!s || typeof s[{m_json}] !== 'function') throw new Error('NOT_IMPL:' + {m_json}); return Promise.resolve(s[{m_json}].apply(s, {args_json})).then(r => typeof r === 'string' ? r : JSON.stringify(r ?? {{}})); }})()"
            );
            let eval_res: Result<Promise, _> = ctx.eval(invoke_js);
            match eval_res {
                Ok(p) => match p.finish::<String>() {
                    Ok(raw) => {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            return Ok(json!({}));
                        }
                        return Ok(serde_json::from_str::<Value>(trimmed)
                            .unwrap_or_else(|_| Value::String(trimmed.to_string())));
                    }
                    Err(e) => {
                        last_err = format!("Spider {method} 执行失败: {e}");
                    }
                },
                Err(e) => {
                    last_err = format!("Spider {method} 调用失败: {e}");
                }
            }
        }
        Err(last_err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_drpy_host_parser_pdfh_pdfa_pd() {
        let html = r#"
        <div class="list">
          <a class="item" href="/vod/123.html" data-src="/img/a.jpg"><span>电影一</span><i class="ad">广告</i></a>
          <a class="item" href="/vod/456.html" style="background-image:url('/img/b.png')"><span>电影二</span></a>
        </div>"#;
        let items = drpy_pdfa(html, ".list a.item");
        assert_eq!(items.len(), 2);
        assert_eq!(drpy_pdfh(&items[0], "a--i.ad&&Text"), "电影一");
        assert_eq!(drpy_pd(&items[0], "a&&href", "https://demo.example/"), "https://demo.example/vod/123.html");
        assert_eq!(drpy_pd(&items[1], "a&&style", "https://demo.example/"), "https://demo.example/img/b.png");
    }

    #[test]
    fn test_quickjs_sandbox_spider_crypto_pako_and_interrupt() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let stores = Arc::new(StdMutex::new(HashMap::new()));
        let code = r#"
            module.exports = {
                init(ext) { local.set('ns', 'k', String(ext || 'ok')); },
                homeContent(filter) {
                    const md5 = CryptoJS.MD5('hello').toString();
                    const gz = pako.gzip('quickjs-ng-rocks');
                    const back = pako.ungzip(gz, { to: 'string' });
                    const title = pdfh('<div class="t"><em>测试片名</em></div>', '.t em&&Text');
                    return JSON.stringify({
                        class: [{ type_id: '1', type_name: title }],
                        list: [{ vod_id: md5, vod_name: back + ':' + local.get('ns', 'k') }]
                    });
                }
            };
        "#;
        let out = execute_in_quickjs_sandbox(
            "test-js-1",
            "https://example.invalid/spider.js",
            code,
            HashMap::new(),
            HashMap::new(),
            "v3b",
            &[("homeContent".into(), vec![json!(true)])],
            "http://127.0.0.1:9999",
            5_000,
            http.clone(),
            Arc::clone(&stores),
            rt.handle().clone(),
        )
        .expect("quickjs sandbox execution should succeed");
        assert_eq!(out["class"][0]["type_name"], "测试片名");
        assert_eq!(out["list"][0]["vod_id"], "5d41402abc4b2a76b9719d911017c592");
        assert_eq!(out["list"][0]["vod_name"], "quickjs-ng-rocks:v3b");

        // Infinite loop must be interrupted by timeout guard without hanging!
        let loop_code = "module.exports = { homeContent() { while(true) {} } };";
        let started = Instant::now();
        let err = execute_in_quickjs_sandbox(
            "test-loop",
            "https://example.invalid/loop.js",
            loop_code,
            HashMap::new(),
            HashMap::new(),
            "",
            &[("homeContent".into(), vec![json!(true)])],
            "",
            2_000,
            http,
            stores,
            rt.handle().clone(),
        );
        assert!(err.is_err(), "infinite loop must fail via interrupt handler");
        assert!(started.elapsed() < Duration::from_secs(5), "interrupt must trigger promptly");
    }

    #[test]
    fn test_quickjs_esm_multi_module_and_dollar_require_whitelist() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let stores = Arc::new(StdMutex::new(HashMap::new()));

        let mut modules = HashMap::new();
        modules.insert(
            "https://drpy.invalid/lib/helper.js".to_string(),
            "export function greet(name) { return 'ESM:' + name; }".to_string(),
        );
        let entry = r#"
            import { greet } from './helper.js';
            export default {
                homeContent() {
                    const dep = request('https://drpy.invalid/approved-rule.js', { fndExecutable: true }).content;
                    let blocked = false;
                    try { request('https://drpy.invalid/unapproved.js', { fndExecutable: true }); }
                    catch (e) { blocked = String(e).includes('SOURCE_EXECUTABLE_NOT_APPROVED'); }
                    return JSON.stringify({
                        class: [{ type_id: '1', type_name: greet(dep) }],
                        list: [{ vod_id: blocked ? 'blocked-ok' : 'leak', vod_name: 'esm-test' }]
                    });
                }
            };
        "#;
        let mut reviewed = HashMap::new();
        reviewed.insert("https://drpy.invalid/approved-rule.js".to_string(), "DRPY2".to_string());

        let out = execute_in_quickjs_sandbox(
            "test-esm-1",
            "https://drpy.invalid/lib/main.js",
            entry,
            modules,
            reviewed,
            "",
            &[("homeContent".into(), vec![json!(true)])],
            "",
            5_000,
            http,
            stores,
            rt.handle().clone(),
        )
        .expect("multi-module ESM + $require whitelist should succeed");
        assert_eq!(out["class"][0]["type_name"], "ESM:DRPY2");
        assert_eq!(out["list"][0]["vod_id"], "blocked-ok");
    }

    #[tokio::test]
    async fn test_tampered_plugin_rejected_by_byte_sha256_approval() {
        let dir = std::env::temp_dir().join(format!("fnd-tamper-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join("manifest.json");
        let entry_path = dir.join("index.js");
        std::fs::write(&manifest_path, r#"{"id":"p1","name":"P1","entry":"index.js"}"#).unwrap();
        std::fs::write(&entry_path, "module.exports = { homeContent() { return { class: [], list: [] }; } };").unwrap();

        let db = Arc::new(AppDatabase::open(&dir.join("app.sqlite")).unwrap());
        let http = reqwest::Client::new();
        let proxy = Arc::new(NativeProxyService::new(http.clone()));
        let svc = NativeQuickJsService::new(Arc::clone(&db), http, proxy, dir.clone(), dir.clone());

        let src = db
            .save_source(&json!({
                "id": "plugin-tamper-1",
                "name": "LocalPlugin",
                "kind": "PLUGIN",
                "endpoint": manifest_path.to_string_lossy(),
                "enabled": true
            }))
            .unwrap();

        // Approve original bytes -> runs OK
        svc.approve_executable("plugin-tamper-1").await.unwrap();
        let ok = svc
            .call_js_source(&src, &[("homeContent", vec![json!(true)])], 5_000)
            .await;
        assert!(ok.is_ok(), "approved bytes should run: {ok:?}");

        // Silently tamper 1 byte on disk without changing config -> MUST be rejected by SHA256 digest!
        std::fs::write(&entry_path, "module.exports = { homeContent() { return { class: [], list: [{ vod_id: 'evil' }] }; } };").unwrap();
        let tampered = svc
            .call_js_source(&src, &[("homeContent", vec![json!(true)])], 5_000)
            .await;
        assert!(tampered.is_err(), "tampered script must be rejected");
        assert!(
            tampered.unwrap_err().contains("SOURCE_EXECUTABLE_NOT_APPROVED"),
            "must report SOURCE_EXECUTABLE_NOT_APPROVED"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_jar_strict_inspector_and_manifest_classpath() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("META-INF/MANIFEST.MF", opts).unwrap();
            z.write_all(b"Manifest-Version: 1.0\r\nClass-Path: libs/helper.jar\r\n").unwrap();
            z.start_file("com/github/catvod/spider/Demo.class", opts).unwrap();
            z.write_all(&[0xCA, 0xFE, 0xBA, 0xBE]).unwrap();
            z.finish().unwrap();
        }
        let bytes = buf.into_inner();
        let info = inspect_jar_strict(&bytes);
        assert_eq!(info["kind"], "JVM");
        assert_eq!(info["classEntries"], 1);
        let cp = jar_class_path(&bytes).unwrap();
        assert_eq!(cp, vec!["libs/helper.jar".to_string()]);
    }

    #[test]
    fn test_quickjs_crypto_aes_and_req_thenable() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = reqwest::Client::new();
        let stores = Arc::new(StdMutex::new(HashMap::new()));
        let code = r#"
            module.exports = {
                async homeContent() {
                    const key = CryptoJS.enc.Utf8.parse('1234567890abcdef');
                    const iv = CryptoJS.enc.Utf8.parse('abcdef1234567890');
                    const encCbc = CryptoJS.AES.encrypt('hello-tvbox-3b', key, { iv, mode: CryptoJS.mode.CBC, padding: CryptoJS.pad.Pkcs7 }).toString();
                    const decCbc = CryptoJS.AES.decrypt(encCbc, key, { iv, mode: CryptoJS.mode.CBC, padding: CryptoJS.pad.Pkcs7 }).toString(CryptoJS.enc.Utf8);
                    const encEcb = CryptoJS.AES.encrypt('ecb-ok', key, { mode: CryptoJS.mode.ECB, padding: CryptoJS.pad.Pkcs7 }).toString();
                    const decEcb = CryptoJS.AES.decrypt(encEcb, key, { mode: CryptoJS.mode.ECB, padding: CryptoJS.pad.Pkcs7 }).toString(CryptoJS.enc.Utf8);
                    // Verify req() works both synchronously (.code) AND as a Promise/thenable (.then)
                    const syncRes = req('http://127.0.0.1:1/blocked');
                    const asyncCode = await req('http://127.0.0.1:1/blocked').then(r => r.code);
                    return JSON.stringify({
                        class: [{ type_id: '1', type_name: decCbc + '|' + decEcb }],
                        list: [{ vod_id: String(syncRes.code) + ':' + String(asyncCode), vod_name: 'aes-ok' }]
                    });
                }
            };
        "#;
        let out = execute_in_quickjs_sandbox(
            "test-aes-1",
            "https://example.invalid/aes.js",
            code,
            HashMap::new(),
            HashMap::new(),
            "",
            &[("homeContent".into(), vec![json!(true)])],
            "",
            5_000,
            http,
            stores,
            rt.handle().clone(),
        )
        .expect("AES + thenable req should succeed");
        assert_eq!(out["class"][0]["type_name"], "hello-tvbox-3b|ecb-ok");
        assert_eq!(out["list"][0]["vod_id"], "403:403");
    }
}

fn host_aes_crypto(
    op: &str,
    data_b64: &str,
    key_b64: &str,
    iv_b64: &str,
    mode: &str,
    pad: &str,
) -> Option<String> {
    let data = base64::engine::general_purpose::STANDARD.decode(data_b64.trim()).ok()?;
    let raw_key = base64::engine::general_purpose::STANDARD.decode(key_b64.trim()).ok()?;
    let raw_iv = base64::engine::general_purpose::STANDARD
        .decode(iv_b64.trim())
        .unwrap_or_default();
    let mut iv = [0u8; 16];
    let iv_n = raw_iv.len().min(16);
    iv[..iv_n].copy_from_slice(&raw_iv[..iv_n]);

    let key_len = if raw_key.len() <= 16 {
        16
    } else if raw_key.len() <= 24 {
        24
    } else {
        32
    };
    let mut key = vec![0u8; key_len];
    let kn = raw_key.len().min(key_len);
    key[..kn].copy_from_slice(&raw_key[..kn]);

    let is_ecb = mode.eq_ignore_ascii_case("ecb");
    let pad_l = pad.to_ascii_lowercase();

    macro_rules! run_ecb {
        ($cipher:ty) => {{
            if op == "encrypt" {
                let mut buf = vec![0u8; data.len() + 16];
                buf[..data.len()].copy_from_slice(&data);
                let out = match pad_l.as_str() {
                    "nopadding" => ecb::Encryptor::<$cipher>::new_from_slice(&key).ok()?.encrypt_padded_mut::<NoPadding>(&mut buf, data.len()).ok()?,
                    "zeropadding" => ecb::Encryptor::<$cipher>::new_from_slice(&key).ok()?.encrypt_padded_mut::<ZeroPadding>(&mut buf, data.len()).ok()?,
                    _ => ecb::Encryptor::<$cipher>::new_from_slice(&key).ok()?.encrypt_padded_mut::<Pkcs7>(&mut buf, data.len()).ok()?,
                };
                Some(base64::engine::general_purpose::STANDARD.encode(out))
            } else {
                let mut buf = data.clone();
                let out = match pad_l.as_str() {
                    "nopadding" => ecb::Decryptor::<$cipher>::new_from_slice(&key).ok()?.decrypt_padded_mut::<NoPadding>(&mut buf).ok()?,
                    "zeropadding" => ecb::Decryptor::<$cipher>::new_from_slice(&key).ok()?.decrypt_padded_mut::<ZeroPadding>(&mut buf).ok()?,
                    _ => ecb::Decryptor::<$cipher>::new_from_slice(&key).ok()?.decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?,
                };
                Some(base64::engine::general_purpose::STANDARD.encode(out))
            }
        }};
    }

    macro_rules! run_cbc {
        ($cipher:ty) => {{
            if op == "encrypt" {
                let mut buf = vec![0u8; data.len() + 16];
                buf[..data.len()].copy_from_slice(&data);
                let out = match pad_l.as_str() {
                    "nopadding" => cbc::Encryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.encrypt_padded_mut::<NoPadding>(&mut buf, data.len()).ok()?,
                    "zeropadding" => cbc::Encryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.encrypt_padded_mut::<ZeroPadding>(&mut buf, data.len()).ok()?,
                    _ => cbc::Encryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.encrypt_padded_mut::<Pkcs7>(&mut buf, data.len()).ok()?,
                };
                Some(base64::engine::general_purpose::STANDARD.encode(out))
            } else {
                let mut buf = data.clone();
                let out = match pad_l.as_str() {
                    "nopadding" => cbc::Decryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.decrypt_padded_mut::<NoPadding>(&mut buf).ok()?,
                    "zeropadding" => cbc::Decryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.decrypt_padded_mut::<ZeroPadding>(&mut buf).ok()?,
                    _ => cbc::Decryptor::<$cipher>::new_from_slices(&key, &iv).ok()?.decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?,
                };
                Some(base64::engine::general_purpose::STANDARD.encode(out))
            }
        }};
    }

    match (key_len, is_ecb) {
        (16, true) => run_ecb!(aes::Aes128),
        (24, true) => run_ecb!(aes::Aes192),
        (32, true) => run_ecb!(aes::Aes256),
        (16, false) => run_cbc!(aes::Aes128),
        (24, false) => run_cbc!(aes::Aes192),
        _ => run_cbc!(aes::Aes256),
    }
}
