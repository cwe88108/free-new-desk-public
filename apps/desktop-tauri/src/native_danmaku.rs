use crate::db::{extract_episode_number, normalize_media_title};
use crate::ssrf_proxy::{build_safe_http_client, read_response_capped, validate_outbound_url, OutboundPolicy};
use flate2::read::{GzDecoder, ZlibDecoder};
use lru::LruCache;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};

const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_DANMAKU_ITEMS: usize = 8_000;
const MAX_DANMAKU_DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOCAL_DANMAKU_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CACHED_ASS_FILES: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanmakuItem {
    pub time_ms: i64,
    pub text: String,
    pub mode: u8,
    pub color_rgb: u32,
}

impl DanmakuItem {
    pub fn is_special(&self) -> bool {
        self.mode == 4 || self.mode == 5 || (self.color_rgb != 0xFFFFFF && self.color_rgb != 0)
    }
}

#[derive(Debug, Clone)]
pub struct PlacedDanmaku {
    pub item: DanmakuItem,
    pub lane: usize,
    pub width_px: f64,
    pub start_ms: i64,
    pub end_ms: i64,
}

struct CachedDanmakuSet {
    label: String,
    source: String,
    items: Vec<DanmakuItem>,
}

pub struct NativeDanmakuService {
    public_http: reqwest::Client,
    cache_dir: PathBuf,
    sets: Arc<Mutex<LruCache<String, Arc<CachedDanmakuSet>>>>,
}

fn sha256_short(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(20);
    for b in &digest[..10] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn is_emoji_token_char(c: char) -> bool {
    ('\u{4e00}'..='\u{9fa5}').contains(&c)
        || c.is_ascii_alphanumeric()
        || c == '_'
}

/// Strips `[捂脸]` / `[狗头]` style text emoticons and collapses whitespace in a single O(N) pass.
pub fn clean_danmaku_text(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = raw.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut last_was_space = true;
    while i < len {
        let c = chars[i];
        if c == '[' {
            let mut j = i + 1;
            let mut count = 0usize;
            while j < len && count < 6 && is_emoji_token_char(chars[j]) {
                j += 1;
                count += 1;
            }
            if (1..=6).contains(&count) && j < len && chars[j] == ']' {
                i = j + 1;
                continue;
            }
        }
        if c.is_whitespace() || c.is_control() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(c);
            last_was_space = false;
        }
        i += 1;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let named = s
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    if !named.contains("&#") {
        return named;
    }
    static NUM_ENTITY_RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = NUM_ENTITY_RE.get_or_init(|| {
        regex::Regex::new(r"&#(?:x([0-9a-fA-F]{1,6})|([0-9]{1,7}));").expect("entity regex")
    });
    re.replace_all(&named, |caps: &regex::Captures<'_>| {
        let cp = if let Some(hex) = caps.get(1) {
            u32::from_str_radix(hex.as_str(), 16).ok()
        } else if let Some(dec) = caps.get(2) {
            dec.as_str().parse::<u32>().ok()
        } else {
            None
        };
        cp.and_then(char::from_u32)
            .filter(|&ch| ch >= '\u{20}' && !ch.is_control())
            .map(|ch| ch.to_string())
            .unwrap_or_default()
    })
    .into_owned()
}

fn take_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn downsample_evenly(items: Vec<DanmakuItem>, limit: usize) -> Vec<DanmakuItem> {
    if limit == 0 || items.len() <= limit {
        return items;
    }
    let mut out = Vec::with_capacity(limit);
    let step = items.len() as f64 / limit as f64;
    for i in 0..limit {
        let idx = ((i as f64) * step).floor() as usize;
        out.push(items[idx.min(items.len() - 1)].clone());
    }
    out
}

fn find_ascii_ci(haystack: &str, needle_lower: &str, from: usize) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || from + nb.len() > hb.len() {
        return None;
    }
    for pos in from..=(hb.len() - nb.len()) {
        if hb[pos..pos + nb.len()]
            .iter()
            .zip(nb.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return Some(pos);
        }
    }
    None
}

fn extract_simple_tag<'a>(s: &'a str, from: usize, limit: usize, open_lower: &str, close_lower: &str) -> Option<&'a str> {
    let slice = &s[..limit.min(s.len())];
    let open = find_ascii_ci(slice, open_lower, from)?;
    let body_start = open + open_lower.len();
    let close = find_ascii_ci(slice, close_lower, body_start)?;
    Some(&slice[body_start..close])
}

/// Non-backtracking single-pass Bilibili / DandanPlay XML parser (`<d p="sec,mode,size,color,...">text</d>`).
pub fn parse_bilibili_xml(xml: &str) -> Vec<DanmakuItem> {
    let mut out = Vec::with_capacity(256);
    let bytes = xml.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    while pos < len && out.len() < MAX_DANMAKU_ITEMS {
        let Some(rel_lt) = xml[pos..].find('<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        if tag_start + 4 >= len {
            break;
        }
        let b1 = bytes[tag_start + 1];
        let b2 = bytes[tag_start + 2];
        if (b1 != b'd' && b1 != b'D') || !b2.is_ascii_whitespace() {
            pos = tag_start + 1;
            continue;
        }
        let Some(rel_gt) = xml[tag_start + 3..].find('>') else {
            break;
        };
        let tag_end = tag_start + 3 + rel_gt;
        let Some(close_start) = find_ascii_ci(xml, "</d>", tag_end + 1) else {
            break;
        };
        pos = close_start + 4;

        let attrs = &xml[tag_start + 2..tag_end];
        let p_val = find_ascii_ci(attrs, "p=", 0).and_then(|p_idx| {
            let rest = attrs[p_idx + 2..].trim_start();
            let quote = rest.as_bytes().first().copied()?;
            if quote != b'"' && quote != b'\'' {
                return None;
            }
            let inner = &rest[1..];
            let end_q = inner.find(quote as char)?;
            Some(&inner[..end_q])
        });
        let Some(p_str) = p_val else {
            continue;
        };
        let mut parts = p_str.split(',');
        let Ok(sec) = parts.next().unwrap_or("").trim().parse::<f64>() else {
            continue;
        };
        if !sec.is_finite() || sec < 0.0 {
            continue;
        }
        let mode = parts
            .next()
            .and_then(|s| s.trim().parse::<u8>().ok())
            .unwrap_or(1);
        let _size = parts.next();
        let color = parts
            .next()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|c| c & 0xFFFFFF)
            .unwrap_or(0xFFFFFF);

        let raw_body = &xml[tag_end + 1..close_start];
        let decoded = decode_xml_entities(raw_body);
        let text = clean_danmaku_text(&decoded);
        if !text.is_empty() {
            out.push(DanmakuItem {
                time_ms: (sec * 1000.0).round() as i64,
                text: take_chars(&text, 80),
                mode,
                color_rgb: color,
            });
        }
    }
    out.sort_by_key(|i| i.time_ms);
    out
}

