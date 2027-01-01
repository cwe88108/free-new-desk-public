use crate::db::{now_iso, AppDatabase};
use base64::Engine as _;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Mutex;

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";
const MAX_SCAN_TRACKS: usize = 5000;
const MAX_WEBDAV_DIRS: usize = 2000;
const MAX_DIR_DEPTH: usize = 12;

fn is_audio_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        ".mp3"
            | ".flac"
            | ".wav"
            | ".m4a"
            | ".aac"
            | ".ogg"
            | ".opus"
            | ".wma"
            | ".ape"
            | ".alac"
            | ".aiff"
            | ".aif"
            | ".dsf"
            | ".dff"
            | ".wv"
            | ".mka"
            | ".mp4"
    )
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let d = h.finalize();
    let mut out = String::with_capacity(64);
    for b in d {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn synced_lrc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]").expect("lrc re"))
}

fn paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[（(][^）)]*[）)]").expect("paren re"))
}

fn junk_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:无损音乐|打包资源|资源下载|xmwsyy|www\.|https?://|\.com\b|\.cn\b|\.net\b)")
            .expect("junk re")
    })
}

fn url_strip_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:https?://\S+|www\.\S+|\[(?:无损|flac|ape|wav|mp3|hi-res|dsd)[^\]]*\])")
            .expect("url strip re")
    })
}

fn sanitize_music_text(v: &str) -> String {
    let s = url_strip_re().replace_all(v, " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ").trim().to_string()
}

fn strip_paren_suffix(v: &str) -> String {
    paren_re().replace_all(v, "").trim().to_string()
}

fn normalize_match_text(v: &str) -> String {
    v.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn is_watermark_or_junk_lyrics(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if synced_lrc_re().is_match(trimmed) {
        return false;
    }
    let lines: Vec<&str> = trimmed.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let cleaned: Vec<String> = lines
        .iter()
        .map(|l| sanitize_music_text(l))
        .filter(|l| !l.is_empty())
        .collect();
    if cleaned.is_empty() {
        return true;
    }
    lines.len() <= 2 && junk_re().is_match(trimmed)
}

fn decode_lyrics_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s).trim_start_matches('\u{feff}').to_string();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s).trim_start_matches('\u{feff}').to_string();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.trim_start_matches('\u{feff}').to_string();
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    decoded.trim_start_matches('\u{feff}').to_string()
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        return Some("image/png");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif");
    }
    None
}

pub fn normalize_smb_path(input: &str) -> Option<String> {
    let value = input.trim();
    if value.is_empty() || value.contains('\0') {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("smb://") {
        let u = url::Url::parse(value).ok()?;
        if u.scheme() != "smb" {
            return None;
        }
        let host = u.host_str()?;
        let mut parts = Vec::new();
        for seg in u.path().split('/').filter(|s| !s.is_empty()) {
            let dec = percent_decode_path(seg);
            let t = dec.trim();
            if t.is_empty() || t == "." || t == ".." || t.contains('\\') || t.contains('/') || t.contains('\0') {
                return None;
            }
            parts.push(t.to_string());
        }
        if parts.is_empty() {
            return None;
        }
        return Some(format!("\\\\{host}\\{}", parts.join("\\")));
    }
    let mut norm = value.replace('/', "\\");
    if norm.starts_with('\\') && !norm.starts_with("\\\\") {
        norm.insert(0, '\\');
    }
    if !norm.starts_with("\\\\") || norm.starts_with("\\\\?\\") || norm.starts_with("\\\\.\\") {
        return None;
    }
    let parts: Vec<&str> = norm[2..].split('\\').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 || parts.iter().any(|p| *p == "." || *p == ".." || p.contains('\0')) {
        return None;
    }
    Some(format!("\\\\{}", parts.join("\\")))
}

pub fn smb_share_root(root: &str) -> Option<String> {
    let norm = normalize_smb_path(root)?;
    let parts: Vec<&str> = norm[2..].split('\\').collect();
    if parts.len() >= 2 {
        Some(format!("\\\\{}\\{}", parts[0], parts[1]))
    } else {
        None
    }
}

#[derive(Clone, Default)]
pub struct MusicCreds {
    pub username: String,
    pub password: String,
}

impl MusicCreds {
    fn from_value(v: &Value) -> Self {
        Self {
            username: v.get("username").and_then(Value::as_str).unwrap_or("").trim().to_string(),
            password: v.get("password").and_then(Value::as_str).unwrap_or("").to_string(),
        }
    }

    fn is_empty(&self) -> bool {
        self.username.is_empty() && self.password.is_empty()
    }

    fn basic_auth_header(&self) -> Option<String> {
        if self.username.is_empty() {
            return None;
        }
        let raw = format!("{}:{}", self.username, self.password);
        Some(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
        ))
    }
}

fn parse_cue_time(ts: &str) -> Option<f64> {
    let parts: Vec<&str> = ts.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let mins: f64 = parts[0].parse().ok()?;
    let secs: f64 = parts[1].parse().ok()?;
    let frames: f64 = parts[2].parse().ok()?;
    Some(mins * 60.0 + secs + frames / 75.0)
}

fn smb_host_lower(root: &str) -> Option<String> {
    let norm = normalize_smb_path(root)?;
    norm[2..].split('\\').next().map(|h| h.to_ascii_lowercase())
}

fn path_ci_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

fn resolve_cue_audio_path(cue_dir: &Path, root: &Path, raw_file: &str) -> Option<PathBuf> {
    let trimmed = raw_file.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::Prefix(_)))
    {
        return None;
    }
    let root_canon = root.canonicalize().ok();
    let check_candidate = |cand: PathBuf| -> Option<PathBuf> {
        if !cand.is_file() {
            return None;
        }
        if let (Some(ref rc), Ok(cc)) = (&root_canon, cand.canonicalize()) {
            if !cc.starts_with(rc) {
                return None;
            }
        }
        Some(cand)
    };
    let direct = cue_dir.join(rel);
    if let Some(ok) = check_candidate(direct.clone()) {
        return Some(ok);
    }
    // Common CUE practice: FILE "disc.wav" WAVE while actual lossless file is .flac / .ape / .wv / .m4a
    if let Some(stem) = direct.file_stem().and_then(|s| s.to_str()) {
        for ext in ["flac", "ape", "wv", "m4a", "wav", "mp3"] {
            let alt = cue_dir.join(format!("{stem}.{ext}"));
            if let Some(ok) = check_candidate(alt) {
                return Some(ok);
            }
        }
    }
    None
}