/// Non-backtracking iQIYI `<bulletInfo>` XML parser.
pub fn parse_iqiyi_xml(xml: &str, max_per_segment: usize) -> Vec<DanmakuItem> {
    let mut raw = Vec::with_capacity(256);
    let mut pos = 0usize;
    while pos < xml.len() {
        let Some(start) = find_ascii_ci(xml, "<bulletinfo>", pos) else {
            break;
        };
        let block_start = start + 12;
        let Some(end) = find_ascii_ci(xml, "</bulletinfo>", block_start) else {
            break;
        };
        pos = end + 13;

        let Some(content_raw) = extract_simple_tag(xml, block_start, end, "<content>", "</content>") else {
            continue;
        };
        let text = clean_danmaku_text(&decode_xml_entities(content_raw));
        if text.is_empty() {
            continue;
        }
        let Some(sec) = extract_simple_tag(xml, block_start, end, "<showtime>", "</showtime>")
            .and_then(|s| s.trim().parse::<f64>().ok())
        else {
            continue;
        };
        if !sec.is_finite() || sec < 0.0 {
            continue;
        }
        let color = extract_simple_tag(xml, block_start, end, "<color>", "</color>")
            .map(str::trim)
            .filter(|s| s.len() == 6)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(|c| c & 0xFFFFFF)
            .unwrap_or(0xFFFFFF);
        let pos_val = extract_simple_tag(xml, block_start, end, "<position>", "</position>")
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let mode = match pos_val {
            1 => 5,
            2 => 4,
            _ => 1,
        };
        raw.push(DanmakuItem {
            time_ms: (sec * 1000.0).round() as i64,
            text: take_chars(&text, 80),
            mode,
            color_rgb: color,
        });
    }
    raw.sort_by_key(|i| i.time_ms);
    downsample_evenly(raw, max_per_segment)
}

/// Tencent Video `barrage_list` JSON segment parser.
pub fn parse_tencent_segment_json(json_text: &str, max_per_segment: usize) -> Vec<DanmakuItem> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else {
        return Vec::new();
    };
    let Some(list) = root.get("barrage_list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut raw = Vec::with_capacity(list.len().min(256));
    for obj in list {
        let content = obj.get("content").and_then(Value::as_str).unwrap_or("");
        let text = clean_danmaku_text(content);
        if text.is_empty() {
            continue;
        }
        let time_ms = obj
            .get("time_offset")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
            .unwrap_or(-1);
        if time_ms < 0 {
            continue;
        }
        let mut color = 0xFFFFFFu32;
        let mut mode = 1u8;
        if let Some(style_str) = obj.get("content_style").and_then(Value::as_str).map(str::trim) {
            if style_str.starts_with('{') {
                if let Ok(style) = serde_json::from_str::<Value>(style_str) {
                    if let Some(hex) = style.get("color").and_then(Value::as_str).map(|s| s.trim().trim_start_matches('#')) {
                        if hex.len() == 6 {
                            if let Ok(c) = u32::from_str_radix(hex, 16) {
                                color = c & 0xFFFFFF;
                            }
                        }
                    }
                    let pos = style.get("position").and_then(Value::as_i64).unwrap_or(0);
                    if pos == 2 {
                        mode = 5;
                    } else if pos == 3 {
                        mode = 4;
                    }
                }
            }
        }
        raw.push(DanmakuItem {
            time_ms,
            text: take_chars(&text, 80),
            mode,
            color_rgb: color,
        });
    }
    raw.sort_by_key(|i| i.time_ms);
    downsample_evenly(raw, max_per_segment)
}

pub fn parse_community_json(json_text: &str) -> Vec<DanmakuItem> {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(256);
    if let Some(comments) = root.get("comments").and_then(Value::as_array) {
        for obj in comments.iter().take(MAX_DANMAKU_ITEMS) {
            let p_str = obj.get("p").and_then(Value::as_str).unwrap_or("");
            let mut parts = p_str.split(',');
            let Ok(sec) = parts.next().unwrap_or("").trim().parse::<f64>() else {
                continue;
            };
            if !sec.is_finite() || sec < 0.0 {
                continue;
            }
            let mode = parts.next().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(1);
            let color = parts
                .next()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map(|c| c & 0xFFFFFF)
                .unwrap_or(0xFFFFFF);
            let text = clean_danmaku_text(obj.get("m").and_then(Value::as_str).unwrap_or(""));
            if !text.is_empty() {
                out.push(DanmakuItem {
                    time_ms: (sec * 1000.0).round() as i64,
                    text: take_chars(&text, 80),
                    mode,
                    color_rgb: color,
                });
            }
        }
    }
    if out.is_empty() {
        let arr_opt = root
            .get("danmuku")
            .or_else(|| root.get("data"))
            .and_then(Value::as_array);
        if let Some(arr) = arr_opt {
            for entry in arr.iter().take(MAX_DANMAKU_ITEMS) {
                let Some(cols) = entry.as_array() else {
                    continue;
                };
                let sec = cols
                    .first()
                    .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                    .unwrap_or(-1.0);
                let text_raw = cols
                    .get(4)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| cols.get(1).and_then(Value::as_str))
                    .unwrap_or("");
                let text = clean_danmaku_text(text_raw);
                if sec >= 0.0 && sec.is_finite() && !text.is_empty() {
                    let color = cols
                        .get(2)
                        .and_then(Value::as_str)
                        .map(|s| s.trim().trim_start_matches('#'))
                        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                        .map(|c| c & 0xFFFFFF)
                        .unwrap_or(0xFFFFFF);
                    out.push(DanmakuItem {
                        time_ms: (sec * 1000.0).round() as i64,
                        text: take_chars(&text, 80),
                        mode: 1,
                        color_rgb: color,
                    });
                }
            }
        }
    }
    out.sort_by_key(|i| i.time_ms);
    out
}