fn parse_cue_sheet(cue_path: &Path, root: &Path, source_id: &str) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(cue_path) else {
        return Vec::new();
    };
    let text = decode_lyrics_bytes(&bytes);
    let cue_dir = cue_path.parent().unwrap_or(root);
    let mut album = String::new();
    let mut album_artist = String::new();
    let mut current_file = String::new();
    struct CueTrackDraft {
        file: String,
        track_no: i64,
        title: String,
        artist: String,
        start: f64,
    }
    let mut drafts: Vec<CueTrackDraft> = Vec::new();
    let mut cur: Option<CueTrackDraft> = None;

    let extract_quoted = |line: &str| -> String {
        if let Some(a) = line.find('"') {
            if let Some(b) = line[a + 1..].find('"') {
                return line[a + 1..a + 1 + b].trim().to_string();
            }
        }
        line.split_whitespace().skip(1).collect::<Vec<_>>().join(" ")
    };
    let extract_cue_file = |line: &str| -> String {
        if let Some(a) = line.find('"') {
            if let Some(b) = line[a + 1..].find('"') {
                return line[a + 1..a + 1 + b].trim().to_string();
            }
        }
        let mut tokens: Vec<&str> = line.split_whitespace().skip(1).collect();
        if let Some(last) = tokens.last() {
            if matches!(
                last.to_ascii_uppercase().as_str(),
                "WAVE" | "MP3" | "AIFF" | "BINARY" | "MOTOROLA"
            ) {
                tokens.pop();
            }
        }
        tokens.join(" ")
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("FILE ") {
            if let Some(d) = cur.take() {
                drafts.push(d);
            }
            current_file = extract_cue_file(line);
        } else if upper.starts_with("TRACK ") && upper.contains("AUDIO") {
            if let Some(d) = cur.take() {
                drafts.push(d);
            }
            let num = line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or((drafts.len() + 1) as i64);
            cur = Some(CueTrackDraft {
                file: current_file.clone(),
                track_no: num,
                title: format!("Track {num:02}"),
                artist: album_artist.clone(),
                start: 0.0,
            });
        } else if upper.starts_with("TITLE ") {
            let val = extract_quoted(line);
            if let Some(ref mut d) = cur {
                d.title = val;
            } else {
                album = val;
            }
        } else if upper.starts_with("PERFORMER ") {
            let val = extract_quoted(line);
            if let Some(ref mut d) = cur {
                d.artist = val;
            } else {
                album_artist = val;
            }
        } else if upper.starts_with("INDEX 01 ") {
            if let Some(ref mut d) = cur {
                if let Some(ts) = line.split_whitespace().nth(2).and_then(parse_cue_time) {
                    d.start = ts;
                }
            }
        }
    }
    if let Some(d) = cur.take() {
        drafts.push(d);
    }

    let mut out = Vec::new();
    let cue_str = cue_path.to_string_lossy().into_owned();
    let mut probed_cache: HashMap<String, (Option<f64>, Option<i64>)> = HashMap::new();
    let parse_opts = lofty::config::ParseOptions::new().read_cover_art(false);
    for i in 0..drafts.len() {
        let d = &drafts[i];
        let Some(audio_path) = resolve_cue_audio_path(cue_dir, root, &d.file) else {
            continue;
        };
        let cache_key = path_ci_key(&audio_path);
        let (file_dur, size) = *probed_cache.entry(cache_key).or_insert_with(|| {
            let dur = Probe::open(&audio_path)
                .ok()
                .and_then(|p| p.options(parse_opts).read().ok())
                .map(|t| t.properties().duration().as_secs_f64())
                .filter(|v| v.is_finite() && *v > 0.0);
            let sz = std::fs::metadata(&audio_path).ok().map(|m| m.len() as i64);
            (dur, sz)
        });
        let next_start = drafts
            .get(i + 1)
            .filter(|n| n.file == d.file && n.start > d.start)
            .map(|n| n.start);
        let end = next_start.or(file_dur);
        let dur = end.map(|e| (e - d.start).max(0.0));
        let rel = audio_path
            .strip_prefix(root)
            .unwrap_or(&audio_path)
            .to_string_lossy()
            .into_owned();
        let ext = audio_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("FLAC")
            .to_ascii_uppercase();
        let id = sha256_hex(&format!("{source_id}\0{cue_str}\0{}", d.track_no))[..32].to_string();
        out.push(json!({
            "id": id,
            "sourceId": source_id,
            "path": audio_path.to_string_lossy(),
            "relativePath": format!("{rel}#track-{}", d.track_no),
            "title": d.title,
            "artist": if d.artist.is_empty() { &album_artist } else { &d.artist },
            "album": album,
            "albumArtist": if album_artist.is_empty() { Value::Null } else { Value::String(album_artist.clone()) },
            "duration": dur,
            "format": ext,
            "size": size,
            "cueFile": cue_str,
            "cueTrack": d.track_no,
            "cueStart": d.start,
            "cueEnd": end,
            "trackNumber": d.track_no,
            "favorite": false,
            "available": true
        }));
    }
    out
}

pub struct NativeMusicService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    user_data_dir: PathBuf,
    resource_dir: PathBuf,
    transient_creds: Arc<Mutex<HashMap<String, MusicCreds>>>,
    scan_cancel_flags: Arc<Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>>,
    active_scans: Arc<Mutex<HashSet<String>>>,
    sync_diagnostics: Arc<Mutex<Value>>,
}

impl NativeMusicService {
    pub fn new(
        db: Arc<AppDatabase>,
        http: reqwest::Client,
        user_data_dir: PathBuf,
        resource_dir: PathBuf,
    ) -> Self {
        Self {
            db,
            http,
            user_data_dir,
            resource_dir,
            transient_creds: Arc::new(Mutex::new(HashMap::new())),
            scan_cancel_flags: Arc::new(Mutex::new(HashMap::new())),
            active_scans: Arc::new(Mutex::new(HashSet::new())),
            sync_diagnostics: Arc::new(Mutex::new(Value::Null)),
        }
    }

    pub fn is_smb_helper_available(&self) -> bool {
        self.resolve_smb_helper_exe().is_some()
    }

    async fn resolve_stored_creds(&self, source: &Value, provided: Option<&Value>) -> MusicCreds {
        let source_id = source.get("id").and_then(Value::as_str).unwrap_or("");
        if let Some(c) = provided.filter(|v| v.is_object()) {
            let parsed = MusicCreds::from_value(c);
            if !parsed.is_empty() {
                if !source_id.is_empty() {
                    self.transient_creds
                        .lock()
                        .await
                        .insert(source_id.to_string(), parsed.clone());
                }
                return parsed;
            }
        }
        if !source_id.is_empty() {
            if let Some(hit) = self.transient_creds.lock().await.get(source_id).cloned() {
                if !hit.is_empty() {
                    return hit;
                }
            }
        }
        // Transparently decrypt stored DPAPI credentials inside Rust host (never exposed to WebView).
        if let Some(cred_ref) = source
            .get("credentialRef")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if let Ok(Some(cipher)) = self.db.get_setting(&format!("music.credential.{cred_ref}")) {
                if !cipher.trim().is_empty() {
                    if let Ok(mut plain) = crate::cred_migration::decrypt_secret(&cipher) {
                        let parsed = serde_json::from_str::<Value>(&plain)
                            .map(|v| MusicCreds::from_value(&v))
                            .unwrap_or_default();
                        unsafe {
                            crate::cred_migration::zeroize_bytes(plain.as_bytes_mut());
                        }
                        if !parsed.is_empty() && !source_id.is_empty() {
                            self.transient_creds
                                .lock()
                                .await
                                .insert(source_id.to_string(), parsed.clone());
                        }
                        return parsed;
                    }
                }
            }
        }
        MusicCreds::default()
    }

    pub async fn get_sync_diagnostics(&self) -> Value {
        self.sync_diagnostics.lock().await.clone()
    }

    pub async fn set_sync_diagnostics(&self, params: &Value) -> bool {
        let mut guard = self.sync_diagnostics.lock().await;
        *guard = json!({
            "updatedAt": now_iso(),
            "activeIndex": params.get("activeIndex").and_then(Value::as_i64).unwrap_or(-1),
            "offset": params.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
            "stale": params.get("stale").and_then(Value::as_bool).unwrap_or(false),
            "sampleAgeMs": params.get("sampleAgeMs").and_then(Value::as_f64).unwrap_or(0.0),
            "rejected": params.get("rejected").and_then(Value::as_i64).unwrap_or(0),
            "timeBase": if params.get("timeBase").and_then(Value::as_str) == Some("file") { "file" } else { "track" },
            "reason": params.get("reason").and_then(Value::as_str).unwrap_or("").chars().take(120).collect::<String>()
        });
        true
    }

    fn resolve_smb_helper_exe(&self) -> Option<PathBuf> {
        let mut candidates = vec![
            self.resource_dir.join("native").join("player-host").join("smb-helper.exe"),
            self.resource_dir.join("smb-helper.exe"),
        ];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("native").join("player-host").join("smb-helper.exe"));
                candidates.push(dir.join("resources").join("native").join("player-host").join("smb-helper.exe"));
            }
        }
        #[cfg(debug_assertions)]
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("native").join("player-host").join("build").join("Release").join("smb-helper.exe"));
            candidates.push(cwd.join("..").join("..").join("native").join("player-host").join("build").join("Release").join("smb-helper.exe"));
        }
        candidates.into_iter().find(|p| p.is_file())
    }

    async fn run_smb_helper(&self, action: &str, share: &str, creds: &MusicCreds) -> Result<Value, String> {
        let exe = self
            .resolve_smb_helper_exe()
            .ok_or_else(|| "SMB 原生辅助程序 smb-helper.exe 不可用".to_string())?;
        let mut payload = Vec::new();
        for field in [action, share, creds.username.as_str(), creds.password.as_str()] {
            let b = field.as_bytes();
            if b.len() > 16384 || field.contains('\0') {
                crate::cred_migration::zeroize_bytes(&mut payload);
                return Err("SMB 参数无效".into());
            }
            payload.extend_from_slice(&(b.len() as u32).to_le_bytes());
            payload.extend_from_slice(b);
        }

        let mut cmd = Command::new(&exe);
        cmd.kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match cmd.spawn() {
            Ok(ch) => ch,
            Err(_) => {
                crate::cred_migration::zeroize_bytes(&mut payload);
                return Err("无法启动 smb-helper.exe".to_string());
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let write_res = stdin.write_all(&payload).await;
            let _ = stdin.shutdown().await;
            crate::cred_migration::zeroize_bytes(&mut payload);
            if write_res.is_err() {
                let _ = child.kill().await;
                return Err("SMB 管道关闭".into());
            }
        } else {
            crate::cred_migration::zeroize_bytes(&mut payload);
        }

        let fut = async {
            let mut buf = Vec::new();
            if let Some(mut stdout) = child.stdout.take() {
                let mut chunk = [0u8; 4096];
                loop {
                    let n = stdout.read(&mut chunk).await.map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    if buf.len() + n > 65536 {
                        let _ = child.kill().await;
                        return Err("SMB 响应超限".to_string());
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            let _ = child.wait().await;
            serde_json::from_slice::<Value>(&buf).map_err(|_| "SMB 原生响应无效".to_string())
        };

        tokio::time::timeout(Duration::from_secs(20), fut)
            .await
            .map_err(|_| "[SMB_TIMEOUT] 连接操作超时".to_string())?
    }

    pub async fn add_local_source(&self, folder_path: &str) -> Result<Value, String> {
        let folder = folder_path.trim();
        if folder.is_empty() {
            return Ok(json!({ "canceled": true }));
        }
        let name = Path::new(folder)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(folder)
            .to_string();
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_iso();
        let source = json!({
            "id": id,
            "kind": "local",
            "name": name,
            "root": folder,
            "enabled": true,
            "scanState": "scanning",
            "createdAt": now,
            "updatedAt": now
        });
        self.db.save_music_source(&source).map_err(|e| e.to_string())?;
        let scan = self.scan_local_folder(&source).await?;
        let latest = self
            .db
            .list_music_sources()
            .ok()
            .and_then(|list| list.into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str())))
            .unwrap_or(source);
        Ok(json!({
            "canceled": false,
            "source": latest,
            "count": scan.get("count").and_then(Value::as_u64).unwrap_or(0),
            "truncated": scan.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        }))
    }

    pub async fn add_network_source(&self, params: &Value) -> Result<Value, String> {
        let kind = if params.get("kind").and_then(Value::as_str) == Some("smb") {
            "smb"
        } else {
            "webdav"
        };
        let name = params.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if name.is_empty() {
            return Err("请输入音乐来源名称".into());
        }
        let raw_root = params.get("root").and_then(Value::as_str).unwrap_or("").trim();
        let root = if kind == "webdav" {
            let mut u = url::Url::parse(raw_root)
                .map_err(|_| "WebDAV 地址必须使用 http:// 或 https://".to_string())?;
            if u.scheme() != "http" && u.scheme() != "https" {
                return Err("WebDAV 地址必须使用 http:// 或 https://".into());
            }
            if !u.path().ends_with('/') {
                let p = format!("{}/", u.path());
                u.set_path(&p);
            }
            u.to_string()
        } else {
            normalize_smb_path(raw_root)
                .ok_or_else(|| "SMB 地址必须是 \\\\server\\share 或 smb://server/share 形式".to_string())?
        };

        let id = uuid::Uuid::new_v4().to_string();
        let now = now_iso();
        let creds = MusicCreds::from_value(params);
        let save_cred = params.get("saveCredential").and_then(Value::as_bool) != Some(false);
        let mut cred_ref: Option<String> = None;
        let enc_to_store: Option<String> = params
            .get("encryptedCredential")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                if save_cred && !creds.is_empty() {
                    let mut plain = json!({ "username": creds.username, "password": creds.password }).to_string();
                    let enc = crate::cred_migration::encrypt_secret(&plain).ok();
                    unsafe {
                        crate::cred_migration::zeroize_bytes(plain.as_bytes_mut());
                    }
                    enc
                } else {
                    None
                }
            });
        if let Some(ref enc) = enc_to_store {
            let r = uuid::Uuid::new_v4().to_string();
            let _ = self.db.set_setting(&format!("music.credential.{r}"), enc, &now);
            cred_ref = Some(r);
        }
        if !creds.is_empty() {
            self.transient_creds.lock().await.insert(id.clone(), creds.clone());
        }
        let mut source = json!({
            "id": id,
            "kind": kind,
            "name": name,
            "root": root,
            "enabled": true,
            "scanState": "scanning",
            "createdAt": now,
            "updatedAt": now
        });
        if let Some(ref r) = cred_ref {
            source["credentialRef"] = Value::String(r.clone());
        }
        self.db.save_music_source(&source).map_err(|e| e.to_string())?;

        let scan_res = if kind == "webdav" {
            self.scan_webdav_source(&source, &creds).await
        } else {
            let share = smb_share_root(&root).ok_or_else(|| "无效的 SMB 共享路径".to_string())?;
            let conn = self.run_smb_helper("connect", &share, &creds).await?;
            let code = conn.get("errorCode").and_then(Value::as_i64).unwrap_or(0);
            if code != 0 {
                Err(format!("[SMB_{code}] 无法连接 NAS 共享目录"))
            } else {
                self.scan_local_folder(&source).await
            }
        };

        match scan_res {
            Ok(scan) => {
                let latest = self
                    .db
                    .list_music_sources()
                    .ok()
                    .and_then(|list| list.into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str())))
                    .unwrap_or(source);
                Ok(json!({
                    "source": latest,
                    "count": scan.get("count").and_then(Value::as_u64).unwrap_or(0),
                    "truncated": scan.get("truncated").and_then(Value::as_bool).unwrap_or(false)
                }))
            }
            Err(err) => {
                let mut err_src = source.clone();
                err_src["scanState"] = Value::String("error".into());
                err_src["updatedAt"] = Value::String(now_iso());
                err_src["message"] = Value::String(err.clone());
                let _ = self.db.save_music_source(&err_src);
                Err(err)
            }
        }
    }

    pub async fn update_credentials(&self, params: &Value) -> Result<Value, String> {
        let source_id = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
        let source = self
            .db
            .list_music_sources()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| "网络音乐来源不存在".to_string())?;
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("local");
        if kind == "local" {
            return Err("网络音乐来源不存在".into());
        }
        let creds = MusicCreds::from_value(params);
        let save_cred = params.get("saveCredential").and_then(Value::as_bool) != Some(false);
        let enc_owned: Option<String> = params
            .get("encryptedCredential")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                if save_cred && !creds.is_empty() {
                    let mut plain = json!({ "username": creds.username, "password": creds.password }).to_string();
                    let enc = crate::cred_migration::encrypt_secret(&plain).ok();
                    unsafe {
                        crate::cred_migration::zeroize_bytes(plain.as_bytes_mut());
                    }
                    enc
                } else {
                    None
                }
            });
        let enc = enc_owned.as_deref();
        let new_ref = enc.map(|_| {
            source
                .get("credentialRef")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        });
        self.db
            .replace_music_credential(source_id, new_ref.as_deref(), enc)
            .map_err(|e| e.to_string())?;
        {
            let mut map = self.transient_creds.lock().await;
            if creds.is_empty() {
                map.remove(source_id);
            } else {
                map.insert(source_id.to_string(), creds.clone());
            }
        }

        let scan = if kind == "webdav" {
            self.scan_webdav_source(&source, &creds).await?
        } else {
            let root = source.get("root").and_then(Value::as_str).unwrap_or("");
            let share = smb_share_root(root).ok_or_else(|| "无效的 SMB 共享路径".to_string())?;
            let conn = self.run_smb_helper("connect", &share, &creds).await?;
            let code = conn.get("errorCode").and_then(Value::as_i64).unwrap_or(0);
            if code != 0 {
                return Err(format!("[SMB_{code}] 更新凭据后连接失败"));
            }
            self.scan_local_folder(&source).await?
        };

        let latest = self
            .db
            .list_music_sources()
            .ok()
            .and_then(|list| list.into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(source_id)))
            .unwrap_or(source);
        Ok(json!({
            "source": latest,
            "count": scan.get("count").and_then(Value::as_u64).unwrap_or(0),
            "truncated": scan.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        }))
    }

    pub async fn resolve_smb_conflict(&self, root: &str) -> Result<Value, String> {
        let share = smb_share_root(root).ok_or_else(|| "无效的 SMB 共享路径".to_string())?;
        let target_host = smb_host_lower(&share).ok_or_else(|| "无效的 SMB 主机名".to_string())?;
        let listed = self.run_smb_helper("list", &share, &MusicCreds::default()).await?;
        let mut unique = Vec::new();
        if let Some(arr) = listed.get("shares").and_then(Value::as_array) {
            for s in arr {
                if let Some(r) = s.as_str().and_then(smb_share_root) {
                    // Strictly disconnect only connections belonging to the target NAS host.
                    if smb_host_lower(&r).as_deref() == Some(target_host.as_str()) && !unique.contains(&r) {
                        unique.push(r);
                    }
                }
            }
        }
        if unique.is_empty() {
            unique.push(share);
        }
        for s in &unique {
            let _ = self.run_smb_helper("disconnect", s, &MusicCreds::default()).await;
        }
        Ok(json!({
            "ok": true,
            "message": format!("已清理 {} 个目标服务器 ({target_host}) SMB 连接，请重新添加或扫描。", unique.len())
        }))
    }

    pub async fn cancel_scan(&self, source_id: &str) -> bool {
        let flag = {
            let mut map = self.scan_cancel_flags.lock().await;
            Arc::clone(
                map.entry(source_id.to_string())
                    .or_insert_with(|| Arc::new(std::sync::atomic::AtomicBool::new(false))),
            )
        };
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        true
    }

    pub async fn scan(&self, params: &Value) -> Result<Value, String> {
        let source_id = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
        let source = self
            .db
            .list_music_sources()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(source_id))
            .ok_or_else(|| "音乐来源不存在".to_string())?;
        {
            let mut active = self.active_scans.lock().await;
            if !active.insert(source_id.to_string()) {
                return Err("该音乐来源正在扫描中，请等待完成或先取消当前扫描。".into());
            }
        }
        let creds = self.resolve_stored_creds(&source, params.get("credentials")).await;
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("local");
        let res = if kind == "webdav" {
            self.scan_webdav_source(&source, &creds).await
        } else if kind == "smb" {
            let root = source.get("root").and_then(Value::as_str).unwrap_or("");
            match smb_share_root(root) {
                None => Err("无效的 SMB 共享路径".to_string()),
                Some(share) => match self.run_smb_helper("connect", &share, &creds).await {
                    Err(e) => Err(e),
                    Ok(conn) => {
                        let code = conn.get("errorCode").and_then(Value::as_i64).unwrap_or(0);
                        if code != 0 {
                            Err(format!("[SMB_{code}] 无法连接 NAS 共享"))
                        } else {
                            self.scan_local_folder(&source).await
                        }
                    }
                },
            }
        } else {
            self.scan_local_folder(&source).await
        };
        self.active_scans.lock().await.remove(source_id);
        res
    }

    async fn scan_local_folder(&self, source: &Value) -> Result<Value, String> {
        let source_id = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let root_str = source.get("root").and_then(Value::as_str).unwrap_or("").to_string();
        let cancel_flag = {
            let mut map = self.scan_cancel_flags.lock().await;
            let f = Arc::new(std::sync::atomic::AtomicBool::new(false));
            map.insert(source_id.clone(), Arc::clone(&f));
            f
        };

        let mut scanning = source.clone();
        scanning["scanState"] = Value::String("scanning".into());
        scanning["updatedAt"] = Value::String(now_iso());
        let _ = self.db.save_music_source(&scanning);

        // Preload existing track metadata for incremental skip on unchanged (relativePath, size, modifiedAt).
        let existing_by_rel: HashMap<String, Value> = self
            .db
            .list_music_tracks(Some(&source_id), None, MAX_SCAN_TRACKS as i64)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| {
                let rel = t.get("relativePath").and_then(Value::as_str)?.to_string();
                Some((rel, t))
            })
            .collect();

        let cancel_c = Arc::clone(&cancel_flag);
        let sid_clone = source_id.clone();
        let (collected, truncated, canceled) = tokio::task::spawn_blocking(move || {
            let root_path = PathBuf::from(&root_str);
            let mut collected: Vec<Value> = Vec::new();
            let mut cue_referenced_audio: HashSet<String> = HashSet::new();
            let mut truncated = false;
            let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
            queue.push_back((root_path.clone(), 0));

            let mut all_audio_files: Vec<PathBuf> = Vec::new();
            let mut all_cue_files: Vec<PathBuf> = Vec::new();

            while let Some((dir, depth)) = queue.pop_front() {
                if depth > MAX_DIR_DEPTH || all_audio_files.len() + collected.len() >= MAX_SCAN_TRACKS {
                    if all_audio_files.len() + collected.len() >= MAX_SCAN_TRACKS {
                        truncated = true;
                    }
                    break;
                }
                if cancel_c.load(std::sync::atomic::Ordering::Relaxed) {
                    return (collected, truncated, true);
                }
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let p = entry.path();
                    let Ok(ft) = entry.file_type() else { continue };
                    if ft.is_dir() {
                        if depth + 1 <= MAX_DIR_DEPTH {
                            queue.push_back((p, depth + 1));
                        }
                    } else if ft.is_file() {
                        let ext = p
                            .extension()
                            .and_then(|s| s.to_str())
                            .map(|s| format!(".{}", s.to_ascii_lowercase()))
                            .unwrap_or_default();
                        if ext == ".cue" {
                            all_cue_files.push(p);
                        } else if is_audio_ext(&ext) {
                            all_audio_files.push(p);
                        }
                    }
                }
            }

            // First parse CUE sheets so whole-disc FLAC/APE files become segmented tracks
            for cue in all_cue_files {
                if collected.len() >= MAX_SCAN_TRACKS {
                    truncated = true;
                    break;
                }
                if cancel_c.load(std::sync::atomic::Ordering::Relaxed) {
                    return (collected, truncated, true);
                }
                let tracks = parse_cue_sheet(&cue, &root_path, &sid_clone);
                for t in tracks {
                    if let Some(p) = t.get("path").and_then(Value::as_str) {
                        cue_referenced_audio.insert(path_ci_key(Path::new(p)));
                    }
                    collected.push(t);
                    if collected.len() >= MAX_SCAN_TRACKS {
                        truncated = true;
                        break;
                    }
                }
            }

            let remaining_slots = MAX_SCAN_TRACKS.saturating_sub(collected.len());
            let mut to_parse: Vec<PathBuf> = Vec::new();
            for file in all_audio_files {
                if cue_referenced_audio.contains(&path_ci_key(&file)) {
                    continue;
                }
                if to_parse.len() >= remaining_slots {
                    truncated = true;
                    break;
                }
                to_parse.push(file);
            }

            let parse_one = |file: &Path| -> Option<Value> {
                let meta_fs = std::fs::metadata(file).ok()?;
                let size_i64 = meta_fs.len() as i64;
                let rel = file
                    .strip_prefix(&root_path)
                    .unwrap_or(file)
                    .to_string_lossy()
                    .into_owned();
                let mtime_iso = meta_fs
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .and_then(|d| chrono::DateTime::from_timestamp(d.as_secs() as i64, 0))
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_else(now_iso);

                // Incremental fast path: reuse cached metadata when file size & mtime are unchanged.
                if let Some(prev) = existing_by_rel.get(&rel) {
                    if prev.get("size").and_then(Value::as_i64) == Some(size_i64)
                        && prev.get("modifiedAt").and_then(Value::as_str) == Some(mtime_iso.as_str())
                    {
                        let mut reused = prev.clone();
                        reused["path"] = Value::String(file.to_string_lossy().into_owned());
                        reused["available"] = Value::Bool(true);
                        return Some(reused);
                    }
                }

                let ext = file
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("MP3")
                    .to_ascii_uppercase();
                let mut title = file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&rel)
                    .to_string();
                let mut artist = String::new();
                let mut album = String::new();
                let mut duration: Option<f64> = None;
                let mut album_artist: Option<String> = None;
                let mut track_number: Option<u32> = None;
                let mut disc_number: Option<u32> = None;
                let mut release_date: Option<String> = None;

                let parse_opts = lofty::config::ParseOptions::new().read_cover_art(false);
                if let Ok(tagged) = Probe::open(file).and_then(|p| p.options(parse_opts).read()) {
                    let dur = tagged.properties().duration().as_secs_f64();
                    if dur.is_finite() && dur > 0.0 {
                        duration = Some(dur);
                    }
                    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                        if let Some(t) = tag.title().filter(|s| !s.trim().is_empty()) {
                            title = t.into_owned();
                        }
                        if let Some(a) = tag.artist().filter(|s| !s.trim().is_empty()) {
                            artist = a.into_owned();
                        }
                        if let Some(al) = tag.album().filter(|s| !s.trim().is_empty()) {
                            album = al.into_owned();
                        }
                        if let Some(aa) = tag.get_string(&ItemKey::AlbumArtist).filter(|s| !s.trim().is_empty()) {
                            album_artist = Some(aa.to_string());
                        }
                        track_number = tag.track();
                        disc_number = tag.disk();
                        release_date = tag.year().map(|y| y.to_string());
                    }
                }

                let id = sha256_hex(&format!("{sid_clone}\0{rel}"))[..32].to_string();
                let mut row = json!({
                    "id": id,
                    "sourceId": sid_clone,
                    "path": file.to_string_lossy(),
                    "relativePath": rel,
                    "title": title,
                    "artist": artist,
                    "album": album,
                    "duration": duration,
                    "format": ext,
                    "size": size_i64,
                    "modifiedAt": mtime_iso,
                    "favorite": false,
                    "available": true
                });
                if let Some(aa) = album_artist {
                    row["albumArtist"] = Value::String(aa);
                }
                if let Some(tn) = track_number {
                    row["trackNumber"] = json!(tn);
                }
                if let Some(dn) = disc_number {
                    row["discNumber"] = json!(dn);
                }
                if let Some(rd) = release_date {
                    row["releaseDate"] = Value::String(rd);
                }
                Some(row)
            };

            if to_parse.len() >= 16 {
                let workers = 4usize.min(to_parse.len());
                let chunk_size = to_parse.len().div_ceil(workers);
                let parsed_chunks: Vec<Vec<Value>> = std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(workers);
                    for slice in to_parse.chunks(chunk_size) {
                        let cancel_w = &cancel_c;
                        let parse_fn = &parse_one;
                        handles.push(scope.spawn(move || {
                            let mut local = Vec::with_capacity(slice.len());
                            for f in slice {
                                if cancel_w.load(std::sync::atomic::Ordering::Relaxed) {
                                    break;
                                }
                                if let Some(row) = parse_fn(f) {
                                    local.push(row);
                                }
                            }
                            local
                        }));
                    }
                    handles
                        .into_iter()
                        .filter_map(|h| h.join().ok())
                        .collect()
                });
                if cancel_c.load(std::sync::atomic::Ordering::Relaxed) {
                    return (collected, truncated, true);
                }
                for mut chunk in parsed_chunks {
                    collected.append(&mut chunk);
                }
            } else {
                for f in &to_parse {
                    if cancel_c.load(std::sync::atomic::Ordering::Relaxed) {
                        return (collected, truncated, true);
                    }
                    if let Some(row) = parse_one(f) {
                        collected.push(row);
                    }
                }
            }

            (collected, truncated, false)
        })
        .await
        .map_err(|e| e.to_string())?;

        if !canceled {
            let db_c = Arc::clone(&self.db);
            let sid_w = source_id.clone();
            let collected_w = collected.clone();
            tokio::task::spawn_blocking(move || db_c.replace_music_tracks(&sid_w, &collected_w, true))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        let done_at = now_iso();
        let mut updated = source.clone();
        updated["scanState"] = Value::String(if canceled { "idle" } else { "ready" }.into());
        updated["lastScannedAt"] = Value::String(done_at.clone());
        updated["updatedAt"] = Value::String(done_at);
        updated["message"] = Value::String(if canceled {
            "扫描已取消".into()
        } else {
            format!("已索引 {} 首曲目", collected.len())
        });
        let _ = self.db.save_music_source(&updated);

        Ok(json!({
            "count": collected.len(),
            "truncated": truncated,
            "canceled": canceled
        }))
    }

    async fn scan_webdav_source(&self, source: &Value, creds: &MusicCreds) -> Result<Value, String> {
        let source_id = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let root_str = source.get("root").and_then(Value::as_str).unwrap_or("");
        crate::ssrf_proxy::validate_outbound_url(root_str, false, None)?;
        let cancel_flag = {
            let mut map = self.scan_cancel_flags.lock().await;
            let f = Arc::new(std::sync::atomic::AtomicBool::new(false));
            map.insert(source_id.clone(), Arc::clone(&f));
            f
        };

        let mut scanning = source.clone();
        scanning["scanState"] = Value::String("scanning".into());
        scanning["updatedAt"] = Value::String(now_iso());
        let _ = self.db.save_music_source(&scanning);

        let mut root = url::Url::parse(root_str).map_err(|e| format!("无效的 WebDAV URL: {e}"))?;
        if !root.path().ends_with('/') {
            let p = format!("{}/", root.path());
            root.set_path(&p);
        }
        let root_decoded_path = format!(
            "{}/",
            percent_decode_path(root.path()).trim_end_matches('/')
        );

        let propfind = reqwest::Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?;
        let auth_hdr = creds.basic_auth_header();
        let mut pending: VecDeque<(url::Url, usize)> = VecDeque::new();
        pending.push_back((root.clone(), 0));
        let mut seen: HashSet<String> = HashSet::new();
        let mut tracks: Vec<Value> = Vec::new();

        while let Some((dir_url, depth)) = pending.pop_front() {
            if tracks.len() >= MAX_SCAN_TRACKS || seen.len() >= MAX_WEBDAV_DIRS {
                break;
            }
            if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let dir_norm_key = format!(
                "{}/",
                percent_decode_path(dir_url.path()).trim_end_matches('/')
            );
            if !seen.insert(dir_norm_key.clone()) {
                continue;
            }
            let mut req = self
                .http
                .request(propfind.clone(), dir_url.clone())
                .header("Depth", "1")
                .header("Content-Type", "application/xml; charset=utf-8")
                .timeout(Duration::from_secs(15))
                .body(r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>"#);
            if let Some(ref a) = auth_hdr {
                req = req.header("Authorization", a);
            }
            let resp = req.send().await.map_err(|e| format!("WebDAV 请求失败: {e}"))?;
            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                return Err("WebDAV 身份验证失败，请检查用户名或密码".into());
            }
            if !resp.status().is_success() && status != 207 {
                return Err(format!("WebDAV PROPFIND 失败：HTTP {status}"));
            }
            let xml_bytes = crate::ssrf_proxy::read_response_capped(resp, 8 * 1024 * 1024)
                .await
                .map_err(|e| format!("WebDAV 响应超限或读取失败: {e}"))?;
            let xml = String::from_utf8_lossy(&xml_bytes);
            let Ok(doc) = roxmltree::Document::parse(&xml) else {
                continue;
            };
            for node in doc.descendants().filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("response")) {
                let Some(href_raw) = node
                    .children()
                    .find(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case("href"))
                    .and_then(|c| c.text())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Ok(mut target) = root.join(href_raw) else { continue };
                if target.scheme() != root.scheme()
                    || target.host_str() != root.host_str()
                    || target.port_or_known_default() != root.port_or_known_default()
                {
                    continue;
                }
                let full_decoded = percent_decode_path(target.path());
                let target_norm_dir = format!("{}/", full_decoded.trim_end_matches('/'));
                if target_norm_dir == dir_norm_key {
                    continue;
                }
                if !full_decoded.starts_with(&root_decoded_path) {
                    continue;
                }
                let relative = &full_decoded[root_decoded_path.len()..];
                if relative.is_empty() || relative.split('/').any(|seg| seg == "..") {
                    continue;
                }
                let is_col = node
                    .descendants()
                    .any(|d| d.is_element() && d.tag_name().name().eq_ignore_ascii_case("collection"));
                if is_col {
                    if !target.path().ends_with('/') {
                        let p = format!("{}/", target.path());
                        target.set_path(&p);
                    }
                    if depth + 1 <= MAX_DIR_DEPTH && !seen.contains(&target_norm_dir) {
                        pending.push_back((target, depth + 1));
                    }
                    continue;
                }
                let ext = Path::new(relative)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| format!(".{}", s.to_ascii_lowercase()))
                    .unwrap_or_default();
                if !is_audio_ext(&ext) {
                    continue;
                }
                let parts: Vec<&str> = relative.split('/').filter(|s| !s.is_empty()).collect();
                let file = parts.last().copied().unwrap_or(relative);
                let stem = &file[..file.len().saturating_sub(ext.len())];
                let (artist_guess, title_guess) = if let Some((a, t)) = stem.split_once(" - ") {
                    (a.trim().to_string(), t.trim().to_string())
                } else {
                    let a = if parts.len() >= 3 { parts[parts.len() - 3] } else { "" };
                    (a.trim().to_string(), stem.trim().to_string())
                };
                let album = if parts.len() >= 2 { parts[parts.len() - 2].trim() } else { "" };
                let size = node
                    .descendants()
                    .find(|d| d.is_element() && d.tag_name().name().eq_ignore_ascii_case("getcontentlength"))
                    .and_then(|d| d.text())
                    .and_then(|t| t.trim().parse::<i64>().ok())
                    .filter(|n| *n >= 0);
                let id = sha256_hex(&format!("{source_id}\0{relative}"))[..32].to_string();
                let mut row = json!({
                    "id": id,
                    "sourceId": source_id,
                    "path": target.to_string(),
                    "relativePath": relative,
                    "title": title_guess,
                    "artist": artist_guess,
                    "album": album,
                    "format": ext.trim_start_matches('.').to_ascii_uppercase(),
                    "favorite": false,
                    "available": true
                });
                if let Some(sz) = size {
                    row["size"] = json!(sz);
                }
                tracks.push(row);
                if tracks.len() >= MAX_SCAN_TRACKS {
                    break;
                }
            }
        }

        let canceled = cancel_flag.load(std::sync::atomic::Ordering::Relaxed);
        if !canceled {
            let db_c = Arc::clone(&self.db);
            let sid_w = source_id.clone();
            let tracks_w = tracks.clone();
            tokio::task::spawn_blocking(move || db_c.replace_music_tracks(&sid_w, &tracks_w, true))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
        }
        let done_at = now_iso();
        let mut updated = source.clone();
        updated["scanState"] = Value::String(if canceled { "idle" } else { "ready" }.into());
        updated["lastScannedAt"] = Value::String(done_at.clone());
        updated["updatedAt"] = Value::String(done_at);
        updated["message"] = Value::String(if canceled {
            "已取消扫描".into()
        } else {
            format!("已扫描 {} 首 WebDAV 曲目", tracks.len())
        });
        let _ = self.db.save_music_source(&updated);

        let mut out = json!({
            "count": tracks.len(),
            "truncated": tracks.len() >= MAX_SCAN_TRACKS
        });
        if canceled {
            out["canceled"] = Value::Bool(true);
        }
        Ok(out)
    }

    pub async fn play_info(&self, params: &Value) -> Result<Value, String> {
        let track_id = params.get("trackId").and_then(Value::as_str).unwrap_or("");
        let track = self
            .db
            .get_music_track(track_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "未找到音乐曲目".to_string())?;
        let source_id = track.get("sourceId").and_then(Value::as_str).unwrap_or("");
        let source = self
            .db
            .list_music_sources()
            .ok()
            .and_then(|list| list.into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(source_id)));
        let creds = match &source {
            Some(src) => self.resolve_stored_creds(src, params.get("credentials")).await,
            None => MusicCreds::default(),
        };
        let mut url = track.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let mut headers = serde_json::Map::new();
        if let Some(ref src) = source {
            let kind = src.get("kind").and_then(Value::as_str).unwrap_or("local");
            if kind == "webdav" {
                if let Some(auth) = creds.basic_auth_header() {
                    headers.insert("Authorization".into(), Value::String(auth));
                }
            } else if kind == "smb" {
                if let Some(share) = src.get("root").and_then(Value::as_str).and_then(smb_share_root) {
                    let conn = self.run_smb_helper("connect", &share, &creds).await?;
                    let code = conn.get("errorCode").and_then(Value::as_i64).unwrap_or(0);
                    if code != 0 {
                        return Err(format!("[SMB_{code}] 无法连接 NAS 共享，请检查凭据或网络连接"));
                    }
                }
            }
        }
        if track.get("cueStart").and_then(Value::as_f64).is_some()
            || track.get("cueEnd").and_then(Value::as_f64).is_some()
        {
            let start = track.get("cueStart").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
            let end = track
                .get("cueEnd")
                .and_then(Value::as_f64)
                .filter(|e| *e > start)
                .map(|e| e.to_string())
                .unwrap_or_default();
            url = format!("{url}#fnd-segment={start},{end}");
        }
        Ok(json!({
            "track": track,
            "url": url,
            "headers": Value::Object(headers)
        }))
    }

    async fn load_stored_artwork_value(&self, setting_val: &str) -> Option<String> {
        if let Some(fname) = setting_val.strip_prefix("artwork-file:") {
            if fname.is_empty() || fname.contains(['/', '\\', '\0']) || fname.contains("..") {
                return None;
            }
            let p = self.user_data_dir.join("artwork").join(fname);
            let bytes = tokio::fs::read(&p).await.ok()?;
            let mime = sniff_image_mime(&bytes)?;
            return Some(format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ));
        }
        if setting_val.starts_with("data:image/") {
            return Some(setting_val.to_string());
        }
        None
    }

    pub async fn choose_artwork(&self, params: &Value) -> Result<Value, String> {
        let file_path = params.get("filePath").and_then(Value::as_str).unwrap_or("").trim();
        if file_path.is_empty() {
            return Ok(Value::Null);
        }
        let meta = tokio::fs::metadata(file_path)
            .await
            .map_err(|e| format!("无法读取封面文件: {e}"))?;
        if meta.len() > 8 * 1024 * 1024 {
            return Err("封面图片不能超过 8 MiB".into());
        }
        let bytes = tokio::fs::read(file_path).await.map_err(|e| e.to_string())?;
        let mime = sniff_image_mime(&bytes)
            .ok_or_else(|| "不支持的图片格式，仅支持 JPG/PNG/WebP/GIF".to_string())?;
        let ext = match mime {
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "jpg",
        };
        let art_dir = self.user_data_dir.join("artwork");
        let _ = tokio::fs::create_dir_all(&art_dir).await;
        let fname = format!("{}.{ext}", &sha256_hex(&format!("{}:{}", file_path, bytes.len()))[..32]);
        let stored_ref = if tokio::fs::write(art_dir.join(&fname), &bytes).await.is_ok() {
            format!("artwork-file:{fname}")
        } else {
            format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            )
        };
        let data_url = format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        );
        let now = now_iso();
        if let Some(tid) = params.get("trackId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let _ = self.db.set_setting(&format!("music.track.artwork.{tid}"), &stored_ref, &now);
        } else if let Some(artist) = params.get("artist").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let _ = self
                .db
                .set_setting(&format!("music.artist.artwork.{}", sha256_hex(artist)), &stored_ref, &now);
        }
        Ok(Value::String(data_url))
    }

    pub async fn artist_artwork(&self, name: &str) -> Result<Value, String> {
        let clean = name.trim();
        if clean.is_empty() {
            return Ok(Value::Null);
        }
        let key = format!("music.artist.artwork.{}", sha256_hex(clean));
        if let Ok(Some(manual)) = self.db.get_setting(&key) {
            if let Some(data_url) = self.load_stored_artwork_value(&manual).await {
                return Ok(json!({ "url": data_url, "provider": "用户指定" }));
            }
        }
        Ok(self
            .fetch_online_artwork_cached(clean, "musicArtist")
            .await
            .unwrap_or(Value::Null))
    }

    pub async fn artwork(&self, track_id: &str) -> Result<Value, String> {
        let Some(track) = self.db.get_music_track(track_id).map_err(|e| e.to_string())? else {
            return Ok(Value::Null);
        };
        if let Ok(Some(manual)) = self.db.get_setting(&format!("music.track.artwork.{track_id}")) {
            if let Some(data_url) = self.load_stored_artwork_value(&manual).await {
                return Ok(Value::String(data_url));
            }
        }
        let path_str = track.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        if !path_str.to_ascii_lowercase().starts_with("http://")
            && !path_str.to_ascii_lowercase().starts_with("https://")
        {
            let p_clone = path_str.clone();
            let local_art = tokio::task::spawn_blocking(move || -> Option<String> {
                let p = Path::new(&p_clone);
                if let Ok(tagged) = Probe::open(p).and_then(|pr| pr.read()) {
                    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                        if let Some(pic) = tag.pictures().first() {
                            if !pic.data().is_empty() && pic.data().len() <= 8 * 1024 * 1024 {
                                // Strictly sniff magic bytes; never trust untrusted embedded pic.mime_type().
                                if let Some(mime) = sniff_image_mime(pic.data()) {
                                    return Some(format!(
                                        "data:{mime};base64,{}",
                                        base64::engine::general_purpose::STANDARD.encode(pic.data())
                                    ));
                                }
                            }
                        }
                    }
                }
                let dir = p.parent()?;
                let stem = p.with_extension("");
                let mut candidates = vec![
                    stem.with_extension("jpg"),
                    stem.with_extension("png"),
                    stem.with_extension("webp"),
                    dir.join("cover.jpg"),
                    dir.join("cover.png"),
                    dir.join("folder.jpg"),
                    dir.join("front.jpg"),
                ];
                for c in candidates.drain(..) {
                    if let Ok(meta) = std::fs::metadata(&c) {
                        if meta.is_file() && meta.len() <= 8 * 1024 * 1024 {
                            if let Ok(bytes) = std::fs::read(&c) {
                                if let Some(mime) = sniff_image_mime(&bytes) {
                                    return Some(format!(
                                        "data:{mime};base64,{}",
                                        base64::engine::general_purpose::STANDARD.encode(&bytes)
                                    ));
                                }
                            }
                        }
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();
            if let Some(url) = local_art {
                return Ok(Value::String(url));
            }
        }
        let term = format!(
            "{} {}",
            track.get("title").and_then(Value::as_str).unwrap_or(""),
            track.get("artist").and_then(Value::as_str).unwrap_or("")
        )
        .trim()
        .to_string();
        if let Some(v) = self.fetch_online_artwork_cached(&term, "song").await {
            if let Some(u) = v.get("url").and_then(Value::as_str) {
                return Ok(Value::String(u.to_string()));
            }
        }
        Ok(Value::Null)
    }

    pub async fn lyrics_info(&self, track_id: &str) -> Result<Value, String> {
        let Some(track) = self.db.get_music_track(track_id).map_err(|e| e.to_string())? else {
            return Ok(json!({ "kind": "not-found", "text": "" }));
        };
        let path_str = track.get("path").and_then(Value::as_str).unwrap_or("").to_string();
        let mut local_plain = String::new();
        let mut embedded_plain = String::new();

        if !path_str.to_ascii_lowercase().starts_with("http://")
            && !path_str.to_ascii_lowercase().starts_with("https://")
        {
            let lrc_path = track
                .get("lyricsPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(&path_str).with_extension("lrc"));
            if let Ok(meta) = tokio::fs::metadata(&lrc_path).await {
                if meta.is_file() && meta.len() <= 512 * 1024 {
                    if let Ok(bytes) = tokio::fs::read(&lrc_path).await {
                        let text = decode_lyrics_bytes(&bytes);
                        if synced_lrc_re().is_match(&text) {
                            let is_cue_file = track.get("cueStart").and_then(Value::as_f64).is_some()
                                && lrc_path.file_stem().and_then(|s| s.to_str())
                                    != track.get("title").and_then(Value::as_str);
                            return Ok(json!({
                                "kind": "synced",
                                "text": text,
                                "provider": "本地 LRC",
                                "timeBase": if is_cue_file { "file" } else { "track" }
                            }));
                        }
                        if !text.trim().is_empty() && !is_watermark_or_junk_lyrics(&text) {
                            local_plain = text.trim().to_string();
                        }
                    }
                }
            }

            let p_clone = path_str.clone();
            let embedded = tokio::task::spawn_blocking(move || -> Option<String> {
                let tagged = Probe::open(Path::new(&p_clone)).ok()?.read().ok()?;
                let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
                tag.get_string(&ItemKey::Lyrics).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
            })
            .await
            .ok()
            .flatten();
            if let Some(emb) = embedded {
                if synced_lrc_re().is_match(&emb) {
                    return Ok(json!({
                        "kind": "synced",
                        "text": emb,
                        "provider": "内嵌歌词",
                        "timeBase": "track"
                    }));
                }
                if !is_watermark_or_junk_lyrics(&emb) && emb.lines().filter(|l| !l.trim().is_empty()).count() >= 3 {
                    embedded_plain = emb;
                }
            }
        }

        if let Some(online) = self.fetch_online_lyrics_cached(&track).await {
            return Ok(online);
        }
        if !local_plain.is_empty() {
            return Ok(json!({ "kind": "plain", "text": local_plain, "provider": "本地歌词", "timeBase": "track" }));
        }
        if !embedded_plain.is_empty() {
            return Ok(json!({ "kind": "plain", "text": embedded_plain, "provider": "内嵌歌词", "timeBase": "track" }));
        }
        Ok(json!({ "kind": "not-found", "text": "" }))
    }

    fn online_cache_path(&self, sub_dir: &str, key_seed: &str) -> PathBuf {
        self.user_data_dir
            .join("cache")
            .join("music-online")
            .join(sub_dir)
            .join(format!("{}.json", sha256_hex(key_seed)))
    }

    async fn read_online_cache(&self, path: &Path) -> Option<Value> {
        let raw = tokio::fs::read_to_string(path).await.ok()?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        if v.get("expires").and_then(Value::as_u64).unwrap_or(0) > now_ms {
            v.get("value").cloned()
        } else {
            None
        }
    }

    async fn write_online_cache(&self, path: &Path, val: &Value, ttl_secs: u64) {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let payload = json!({ "expires": now_ms + ttl_secs * 1000, "value": val });
        if let Ok(s) = serde_json::to_string(&payload) {
            let _ = tokio::fs::write(path, s).await;
        }
    }

    async fn fetch_online_artwork_cached(&self, term: &str, entity: &str) -> Option<Value> {
        let clean = term.trim();
        if clean.is_empty() {
            return None;
        }
        let safe_entity = if entity == "musicArtist" { "album" } else { "song" };
        let sub = if entity == "musicArtist" { "artist" } else { "artwork" };
        let path = self.online_cache_path(sub, &format!("{entity}\0{clean}"));
        if let Some(cached) = self.read_online_cache(&path).await {
            return if cached.is_null() { None } else { Some(cached) };
        }
        let encoded: String = url::form_urlencoded::byte_serialize(clean.as_bytes()).collect();
        let url = format!("https://itunes.apple.com/search?term={encoded}&entity={safe_entity}&limit=5");
        let resp = match self
            .http
            .get(&url)
            .header("User-Agent", concat!("Free-New-Desk/", env!("CARGO_PKG_VERSION")))
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => {
                self.write_online_cache(&path, &Value::Null, 1800).await;
                return None;
            }
        };
        let payload_bytes = crate::ssrf_proxy::read_response_capped(resp, 1024 * 1024).await.ok()?;
        let payload: Value = serde_json::from_slice(&payload_bytes).ok()?;
        let Some(art100) = payload
            .get("results")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find_map(|r| r.get("artworkUrl100").and_then(Value::as_str)))
        else {
            self.write_online_cache(&path, &Value::Null, 3600).await;
            return None;
        };
        let art600 = art100.replace("100x100bb", "600x600bb");
        let parsed_art = url::Url::parse(&art600).ok()?;
        let host_ok = parsed_art.scheme() == "https"
            && parsed_art
                .host_str()
                .map(|h| {
                    let hl = h.to_ascii_lowercase();
                    hl == "mzstatic.com" || hl.ends_with(".mzstatic.com")
                })
                .unwrap_or(false);
        if !host_ok {
            return None;
        }
        let img_resp = self.http.get(&art600).timeout(Duration::from_secs(8)).send().await.ok()?;
        if !img_resp.status().is_success() {
            self.write_online_cache(&path, &Value::Null, 1800).await;
            return None;
        }
        let bytes = crate::ssrf_proxy::read_response_capped(img_resp, 4 * 1024 * 1024).await.ok()?;
        let mime = sniff_image_mime(&bytes)?;
        let out = json!({
            "url": format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)),
            "provider": "iTunes Search"
        });
        self.write_online_cache(&path, &out, 7 * 86400).await;
        Some(out)
    }

    async fn fetch_online_lyrics_cached(&self, track: &Value) -> Option<Value> {
        let (title, artist) = extract_title_artist(track);
        if title.is_empty() {
            return None;
        }
        let dur_bucket = track.get("duration").and_then(Value::as_f64).unwrap_or(0.0).round() as i64;
        let path = self.online_cache_path("lyrics-v2", &format!("{title}\0{artist}\0{dur_bucket}"));
        if let Some(cached) = self.read_online_cache(&path).await {
            return if cached.is_null() { None } else { Some(cached) };
        }
        let lrc_best = self.query_lrclib(track, &title, &artist).await;
        if let Some(ref b) = lrc_best {
            if b.get("kind").and_then(Value::as_str) == Some("synced")
                && b.get("score").and_then(Value::as_f64).unwrap_or(0.0) >= 0.85
            {
                self.write_online_cache(&path, b, 7 * 86400).await;
                return Some(b.clone());
            }
        }
        let ne_best = self.query_netease(track, &title, &artist).await;
        let chosen = match (lrc_best, ne_best) {
            (None, None) => None,
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (Some(a), Some(b)) => {
                let a_sync = a.get("kind").and_then(Value::as_str) == Some("synced");
                let b_sync = b.get("kind").and_then(Value::as_str) == Some("synced");
                if b_sync && !a_sync {
                    Some(b)
                } else if a_sync && !b_sync {
                    Some(a)
                } else if b.get("score").and_then(Value::as_f64).unwrap_or(0.0)
                    > a.get("score").and_then(Value::as_f64).unwrap_or(0.0)
                {
                    Some(b)
                } else {
                    Some(a)
                }
            }
        };
        if let Some(ref v) = chosen {
            self.write_online_cache(&path, v, 7 * 86400).await;
        } else {
            self.write_online_cache(&path, &Value::Null, 3600).await;
        }
        chosen
    }

    async fn query_lrclib(&self, track: &Value, title: &str, artist: &str) -> Option<Value> {
        let mut queries: Vec<String> = Vec::new();
        let mut push = |t: &str, a: Option<&str>| {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            ser.append_pair("track_name", t);
            if let Some(art) = a.filter(|s| !s.is_empty()) {
                ser.append_pair("artist_name", art);
            }
            let qs = ser.finish();
            if !queries.contains(&qs) {
                queries.push(qs);
            }
        };
        if !artist.is_empty() {
            push(title, Some(artist));
            let sa = strip_paren_suffix(artist);
            if !sa.is_empty() && sa != artist {
                push(title, Some(&sa));
            }
        }
        let st = strip_paren_suffix(title);
        if !st.is_empty() && st != title && !artist.is_empty() {
            push(&st, Some(artist));
        }
        push(if st.is_empty() { title } else { &st }, None);

        let mut best: Option<Value> = None;
        for qs in queries {
            let Ok(resp) = self
                .http
                .get(format!("https://lrclib.net/api/search?{qs}"))
                .header("User-Agent", concat!("Free-New-Desk/", env!("CARGO_PKG_VERSION")))
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(7))
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(Value::Array(rows)) = resp.json::<Value>().await else { continue };
            for row in rows {
                let score = score_lyrics_candidate(
                    track,
                    row.get("trackName").and_then(Value::as_str).unwrap_or(""),
                    row.get("artistName").and_then(Value::as_str).unwrap_or(""),
                    row.get("duration").and_then(Value::as_f64),
                );
                if score < 0.45 {
                    continue;
                }
                let synced = row.get("syncedLyrics").and_then(Value::as_str).unwrap_or("").trim();
                let plain = row.get("plainLyrics").and_then(Value::as_str).unwrap_or("").trim();
                let (kind, text) = if !synced.is_empty() && synced_lrc_re().is_match(synced) {
                    ("synced", synced)
                } else if !plain.is_empty() {
                    ("plain", plain)
                } else if row.get("instrumental").and_then(Value::as_bool) == Some(true) {
                    ("instrumental", "")
                } else {
                    continue;
                };
                let cand = json!({
                    "kind": kind,
                    "text": text,
                    "provider": "LRCLIB",
                    "timeBase": "track",
                    "score": score
                });
                let replace = match &best {
                    None => true,
                    Some(b) => {
                        let b_kind = b.get("kind").and_then(Value::as_str).unwrap_or("");
                        let b_score = b.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                        (kind == "synced" && b_kind != "synced") || (kind == b_kind && score > b_score)
                    }
                };
                if replace {
                    best = Some(cand);
                }
            }
            if best.as_ref().and_then(|b| b.get("kind")).and_then(Value::as_str) == Some("synced")
                && best.as_ref().and_then(|b| b.get("score")).and_then(Value::as_f64).unwrap_or(0.0) >= 0.85
            {
                break;
            }
        }
        best
    }

    async fn query_netease(&self, track: &Value, title: &str, artist: &str) -> Option<Value> {
        let clean_title = {
            let s = strip_paren_suffix(title);
            if s.is_empty() { title.to_string() } else { s }
        };
        let clean_artist = strip_paren_suffix(artist)
            .split(['&', '/', '／', '、', ',', '，', '+'])
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let mut terms = vec![format!("{clean_title} {clean_artist}").trim().to_string()];
        if !clean_artist.is_empty() {
            terms.push(clean_title.clone());
        }

        let mut best: Option<Value> = None;
        for term in terms {
            if term.is_empty() {
                continue;
            }
            let enc: String = url::form_urlencoded::byte_serialize(term.as_bytes()).collect();
            let Ok(s_resp) = self
                .http
                .get(format!("https://music.163.com/api/search/get/web?s={enc}&type=1&limit=6"))
                .header("User-Agent", BROWSER_UA)
                .header("Referer", "https://music.163.com/")
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(7))
                .send()
                .await
            else {
                continue;
            };
            if !s_resp.status().is_success() {
                continue;
            }
            let Ok(s_json) = s_resp.json::<Value>().await else { continue };
            let Some(songs) = s_json.get("result").and_then(|r| r.get("songs")).and_then(Value::as_array) else {
                continue;
            };
            let mut ranked: Vec<(i64, f64)> = songs
                .iter()
                .filter_map(|song| {
                    let id = song.get("id").and_then(Value::as_i64)?;
                    let name = song.get("name").and_then(Value::as_str).unwrap_or("");
                    let artists = song
                        .get("artists")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.get("name").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join(" & ")
                        })
                        .unwrap_or_default();
                    let dur = song.get("duration").and_then(Value::as_f64).map(|d| d / 1000.0);
                    let score = score_lyrics_candidate(track, name, &artists, dur);
                    if score >= 0.45 { Some((id, score)) } else { None }
                })
                .collect();
            ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

            for (song_id, score) in ranked.into_iter().take(3) {
                let Ok(l_resp) = self
                    .http
                    .get(format!("https://music.163.com/api/song/lyric?id={song_id}&lv=1&kv=1&tv=-1"))
                    .header("User-Agent", BROWSER_UA)
                    .header("Referer", "https://music.163.com/")
                    .header("Accept", "application/json")
                    .timeout(Duration::from_secs(7))
                    .send()
                    .await
                else {
                    continue;
                };
                if !l_resp.status().is_success() {
                    continue;
                }
                let Ok(l_json) = l_resp.json::<Value>().await else { continue };
                let raw_lrc = l_json
                    .get("lrc")
                    .and_then(|l| l.get("lyric"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if raw_lrc.is_empty() {
                    if l_json.get("nolyric").and_then(Value::as_bool) == Some(true)
                        || l_json.get("pureMusic").and_then(Value::as_bool) == Some(true)
                    {
                        if best.is_none() {
                            best = Some(json!({
                                "kind": "instrumental",
                                "text": "",
                                "provider": "网易云歌词",
                                "timeBase": "track",
                                "score": score
                            }));
                        }
                    }
                    continue;
                }
                let kind = if synced_lrc_re().is_match(raw_lrc) { "synced" } else { "plain" };
                let cand = json!({
                    "kind": kind,
                    "text": raw_lrc,
                    "provider": "网易云歌词",
                    "timeBase": "track",
                    "score": score
                });
                let replace = match &best {
                    None => true,
                    Some(b) => {
                        let b_kind = b.get("kind").and_then(Value::as_str).unwrap_or("");
                        let b_score = b.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                        (kind == "synced" && b_kind != "synced") || (kind == b_kind && score > b_score)
                    }
                };
                if replace {
                    best = Some(cand);
                }
                if best.as_ref().and_then(|b| b.get("kind")).and_then(Value::as_str) == Some("synced")
                    && best.as_ref().and_then(|b| b.get("score")).and_then(Value::as_f64).unwrap_or(0.0) >= 0.85
                {
                    return best;
                }
            }
            if best.as_ref().and_then(|b| b.get("kind")).and_then(Value::as_str) == Some("synced") {
                break;
            }
        }
        best
    }
}