pub fn parse_auto(raw: &str) -> Vec<DanmakuItem> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('<') {
        if find_ascii_ci(trimmed, "<bulletinfo>", 0).is_some() {
            parse_iqiyi_xml(trimmed, MAX_DANMAKU_ITEMS)
        } else {
            parse_bilibili_xml(trimmed)
        }
    } else if trimmed.contains("\"barrage_list\"") {
        parse_tencent_segment_json(trimmed, MAX_DANMAKU_ITEMS)
    } else {
        parse_community_json(trimmed)
    }
}

fn estimate_text_width_px(text: &str, font_size: f64) -> f64 {
    let mut width = 0.0;
    for ch in text.chars() {
        if ch.is_ascii() {
            width += font_size * 0.58;
        } else {
            width += font_size * 1.02;
        }
    }
    (width + font_size * 1.2).max(64.0)
}

/// Deterministic O(N) non-overlapping physical lane layout for scrolling danmaku.
pub fn layout_scrolling_lanes(
    items: &[DanmakuItem],
    max_lanes: usize,
    play_width: f64,
    font_size: f64,
    scroll_window_ms: i64,
    filter_special: bool,
    offset_ms: i64,
) -> Vec<PlacedDanmaku> {
    if items.is_empty() || max_lanes == 0 || play_width <= 0.0 || scroll_window_ms <= 0 {
        return Vec::new();
    }
    let mut lane_tail_clear_ms = vec![i64::MIN / 4; max_lanes];
    let mut lane_exit_ms = vec![i64::MIN / 4; max_lanes];
    let gap_px = font_size * 2.4;
    let mut out = Vec::with_capacity(items.len().min(MAX_DANMAKU_ITEMS));

    for item in items {
        if filter_special && item.is_special() {
            continue;
        }
        // Handle scrolling items (mode 1 or fallback) here; fixed top/bottom handled separately
        if item.mode == 4 || item.mode == 5 {
            continue;
        }
        let start_ms = item.time_ms.saturating_add(offset_ms);
        if start_ms < 0 {
            continue;
        }
        let width_px = estimate_text_width_px(&item.text, font_size);
        let total_dist = play_width + width_px;
        let speed_px_per_ms = total_dist / (scroll_window_ms as f64);
        let head_reach_left_ms = start_ms + (play_width / speed_px_per_ms).round() as i64;

        let mut chosen: Option<usize> = None;
        for lane in 0..max_lanes {
            if start_ms >= lane_tail_clear_ms[lane] && head_reach_left_ms >= lane_exit_ms[lane] {
                chosen = Some(lane);
                break;
            }
        }
        let Some(lane) = chosen else {
            continue;
        };
        lane_tail_clear_ms[lane] = start_ms + ((width_px + gap_px) / speed_px_per_ms).round() as i64;
        lane_exit_ms[lane] = start_ms + scroll_window_ms;
        out.push(PlacedDanmaku {
            item: item.clone(),
            lane,
            width_px,
            start_ms,
            end_ms: start_ms + scroll_window_ms,
        });
    }
    out
}