fn percent_decode_path(p: &str) -> String {
    let mut bytes = Vec::with_capacity(p.len());
    let raw = p.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (
                (raw[i + 1] as char).to_digit(16),
                (raw[i + 2] as char).to_digit(16),
            ) {
                bytes.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn extract_title_artist(track: &Value) -> (String, String) {
    let mut title = sanitize_music_text(track.get("title").and_then(Value::as_str).unwrap_or(""));
    let mut artist = sanitize_music_text(track.get("artist").and_then(Value::as_str).unwrap_or(""));
    if artist.is_empty() && title.contains('-') {
        if let Some((a, t)) = title.split_once('-') {
            let ca = sanitize_music_text(a);
            let ct = sanitize_music_text(t);
            if !ca.is_empty() && !ct.is_empty() {
                artist = ca;
                title = ct;
            }
        }
    }
    (title, artist)
}

fn score_lyrics_candidate(track: &Value, cand_title: &str, cand_artist: &str, cand_dur: Option<f64>) -> f64 {
    let (raw_title, raw_artist) = extract_title_artist(track);
    let a_title = normalize_match_text(&raw_title);
    let b_title = normalize_match_text(&sanitize_music_text(cand_title));
    if a_title.is_empty() || b_title.is_empty() {
        return 0.0;
    }
    let title_score = if a_title == b_title {
        0.6
    } else if a_title.contains(&b_title) || b_title.contains(&a_title) {
        0.42
    } else {
        let a_short = normalize_match_text(&strip_paren_suffix(&raw_title));
        let b_short = normalize_match_text(&strip_paren_suffix(&sanitize_music_text(cand_title)));
        if !a_short.is_empty()
            && !b_short.is_empty()
            && (a_short == b_short || a_short.contains(&b_short) || b_short.contains(&a_short))
        {
            0.4
        } else {
            0.0
        }
    };
    if title_score == 0.0 {
        return 0.0;
    }
    let mut artist_score = 0.0f64;
    let b_artist = normalize_match_text(&sanitize_music_text(cand_artist));
    if raw_artist.is_empty() {
        artist_score = 0.2;
    } else if !b_artist.is_empty() {
        for tok in raw_artist.split(['&', '/', '／', '、', ',', '，', '+']) {
            for cand_tok in [tok, &strip_paren_suffix(tok)] {
                let nt = normalize_match_text(cand_tok);
                if nt.is_empty() {
                    continue;
                }
                if nt == b_artist {
                    artist_score = artist_score.max(0.35);
                } else if b_artist.contains(&nt) || nt.contains(&b_artist) {
                    artist_score = artist_score.max(0.25);
                }
            }
        }
    }
    let mut dur_score = 0.0f64;
    let track_dur = track.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    if let Some(cd) = cand_dur {
        if track_dur > 0.0 && cd > 0.0 {
            let diff = (track_dur - cd).abs();
            if diff <= 4.0 {
                dur_score = 0.15;
            } else if diff <= 12.0 {
                dur_score = 0.08;
            } else if diff > (track_dur * 0.35).max(40.0) {
                dur_score = -0.2;
            }
        }
    }
    ((title_score + artist_score + dur_score).max(0.0) * 1000.0).round() / 1000.0
}