fn format_ass_time(ms: i64) -> String {
    let clamped = ms.max(0);
    let cs = (clamped / 10) % 100;
    let total_sec = clamped / 1000;
    let s = total_sec % 60;
    let m = (total_sec / 60) % 60;
    let h = total_sec / 3600;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

fn escape_ass_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push('＼'),
            '{' => out.push('｛'),
            '}' => out.push('｝'),
            '\r' | '\n' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

fn rgb_to_ass_bgr(rgb: u32) -> String {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    format!("{b:02X}{g:02X}{r:02X}")
}

/// Compiles sorted danmaku items into a standards-compliant 1920x1080 ASS script for libmpv `libass`.
pub fn compile_danmaku_ass(
    items: &[DanmakuItem],
    area: &str,
    alpha_percent: i64,
    font_size: i64,
    speed_percent: i64,
    filter_special: bool,
    offset_ms: i64,
) -> (String, usize) {
    let play_w = 1920.0;
    let play_h = 1080.0;
    let fsize = font_size.clamp(22, 58) as f64;
    let alpha_pct = alpha_percent.clamp(30, 100);
    let ass_alpha = (255 - (alpha_pct * 255 / 100)).clamp(0, 220);
    let border_alpha = (255 - ((alpha_pct * 225) / 100)).clamp(0, 235);
    let speed_pct = speed_percent.clamp(60, 180);
    let scroll_window_ms = ((11_000 * 100) / speed_pct).clamp(5_500, 18_000);

    let area_frac = match area.to_ascii_uppercase().as_str() {
        "TOP_HALF" => 0.50,
        "FULL" => 0.80,
        _ => 0.26,
    };
    let lane_h = (fsize * 1.48).max(38.0);
    let max_lanes = ((play_h * area_frac) / lane_h).floor().clamp(2.0, 16.0) as usize;
    let outline_w = (fsize * 0.065).clamp(1.6, 3.2);

    let mut ass = String::with_capacity(items.len().saturating_mul(96) + 1024);
    ass.push_str("[Script Info]\n");
    ass.push_str("Title: Free New Desk Native Danmaku\n");
    ass.push_str("ScriptType: v4.00+\n");
    ass.push_str("WrapStyle: 2\n");
    ass.push_str("ScaledBorderAndShadow: yes\n");
    ass.push_str("PlayResX: 1920\n");
    ass.push_str("PlayResY: 1080\n\n");

    ass.push_str("[V4+ Styles]\n");
    ass.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    use std::fmt::Write;
    let _ = writeln!(
        &mut ass,
        "Style: Scroll,Microsoft YaHei UI,{},&H{:02X}F5FCFF,&H00FFFFFF,&H{:02X}000000,&H99000000,-1,0,0,0,100,100,0,0,1,{:.1},0.6,7,0,0,0,1",
        fsize.round() as i64,
        ass_alpha,
        border_alpha,
        outline_w
    );
    let _ = writeln!(
        &mut ass,
        "Style: Fixed,Microsoft YaHei UI,{},&H{:02X}F5FCFF,&H00FFFFFF,&H{:02X}000000,&H99000000,-1,0,0,0,100,100,0,0,1,{:.1},0.6,8,0,0,0,1",
        fsize.round() as i64,
        ass_alpha,
        border_alpha,
        outline_w
    );
    ass.push_str("\n[Events]\n");
    ass.push_str("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");

    let placed_scroll = layout_scrolling_lanes(
        items,
        max_lanes,
        play_w,
        fsize,
        scroll_window_ms,
        filter_special,
        offset_ms,
    );
    let mut rendered_count = 0usize;

    for p in &placed_scroll {
        let y = (18.0 + (p.lane as f64) * lane_h).round() as i64;
        let end_x = -(p.width_px.round() as i64) - 24;
        let color_rgb = if p.item.color_rgb == 0 || p.item.color_rgb == 0xFFFFFF {
            0xFFFCF5
        } else {
            p.item.color_rgb
        };
        let escaped = escape_ass_text(&p.item.text);
        let _ = writeln!(
            &mut ass,
            "Dialogue: 0,{},{},Scroll,,0,0,0,,{{\\an7\\move(1924,{},{},{})\\1c&H{}&}}{}",
            format_ass_time(p.start_ms),
            format_ass_time(p.end_ms),
            y,
            end_x,
            y,
            rgb_to_ass_bgr(color_rgb),
            escaped
        );
        rendered_count += 1;
    }

    // Fixed top (mode 5) & bottom (mode 4) when special danmaku are allowed
    if !filter_special {
        let fixed_lanes = max_lanes.min(6);
        let mut top_end_ms = vec![i64::MIN / 4; fixed_lanes];
        let mut bot_end_ms = vec![i64::MIN / 4; fixed_lanes];
        let fixed_dur = 4_000i64;
        for item in items {
            if item.mode != 4 && item.mode != 5 {
                continue;
            }
            let start_ms = item.time_ms.saturating_add(offset_ms);
            if start_ms < 0 {
                continue;
            }
            let end_ms = start_ms + fixed_dur;
            let color_rgb = if item.color_rgb == 0 || item.color_rgb == 0xFFFFFF {
                0xFFFCF5
            } else {
                item.color_rgb
            };
            let escaped = escape_ass_text(&item.text);
            if item.mode == 5 {
                if let Some((lane, slot)) = top_end_ms.iter_mut().enumerate().find(|(_, t)| start_ms >= **t) {
                    *slot = end_ms;
                    let y = (22.0 + (lane as f64) * lane_h).round() as i64;
                    let _ = writeln!(
                        &mut ass,
                        "Dialogue: 1,{},{},Fixed,,0,0,0,,{{\\an8\\pos(960,{})\\1c&H{}&}}{}",
                        format_ass_time(start_ms),
                        format_ass_time(end_ms),
                        y,
                        rgb_to_ass_bgr(color_rgb),
                        escaped
                    );
                    rendered_count += 1;
                }
            } else if let Some((lane, slot)) = bot_end_ms.iter_mut().enumerate().find(|(_, t)| start_ms >= **t) {
                *slot = end_ms;
                // Keep above main subtitle zone (y <= 880)
                let y = (860.0 - (lane as f64) * lane_h).max(160.0).round() as i64;
                let _ = writeln!(
                    &mut ass,
                    "Dialogue: 1,{},{},Fixed,,0,0,0,,{{\\an2\\pos(960,{})\\1c&H{}&}}{}",
                    format_ass_time(start_ms),
                    format_ass_time(end_ms),
                    y,
                    rgb_to_ass_bgr(color_rgb),
                    escaped
                );
                rendered_count += 1;
            }
        }
    }

    (ass, rendered_count)
}

fn title_matches(candidate_raw: &str, target_norm: &str) -> bool {
    static TAG_RE: OnceLock<regex::Regex> = OnceLock::new();
    let tag_re = TAG_RE.get_or_init(|| regex::Regex::new(r"<[^>]+>").expect("tag regex"));
    let clean = tag_re.replace_all(candidate_raw, "").trim().to_string();
    let norm = normalize_media_title(&clean);
    if norm.is_empty() || target_norm.is_empty() {
        return false;
    }
    if norm.eq_ignore_ascii_case(target_norm) {
        return true;
    }
    if clean.chars().count() > target_norm.chars().count() + 8 {
        return false;
    }
    let nl = norm.to_lowercase();
    let tl = target_norm.to_lowercase();
    nl.starts_with(&tl) || tl.starts_with(&nl)
}

fn inflate_zlib_or_gzip_bounded(raw: &[u8]) -> Option<String> {
    if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        let mut dec = GzDecoder::new(Cursor::new(raw));
        let mut out = Vec::new();
        dec.by_ref()
            .take((MAX_DANMAKU_DOWNLOAD_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .ok()?;
        if out.len() <= MAX_DANMAKU_DOWNLOAD_BYTES {
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
        return None;
    }
    let mut dec = ZlibDecoder::new(Cursor::new(raw));
    let mut out = Vec::new();
    if dec
        .by_ref()
        .take((MAX_DANMAKU_DOWNLOAD_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .is_ok()
        && !out.is_empty()
        && out.len() <= MAX_DANMAKU_DOWNLOAD_BYTES
    {
        return Some(String::from_utf8_lossy(&out).into_owned());
    }
    None
}

impl NativeDanmakuService {
    pub fn new(user_data_dir: PathBuf) -> Self {
        let public_http = build_safe_http_client(OutboundPolicy::PublicOnly, false, 4);
        Self {
            public_http,
            cache_dir: user_data_dir.join("cache").join("danmaku"),
            sets: Arc::new(Mutex::new(LruCache::new(
                NonZeroUsize::new(12).expect("danmaku lru cap"),
            ))),
        }
    }

    async fn http_get_bytes(&self, url: &str, max_bytes: usize) -> Option<Vec<u8>> {
        if validate_outbound_url(url, true, None).is_err() {
            return None;
        }
        let resp = self
            .public_http
            .get(url)
            .header("User-Agent", DESKTOP_UA)
            .header("Accept", "*/*")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        read_response_capped(resp, max_bytes).await.ok()
    }

    async fn http_get_text(&self, url: &str, max_bytes: usize) -> Option<String> {
        let bytes = self.http_get_bytes(url, max_bytes).await?;
        if bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B {
            return inflate_zlib_or_gzip_bounded(&bytes);
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn search_iqiyi(
        &self,
        title: &str,
        ep_num: Option<u32>,
        duration_ms: i64,
    ) -> Option<(Vec<DanmakuItem>, String)> {
        let encoded: String = url::form_urlencoded::byte_serialize(title.as_bytes()).collect();
        let search_url = format!(
            "https://mesh.if.iqiyi.com/portal/lw/search/homePageV3?key={encoded}&pageNum=1&pageSize=8"
        );
        let body = self.http_get_text(&search_url, 1024 * 1024).await?;
        let root: Value = serde_json::from_str(&body).ok()?;
        let templates = root.get("data")?.get("templates")?.as_array()?;

        let mut tvid = String::new();
        let mut matched_label = title.to_string();
        for tpl in templates {
            let Some(album) = tpl.get("albumInfo") else {
                continue;
            };
            let album_title = album.get("title").and_then(Value::as_str).unwrap_or("").trim();
            if !title_matches(album_title, title) {
                continue;
            }
            if let Some(videos) = album.get("videos").and_then(Value::as_array).filter(|v| !v.is_empty()) {
                let chosen = if let Some(ep) = ep_num {
                    videos
                        .iter()
                        .find(|v| {
                            v.get("number").and_then(Value::as_u64) == Some(ep as u64)
                                || v.get("title")
                                    .and_then(Value::as_str)
                                    .and_then(extract_episode_number)
                                    == Some(ep)
                        })
                        .or_else(|| videos.get((ep as usize).saturating_sub(1).min(videos.len() - 1)))
                } else {
                    videos.first()
                };
                if let Some(ch) = chosen {
                    let id_str = ch
                        .get("qipuId")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
                        })
                        .unwrap_or_default();
                    if id_str.len() >= 6 {
                        tvid = id_str;
                        let ep_t = ch.get("title").and_then(Value::as_str).unwrap_or("").trim();
                        matched_label = if !ep_t.is_empty() {
                            format!("爱奇艺 · {ep_t}")
                        } else {
                            format!("爱奇艺 · {album_title}")
                        };
                        break;
                    }
                }
            } else {
                let id_str = album
                    .get("qipuId")
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
                    })
                    .unwrap_or_default();
                if id_str.len() >= 6 {
                    tvid = id_str;
                    matched_label = format!("爱奇艺 · {album_title}");
                    break;
                }
            }
        }
        if tvid.len() < 6 || !tvid.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let seg_count = if duration_ms > 60_000 {
            ((duration_ms / 300_000) + 1).clamp(4, 30) as usize
        } else {
            24usize
        };
        let d1 = tvid[tvid.len() - 4..tvid.len() - 2].to_string();
        let d2 = tvid[tvid.len() - 2..].to_string();
        let max_per_seg = (7_200 / seg_count).clamp(140, 320);

        let gate = Arc::new(Semaphore::new(4));
        let mut handles = Vec::with_capacity(seg_count);
        for seg in 1..=seg_count {
            let permit_gate = Arc::clone(&gate);
            let client = self.public_http.clone();
            let seg_url = format!("https://cmts.iqiyi.com/bullet/{d1}/{d2}/{tvid}_300_{seg}.z");
            handles.push(tokio::spawn(async move {
                let _permit = permit_gate.acquire().await.ok()?;
                if validate_outbound_url(&seg_url, true, None).is_err() {
                    return None;
                }
                let resp = client
                    .get(&seg_url)
                    .header("User-Agent", DESKTOP_UA)
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let raw = read_response_capped(resp, 512 * 1024).await.ok()?;
                let xml = inflate_zlib_or_gzip_bounded(&raw)?;
                Some(parse_iqiyi_xml(&xml, max_per_seg))
            }));
        }

        let mut collected = Vec::new();
        for h in handles {
            if let Ok(Some(mut part)) = h.await {
                collected.append(&mut part);
            }
        }
        if collected.is_empty() {
            return None;
        }
        collected.sort_by_key(|i| i.time_ms);
        collected.truncate(MAX_DANMAKU_ITEMS);
        let label = format!("{matched_label}（{} 条）", collected.len());
        Some((collected, label))
    }

    async fn search_tencent(
        &self,
        title: &str,
        ep_num: Option<u32>,
    ) -> Option<(Vec<DanmakuItem>, String)> {
        let search_url = "https://pbaccess.video.qq.com/trpc.videosearch.mobile_search.MultiTerminalSearch/MbSearch?vplatform=2";
        validate_outbound_url(search_url, true, None).ok()?;
        let payload = json!({
            "version": "25042201",
            "clientType": 1,
            "filterValue": "",
            "uuid": "12345678-1234-1234-1234-1234567890ab",
            "retry": 0,
            "query": title,
            "pagenum": 0,
            "isPrefetch": true,
            "pagesize": 10,
            "queryFrom": 0,
            "searchDatakey": "",
            "transInfo": "",
            "isneedQc": true,
            "preQid": "",
            "adClientInfo": "",
            "extraInfo": { "isNewMarkLabel": "1", "multi_terminal_pc": "1" }
        });
        let resp = self
            .public_http
            .post(search_url)
            .header("User-Agent", DESKTOP_UA)
            .header("Referer", "https://v.qq.com/")
            .header("Origin", "https://v.qq.com")
            .json(&payload)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let body_bytes = read_response_capped(resp, 1024 * 1024).await.ok()?;
        let root: Value = serde_json::from_slice(&body_bytes).ok()?;
        let data = root.get("data")?;

        let mut candidates: Vec<&Value> = Vec::new();
        if let Some(boxes) = data.get("areaBoxList").and_then(Value::as_array) {
            for b in boxes {
                if let Some(list) = b.get("itemList").and_then(Value::as_array) {
                    candidates.extend(list.iter());
                }
            }
        }
        if let Some(list) = data.get("normalList").and_then(|n| n.get("itemList")).and_then(Value::as_array) {
            candidates.extend(list.iter());
        }

        let mut vid = String::new();
        let mut matched_cid = String::new();
        let mut matched_label = title.to_string();
        for item in candidates {
            let Some(vi) = item.get("videoInfo") else {
                continue;
            };
            let cand_title = vi.get("title").and_then(Value::as_str).unwrap_or("").trim();
            if !title_matches(cand_title, title) {
                continue;
            }
            let cid = item
                .get("doc")
                .and_then(|d| d.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let sites = vi
                .get("episodeSites")
                .or_else(|| vi.get("firstBlockSites"))
                .and_then(Value::as_array);
            let eps = sites
                .and_then(|s| s.first())
                .and_then(|s0| s0.get("episodeInfoList"))
                .and_then(Value::as_array);
            if let Some(ep_list) = eps.filter(|a| !a.is_empty()) {
                let chosen = if let Some(ep) = ep_num {
                    ep_list
                        .iter()
                        .find(|e| {
                            let t = e.get("title").and_then(Value::as_str).unwrap_or("").trim();
                            t == ep.to_string() || extract_episode_number(t) == Some(ep)
                        })
                        .or_else(|| ep_list.get((ep as usize).saturating_sub(1)))
                } else {
                    ep_list.first()
                };
                if let Some(ch) = chosen {
                    let found_vid = ch.get("id").and_then(Value::as_str).unwrap_or("").trim();
                    if !found_vid.is_empty() && found_vid.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        vid = found_vid.to_string();
                        let ep_tag = ch.get("title").and_then(Value::as_str).unwrap_or("").trim();
                        matched_label = if !ep_tag.is_empty() {
                            format!("腾讯视频 · {} 第{ep_tag}集", normalize_media_title(cand_title))
                        } else {
                            format!("腾讯视频 · {}", normalize_media_title(cand_title))
                        };
                        break;
                    }
                }
            }
            if cid.len() == 15 && matched_cid.is_empty() && cid.bytes().all(|b| b.is_ascii_alphanumeric()) {
                matched_cid = cid.to_string();
                matched_label = format!("腾讯视频 · {}", normalize_media_title(cand_title));
            }
        }

        if vid.is_empty() && !matched_cid.is_empty() {
            let cover_url = format!("https://v.qq.com/x/cover/{matched_cid}.html");
            if let Some(html) = self.http_get_text(&cover_url, 1024 * 1024).await {
                static IDS_RE: OnceLock<regex::Regex> = OnceLock::new();
                static VID_ITEM_RE: OnceLock<regex::Regex> = OnceLock::new();
                static SINGLE_VID_RE: OnceLock<regex::Regex> = OnceLock::new();
                let ids_re = IDS_RE.get_or_init(|| regex::Regex::new(r#""video_ids"\s*:\s*\[([^\]]+)\]"#).unwrap());
                let item_re = VID_ITEM_RE.get_or_init(|| regex::Regex::new(r#""([a-zA-Z0-9]{11})""#).unwrap());
                let single_re = SINGLE_VID_RE.get_or_init(|| regex::Regex::new(r#""vid"\s*:\s*"([a-zA-Z0-9]{11})""#).unwrap());
                if let Some(caps) = ids_re.captures(&html) {
                    let vids: Vec<&str> = item_re
                        .captures_iter(caps.get(1).map(|m| m.as_str()).unwrap_or(""))
                        .filter_map(|c| c.get(1).map(|m| m.as_str()))
                        .collect();
                    if !vids.is_empty() {
                        let idx = (ep_num.unwrap_or(1) as usize).saturating_sub(1).min(vids.len() - 1);
                        vid = vids[idx].to_string();
                    }
                } else if let Some(caps) = single_re.captures(&html) {
                    vid = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
                }
            }
        }
        if vid.is_empty() {
            return None;
        }

        let base_body = self
            .http_get_text(&format!("https://dm.video.qq.com/barrage/base/{vid}"), 1024 * 1024)
            .await?;
        let base_obj: Value = serde_json::from_str(&base_body).ok()?;
        let seg_index = base_obj.get("segment_index")?.as_object()?;
        let mut indexed: Vec<(i64, String)> = seg_index
            .iter()
            .filter_map(|(k, v)| {
                let start = k.parse::<i64>().ok()?;
                let name = v.get("segment_name")?.as_str()?.trim().to_string();
                if name.is_empty() || name.contains('/') || name.contains("..") {
                    return None;
                }
                Some((start, name))
            })
            .collect();
        indexed.sort_by_key(|(s, _)| *s);
        let seg_names: Vec<String> = indexed.into_iter().map(|(_, n)| n).collect();
        if seg_names.is_empty() {
            return None;
        }

        let max_segs = 40usize;
        let selected_segs: Vec<String> = if seg_names.len() <= max_segs {
            seg_names
        } else {
            let mut seen = HashSet::new();
            let step = seg_names.len() as f64 / max_segs as f64;
            (0..max_segs)
                .filter_map(|i| {
                    let s = seg_names[((i as f64) * step).floor() as usize % seg_names.len()].clone();
                    if seen.insert(s.clone()) { Some(s) } else { None }
                })
                .collect()
        };
        let max_per_seg = (6_400 / selected_segs.len().max(1)).clamp(100, 220);

        let gate = Arc::new(Semaphore::new(4));
        let mut handles = Vec::with_capacity(selected_segs.len());
        for seg_name in selected_segs {
            let permit_gate = Arc::clone(&gate);
            let client = self.public_http.clone();
            let seg_url = format!("https://dm.video.qq.com/barrage/segment/{vid}/{seg_name}");
            handles.push(tokio::spawn(async move {
                let _permit = permit_gate.acquire().await.ok()?;
                if validate_outbound_url(&seg_url, true, None).is_err() {
                    return None;
                }
                let resp = client
                    .get(&seg_url)
                    .header("User-Agent", DESKTOP_UA)
                    .timeout(Duration::from_secs(8))
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let bytes = read_response_capped(resp, 1024 * 1024).await.ok()?;
                let text = String::from_utf8_lossy(&bytes);
                Some(parse_tencent_segment_json(&text, max_per_seg))
            }));
        }

        let mut collected = Vec::new();
        for h in handles {
            if let Ok(Some(mut part)) = h.await {
                collected.append(&mut part);
            }
        }
        if collected.is_empty() {
            return None;
        }
        collected.sort_by_key(|i| i.time_ms);
        collected.truncate(MAX_DANMAKU_ITEMS);
        let label = format!("{matched_label}（{} 条）", collected.len());
        Some((collected, label))
    }

    async fn store_set(&self, key: String, source: &str, label: String, items: Vec<DanmakuItem>) -> Value {
        let count = items.len();
        let set = Arc::new(CachedDanmakuSet {
            label: label.clone(),
            source: source.to_string(),
            items,
        });
        self.sets.lock().await.put(key.clone(), set);
        json!({
            "key": key,
            "count": count,
            "label": label,
            "source": source
        })
    }

    pub async fn search(
        &self,
        raw_title: &str,
        episode_name: &str,
        duration_ms: i64,
        embedded_url: &str,
        force: bool,
    ) -> Result<Value, String> {
        let title = normalize_media_title(raw_title);
        let cache_key = sha256_short(&format!("{title}|{episode_name}|{embedded_url}"));
        if !force {
            if let Some(hit) = self.sets.lock().await.get(&cache_key).cloned() {
                return Ok(json!({
                    "key": cache_key,
                    "count": hit.items.len(),
                    "label": hit.label,
                    "source": hit.source
                }));
            }
        }

        // L1: embedded danmakuUrl from VOD play response
        let emb = embedded_url.trim();
        if (emb.starts_with("http://") || emb.starts_with("https://"))
            && validate_outbound_url(emb, true, None).is_ok()
        {
            if let Some(text) = self.http_get_text(emb, MAX_DANMAKU_DOWNLOAD_BYTES).await {
                let items = parse_auto(&text);
                if !items.is_empty() {
                    let label = format!("源内弹幕（{} 条）", items.len());
                    return Ok(self.store_set(cache_key, "embedded", label, items).await);
                }
            }
        }

        if title.is_empty() {
            return Ok(json!({
                "key": cache_key,
                "count": 0,
                "label": "片名为空，请手动导入弹幕",
                "source": "none"
            }));
        }

        let ep_num = extract_episode_number(episode_name);

        // L2: iQIYI public danmaku
        if let Some((items, label)) = self.search_iqiyi(&title, ep_num, duration_ms).await {
            return Ok(self.store_set(cache_key, "iqiyi", label, items).await);
        }

        // L3: Tencent public danmaku
        if let Some((items, label)) = self.search_tencent(&title, ep_num).await {
            return Ok(self.store_set(cache_key, "tencent", label, items).await);
        }

        Ok(json!({
            "key": cache_key,
            "count": 0,
            "label": format!("未找到「{title}」的公开弹幕"),
            "source": "none"
        }))
    }

    pub async fn import_url(&self, raw_url: &str) -> Result<Value, String> {
        let url = raw_url.trim();
        validate_outbound_url(url, true, None)?;
        let resp = self
            .public_http
            .get(url)
            .header("User-Agent", DESKTOP_UA)
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|e| format!("拉取远程弹幕失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("远程弹幕返回 HTTP {}", resp.status().as_u16()));
        }
        let bytes = read_response_capped(resp, MAX_DANMAKU_DOWNLOAD_BYTES).await?;
        let text = if bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B {
            inflate_zlib_or_gzip_bounded(&bytes).ok_or_else(|| "GZIP 弹幕解压失败".to_string())?
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let items = parse_auto(&text);
        if items.is_empty() {
            return Err("未从该链接解析出有效弹幕条目".into());
        }
        let key = sha256_short(&format!("url:{url}"));
        let label = format!("网络弹幕（{} 条）", items.len());
        Ok(self.store_set(key, "imported", label, items).await)
    }

    pub async fn import_file(&self, file_path: &str) -> Result<Value, String> {
        let path = Path::new(file_path.trim());
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "xml" && ext != "json" && ext != "gz" {
            return Err("仅支持 .xml、.json 或 .gz 格式的本地弹幕文件".into());
        }
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|_| "无法访问所选弹幕文件".to_string())?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LOCAL_DANMAKU_BYTES {
            return Err("本地弹幕文件为空或超过 8 MiB 限制".into());
        }
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| format!("读取本地弹幕失败: {e}"))?;
        let text = if ext == "gz" || (bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B) {
            inflate_zlib_or_gzip_bounded(&bytes)
                .ok_or_else(|| "GZIP 本地弹幕解压失败".to_string())?
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let items = parse_auto(&text);
        if items.is_empty() {
            return Err("本地弹幕文件未解析出有效条目".into());
        }
        let leaf = path.file_name().and_then(|n| n.to_str()).unwrap_or("local");
        let key = sha256_short(&format!("file:{file_path}:{}", items.len()));
        let label = format!("本地 · {leaf}（{} 条）", items.len());
        Ok(self.store_set(key, "imported", label, items).await)
    }

    pub async fn render_ass(
        &self,
        key: &str,
        area: &str,
        alpha_percent: i64,
        font_size: i64,
        speed_percent: i64,
        filter_special: bool,
        offset_ms: i64,
    ) -> Result<Value, String> {
        let Some(set) = self.sets.lock().await.get(key).cloned() else {
            return Err("弹幕缓存已过期，请重新搜索弹幕".into());
        };
        let total_count = set.items.len();
        let (ass_text, rendered_count) = compile_danmaku_ass(
            &set.items,
            area,
            alpha_percent,
            font_size,
            speed_percent,
            filter_special,
            offset_ms,
        );
        tokio::fs::create_dir_all(&self.cache_dir)
            .await
            .map_err(|e| format!("创建弹幕缓存目录失败: {e}"))?;
        let style_sig = sha256_short(&format!(
            "{key}|{area}|{alpha_percent}|{font_size}|{speed_percent}|{filter_special}|{offset_ms}"
        ));
        let file_path = self.cache_dir.join(format!("dm_{style_sig}.ass"));
        tokio::fs::write(&file_path, ass_text.as_bytes())
            .await
            .map_err(|e| format!("写入 ASS 弹幕文件失败: {e}"))?;

        self.prune_old_ass_files().await;

        Ok(json!({
            "path": file_path.to_string_lossy(),
            "renderedCount": rendered_count,
            "totalCount": total_count
        }))
    }

    async fn prune_old_ass_files(&self) {
        let dir = self.cache_dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                return;
            };
            let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) != Some("ass") {
                        return None;
                    }
                    let mtime = e.metadata().ok()?.modified().ok()?;
                    Some((p, mtime))
                })
                .collect();
            if files.len() <= MAX_CACHED_ASS_FILES {
                return;
            }
            files.sort_by_key(|(_, t)| *t);
            let remove_n = files.len() - MAX_CACHED_ASS_FILES;
            for (p, _) in files.into_iter().take(remove_n) {
                let _ = std::fs::remove_file(p);
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_danmaku_parsers_xml_iqiyi_tencent_and_entities() {
        let bili = r#"<i><d p="12.5,1,25,16777215,0,0,0,0">[捂脸]前方高能 &amp; &#x4F60;&#22909;!</d><d p="20,5,25,16711680">顶部红色</d></i>"#;
        let parsed = parse_auto(bili);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].time_ms, 12_500);
        assert_eq!(parsed[0].text, "前方高能 & 你好!");
        assert!(!parsed[0].is_special());
        assert_eq!(parsed[1].mode, 5);
        assert_eq!(parsed[1].color_rgb, 0xFF0000);
        assert!(parsed[1].is_special());

        let iqiyi = r#"<danmu><bulletInfo><content>[狗头]经典名场面</content><showTime>65.2</showTime><color>00FFAA</color><position>0</position></bulletInfo></danmu>"#;
        let parsed_iq = parse_auto(iqiyi);
        assert_eq!(parsed_iq.len(), 1);
        assert_eq!(parsed_iq[0].text, "经典名场面");
        assert_eq!(parsed_iq[0].color_rgb, 0x00FFAA);

        let tx = r##"{"barrage_list":[{"content":"腾讯弹幕","time_offset":"8400","content_style":"{\"color\":\"#FFD700\",\"position\":2}"}]}"##;
        let parsed_tx = parse_auto(tx);
        assert_eq!(parsed_tx.len(), 1);
        assert_eq!(parsed_tx[0].time_ms, 8400);
        assert_eq!(parsed_tx[0].mode, 5);
        assert_eq!(parsed_tx[0].color_rgb, 0xFFD700);
    }

    #[test]
    fn test_danmaku_lane_collision_and_ass_escaping() {
        let items: Vec<DanmakuItem> = (0..12)
            .map(|i| DanmakuItem {
                time_ms: 1000 + i * 50,
                text: format!("弹幕{{注入}}\\N测试{i}"),
                mode: 1,
                color_rgb: 0xFFFFFF,
            })
            .collect();
        // With only 4 lanes, burst at t=1000..1550 must place at most 4 without overlap
        let placed = layout_scrolling_lanes(&items, 4, 1920.0, 36.0, 11_000, false, 0);
        assert_eq!(placed.len(), 4);
        let lanes: HashSet<usize> = placed.iter().map(|p| p.lane).collect();
        assert_eq!(lanes.len(), 4);

        let (ass, count) = compile_danmaku_ass(&items, "TOP_QUARTER", 75, 36, 100, false, 0);
        assert!(count >= 4);
        assert!(ass.contains("[Events]"));
        assert!(ass.contains("PlayResX: 1920"));
        assert!(!ass.contains("{注入}"));
        assert!(ass.contains("｛注入｝＼N测试0"));
    }

    #[tokio::test]
    async fn test_danmaku_ssrf_blocks_private_url() {
        let dir = std::env::temp_dir().join(format!("fnd-dm-sec-{}", uuid::Uuid::new_v4().simple()));
        let svc = NativeDanmakuService::new(dir.clone());
        let err = svc.import_url("http://127.0.0.1:8080/dm.xml").await.unwrap_err();
        assert!(err.contains("Blocked") || err.contains("Loopback"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
