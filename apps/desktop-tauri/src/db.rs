use base64::Engine as _;
use chrono::Utc;
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock, RwLock};
use thiserror::Error;

pub const VOD_FAVORITES_KEY: &str = "vod.favorites";
pub const VOD_FAVORITES_RECOVERY_KEY: &str = "vod.favorites.recovery";
pub const FAVORITES_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Database lock poisoned")]
    Lock,
    #[error("{0}")]
    Validation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRow {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub video_id: String,
    pub video_name: String,
    pub episode_name: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episodes: Option<Vec<Value>>,
    pub position: f64,
    pub duration: f64,
    pub played_at: String,
}

#[derive(Default)]
struct L1Cache {
    sources: Option<Vec<Value>>,
    source_health: Option<Vec<Value>>,
    live_sources: Option<Vec<Value>>,
    live_favorites: Option<Vec<Value>>,
    reservations: Option<Vec<Value>>,
    music_sources: Option<Vec<Value>>,
    public_settings: Option<HashMap<String, String>>,
}

pub struct AppDatabase {
    conn: Mutex<Connection>,
    l1: RwLock<L1Cache>,
}

fn is_valid_live_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn derive_trust_for_kind(kind: &str) -> &'static str {
    match kind {
        "T3_JS" | "T3_JAR" | "T3_PY" | "T4_CATVOD" | "PLUGIN" => "C",
        _ => "A",
    }
}

fn escape_sql_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn normalize_media_title(raw_title: &str) -> String {
    static BRACKET_RE: OnceLock<regex::Regex> = OnceLock::new();
    static SUFFIX_RE: OnceLock<regex::Regex> = OnceLock::new();
    static SPACE_RE: OnceLock<regex::Regex> = OnceLock::new();
    let bracket_re = BRACKET_RE.get_or_init(|| {
        regex::Regex::new(r"[【\[\(（][^】\]\)）]{1,24}[】\]\)）]").expect("bracket regex")
    });
    let suffix_re = SUFFIX_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?:\s*[-·_:|/]?\s*(?:第[0-9一二三四五六七八九十百]+[季部集话期]|S\d{1,2}(?:E\d{1,3})?|(?:4K|8K|2160P|1080P|720P|HDR10\+?|HDR|DV|Dolby|杜比视界|杜比|蓝光|原盘|原画|超清|高清|标清|臻彩|高帧|60FPS|60帧|REMUX|ISO|HD|BD|TC|TS|抢先|未删减|导演剪辑|加长|修复|高码率|国粤双语|国语|粤语|英语|中字|中英双字|双语|字幕|特效字幕)版?|全\d+集|更新至\d+集))+$",
        )
        .expect("suffix regex")
    });
    let space_re = SPACE_RE.get_or_init(|| regex::Regex::new(r"\s+").expect("space regex"));

    let step1 = bracket_re.replace_all(raw_title.trim(), " ");
    let step2 = suffix_re.replace(step1.trim(), "");
    let step3 = space_re.replace_all(step2.trim(), " ");
    let cleaned = step3.trim_matches(|c: char| matches!(c, ' ' | '-' | '·' | '_' | ':' | '：' | '|' | '/'));
    if cleaned.is_empty() {
        raw_title.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

pub fn skip_memory_key(raw_title: &str) -> String {
    let base = normalize_media_title(raw_title).to_lowercase();
    let stripped: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
    if stripped.is_empty() {
        raw_title.trim().to_lowercase()
    } else {
        stripped
    }
}

pub fn extract_episode_number(name: &str) -> Option<u32> {
    static EP_RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = EP_RE.get_or_init(|| {
        regex::Regex::new(r"(?:第\s*0*(\d+)|[Ee]\s*0*(\d+)|\b0*(\d{1,4})\b)").expect("ep regex")
    });
    let caps = re.captures(name)?;
    let num_str = caps
        .get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))?
        .as_str();
    num_str.parse::<u32>().ok().filter(|&n| n > 0)
}

fn is_config_center_source(name: &str, id: &str, endpoint: &str) -> bool {
    let joined = format!("{name} {id} {endpoint}").to_ascii_lowercase();
    joined.contains("配置中心")
        || joined.contains("设置中心")
        || joined.contains("fishconfig")
        || joined.contains("wexconfig")
        || joined.contains("设置|中心")
        || joined.contains("设置｜中心")
        || joined.contains("设置·中心")
}

fn smart_kind_rank(kind: &str) -> i32 {
    match kind {
        "T1_JSON" | "T0_XML" | "T4_EXT" => 0,
        "T3_JAR" => 1,
        "T3_JS" | "T4_CATVOD" => 2,
        "T3_XYQ" | "T3_XBPQ" | "DRIVE_ALIST" => 3,
        _ => 4,
    }
}

fn strip_leading_decor(value: &str) -> String {
    let trimmed = value
        .trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(c, '|' | '┆' | '｜' | '·' | '-' | '_' | '[' | ']' | '【' | '】' | '⭐' | '★' | '☆' | '🎬' | '📺' | '🔥' | '💎' | '❤' | '♥' | '\u{fe0f}' | '\u{200d}')
                || (!c.is_alphanumeric() && (c as u32) > 0x2000 && !('\u{4e00}'..='\u{9fff}').contains(&c))
        })
        .trim();
    if trimmed.is_empty() {
        value.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_string_record(raw: Option<&str>) -> Option<Map<String, Value>> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(text).ok()?;
    let obj = val.as_object()?;
    let mut out = Map::new();
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            out.insert(k.clone(), Value::String(s.to_string()));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_string_array(raw: Option<&str>) -> Option<Vec<Value>> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(text).ok()?;
    let arr = val.as_array()?;
    let out: Vec<Value> = arr
        .iter()
        .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
        .collect();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn map_music_track_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let metadata_json: Option<String> = row.get("metadata_json")?;
    let mut obj = Map::new();
    if let Some(meta_str) = metadata_json.as_deref() {
        if let Ok(Value::Object(meta_map)) = serde_json::from_str::<Value>(meta_str) {
            for (k, v) in meta_map {
                if !v.is_null() {
                    obj.insert(k, v);
                }
            }
        }
    }
    let id: String = row.get("id")?;
    let source_id: String = row.get("source_id")?;
    let path: String = row.get("path")?;
    let relative_path: String = row.get("relative_path")?;
    let title: String = row.get("title")?;
    let artist: String = row.get("artist")?;
    let album: String = row.get("album")?;
    let duration: Option<f64> = row.get("duration")?;
    let format: String = row.get("format")?;
    let size: Option<i64> = row.get("size")?;
    let modified_at: Option<String> = row.get("modified_at")?;
    let etag: Option<String> = row.get("etag")?;
    let cover: Option<String> = row.get("cover")?;
    let lyrics_path: Option<String> = row.get("lyrics_path")?;
    let cue_file: Option<String> = row.get("cue_file")?;
    let cue_track: Option<i64> = row.get("cue_track")?;
    let cue_start: Option<f64> = row.get("cue_start")?;
    let cue_end: Option<f64> = row.get("cue_end")?;
    let favorite: i64 = row.get("favorite")?;
    let available: i64 = row.get("available")?;

    obj.insert("id".into(), Value::String(id));
    obj.insert("sourceId".into(), Value::String(source_id));
    obj.insert("path".into(), Value::String(path));
    obj.insert("relativePath".into(), Value::String(relative_path));
    obj.insert("title".into(), Value::String(title));
    obj.insert("artist".into(), Value::String(artist));
    obj.insert("album".into(), Value::String(album));
    obj.insert("format".into(), Value::String(format));
    obj.insert("favorite".into(), Value::Bool(favorite == 1));
    obj.insert("available".into(), Value::Bool(available == 1));
    if let Some(v) = duration {
        obj.insert("duration".into(), json!(v));
    }
    if let Some(v) = size {
        obj.insert("size".into(), json!(v));
    }
    if let Some(v) = modified_at.filter(|s| !s.is_empty()) {
        obj.insert("modifiedAt".into(), Value::String(v));
    }
    if let Some(v) = etag.filter(|s| !s.is_empty()) {
        obj.insert("etag".into(), Value::String(v));
    }
    if let Some(v) = cover.filter(|s| !s.is_empty()) {
        obj.insert("cover".into(), Value::String(v));
    }
    if let Some(v) = lyrics_path.filter(|s| !s.is_empty()) {
        obj.insert("lyricsPath".into(), Value::String(v));
    }
    if let Some(v) = cue_file.filter(|s| !s.is_empty()) {
        obj.insert("cueFile".into(), Value::String(v));
    }
    if let Some(v) = cue_track {
        obj.insert("cueTrack".into(), json!(v));
    }
    if let Some(v) = cue_start {
        obj.insert("cueStart".into(), json!(v));
    }
    if let Some(v) = cue_end {
        obj.insert("cueEnd".into(), json!(v));
    }
    Ok(Value::Object(obj))
}

fn fav_identity(source_id: &str, video_id: &str) -> String {
    serde_json::to_string(&(source_id, video_id)).unwrap_or_else(|_| format!("{source_id}\0{video_id}"))
}

fn is_valid_vod_favorite(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    let sid = obj.get("sourceId").and_then(Value::as_str).unwrap_or("");
    let vid = obj.get("videoId").and_then(Value::as_str).unwrap_or("");
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
    !sid.is_empty() && !vid.is_empty() && !name.is_empty() && !sid.contains('\0') && !vid.contains('\0')
}

impl AppDatabase {
    /// Opens existing Free New Desk `app.db` (Schema v16 compatible) with low-latency WAL + mmap pragmas.
    pub fn open(db_path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "cache_size", -16384)?;
        conn.pragma_update(None, "mmap_size", 67_108_864i64)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Self::ensure_core_tables(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            l1: RwLock::new(L1Cache::default()),
        })
    }

    pub fn invalidate_l1(&self) {
        if let Ok(mut guard) = self.l1.write() {
            *guard = L1Cache::default();
        }
    }

    pub fn warm_l1(&self) {
        let _ = self.list_sources();
        let _ = self.list_source_health();
        let _ = self.list_live_sources();
        let _ = self.list_live_favorites();
        let _ = self.list_reservations();
        let _ = self.list_music_sources();
        let _ = self.list_public_settings();
    }

    fn ensure_core_tables(conn: &Connection) -> Result<(), DbError> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS app_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sources (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                endpoint TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                trust TEXT NOT NULL DEFAULT 'A',
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS playback_history (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL,
                source_name TEXT NOT NULL,
                video_id TEXT NOT NULL,
                video_name TEXT NOT NULL,
                episode_name TEXT NOT NULL,
                url TEXT NOT NULL DEFAULT '',
                played_at TEXT NOT NULL DEFAULT '',
                flag TEXT,
                episode_id TEXT,
                poster TEXT,
                episodes_json TEXT,
                position REAL DEFAULT 0,
                duration REAL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS live_sources (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                endpoint TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                epg TEXT,
                logo TEXT,
                headers_json TEXT,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS epg_programs (
                live_source_id TEXT NOT NULL,
                channel_id TEXT NOT NULL,
                title TEXT NOT NULL,
                start TEXT NOT NULL,
                stop TEXT NOT NULL,
                description TEXT,
                PRIMARY KEY(live_source_id, channel_id, start, title)
            );
            CREATE INDEX IF NOT EXISTS idx_epg_programs_window ON epg_programs(live_source_id, start, stop);
            CREATE TABLE IF NOT EXISTS source_health (
                source_id TEXT PRIMARY KEY,
                ok INTEGER NOT NULL,
                latency_ms INTEGER NOT NULL,
                checked_at TEXT NOT NULL,
                score INTEGER NOT NULL,
                message TEXT
            );
            CREATE TABLE IF NOT EXISTS reservations (
                id TEXT PRIMARY KEY,
                live_source_id TEXT NOT NULL,
                channel_id TEXT NOT NULL,
                channel_name TEXT NOT NULL,
                program_title TEXT NOT NULL,
                start TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS live_favorites (
                live_source_id TEXT NOT NULL,
                channel_id TEXT NOT NULL,
                channel_name TEXT NOT NULL,
                group_name TEXT NOT NULL,
                url TEXT NOT NULL,
                urls_json TEXT NOT NULL,
                logo TEXT,
                tvg_id TEXT,
                created_at TEXT NOT NULL,
                PRIMARY KEY(live_source_id, channel_id)
            );
            CREATE TABLE IF NOT EXISTS music_sources (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                root TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                credential_ref TEXT,
                last_scanned_at TEXT,
                scan_state TEXT,
                message TEXT
            );
            CREATE TABLE IF NOT EXISTS music_tracks (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL,
                path TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL DEFAULT '',
                album TEXT NOT NULL DEFAULT '',
                duration REAL,
                format TEXT NOT NULL,
                size INTEGER,
                modified_at TEXT,
                etag TEXT,
                cover TEXT,
                lyrics_path TEXT,
                cue_file TEXT,
                cue_track INTEGER,
                cue_start REAL,
                cue_end REAL,
                favorite INTEGER NOT NULL DEFAULT 0,
                available INTEGER NOT NULL DEFAULT 1,
                metadata_json TEXT,
                scan_generation TEXT,
                UNIQUE(source_id, relative_path),
                FOREIGN KEY(source_id) REFERENCES music_sources(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_music_tracks_source ON music_tracks(source_id, available, title COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_music_tracks_artist ON music_tracks(artist COLLATE NOCASE);
            CREATE INDEX IF NOT EXISTS idx_music_tracks_album ON music_tracks(album COLLATE NOCASE);
            CREATE TABLE IF NOT EXISTS config_snapshots (
                snapshot_id TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                content_digest TEXT NOT NULL,
                source_url TEXT,
                final_url TEXT,
                shell TEXT NOT NULL,
                encrypted_payload TEXT NOT NULL,
                imported_at TEXT NOT NULL,
                import_group_id TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_config_snapshots_group ON config_snapshots(import_group_id);
            "#,
        )?;
        // Ensure all v16 columns exist on older databases
        for (col, def) in [
            ("ext", "TEXT"),
            ("jar", "TEXT"),
            ("headers_json", "TEXT"),
            ("searchable", "INTEGER NOT NULL DEFAULT 1"),
            ("categories_json", "TEXT"),
            ("play_url", "TEXT"),
            ("player_type", "INTEGER"),
            ("config_shell", "TEXT"),
            ("config_revision", "TEXT"),
            ("type4_dialect", "TEXT"),
            ("import_group_id", "TEXT"),
            ("source_label", "TEXT"),
            ("imported_at", "TEXT"),
            ("sort_order", "INTEGER"),
        ] {
            Self::ensure_column(conn, "sources", col, def)?;
        }
        for (col, def) in [
            ("success_count", "INTEGER NOT NULL DEFAULT 0"),
            ("failure_count", "INTEGER NOT NULL DEFAULT 0"),
            ("last_success", "TEXT"),
            ("last_failure", "TEXT"),
            ("failure_reason", "TEXT"),
            ("compatibility_stage", "TEXT"),
            ("retryable", "INTEGER"),
            ("evidence_json", "TEXT"),
        ] {
            Self::ensure_column(conn, "source_health", col, def)?;
        }
        for (col, def) in [
            ("headers_json", "TEXT"),
            ("origin", "TEXT"),
            ("source_label", "TEXT"),
            ("imported_at", "TEXT"),
            ("import_group_id", "TEXT"),
        ] {
            Self::ensure_column(conn, "live_sources", col, def)?;
        }
        for (col, def) in [
            ("url", "TEXT NOT NULL DEFAULT ''"),
            ("played_at", "TEXT NOT NULL DEFAULT ''"),
            ("flag", "TEXT"),
            ("episode_id", "TEXT"),
            ("poster", "TEXT"),
            ("episodes_json", "TEXT"),
            ("position", "REAL DEFAULT 0"),
            ("duration", "REAL DEFAULT 0"),
        ] {
            Self::ensure_column(conn, "playback_history", col, def)?;
        }
        Self::ensure_column(conn, "music_sources", "credential_ref", "TEXT")?;
        for (col, def) in [
            ("etag", "TEXT"),
            ("cue_file", "TEXT"),
            ("cue_track", "INTEGER"),
            ("cue_start", "REAL"),
            ("cue_end", "REAL"),
            ("metadata_json", "TEXT"),
            ("scan_generation", "TEXT"),
        ] {
            Self::ensure_column(conn, "music_tracks", col, def)?;
        }
        Self::migrate_legacy_history_table(conn)?;
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_playback_history_played_at ON playback_history(played_at DESC)",
            [],
        )?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS skip_memory (
                title_key TEXT PRIMARY KEY,
                display_title TEXT NOT NULL,
                intro_ms INTEGER NOT NULL DEFAULT 0,
                outro_ms INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS subtitle_bindings (
                binding_key TEXT PRIMARY KEY,
                file_path TEXT NOT NULL,
                file_name TEXT NOT NULL,
                source TEXT NOT NULL DEFAULT 'local',
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO app_migrations(version, applied_at) VALUES(17, datetime('now'))",
            [],
        )?;
        Ok(())
    }

    fn migrate_legacy_history_table(conn: &Connection) -> Result<(), DbError> {
        let mut stmt = conn.prepare("PRAGMA table_info(playback_history)")?;
        let has_blocking_updated_at = stmt
            .query_map([], |row| {
                let name: String = row.get(1)?;
                let notnull: i64 = row.get(3)?;
                let dflt: Option<String> = row.get(4)?;
                Ok((name, notnull, dflt))
            })?
            .filter_map(Result::ok)
            .any(|(name, notnull, dflt)| name == "updated_at" && notnull == 1 && dflt.is_none());
        drop(stmt);
        if !has_blocking_updated_at {
            return Ok(());
        }
        conn.execute_batch(
            r#"
            BEGIN IMMEDIATE;
            CREATE TABLE playback_history_v180 (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL,
                source_name TEXT NOT NULL,
                video_id TEXT NOT NULL,
                video_name TEXT NOT NULL,
                episode_name TEXT NOT NULL,
                url TEXT NOT NULL DEFAULT '',
                played_at TEXT NOT NULL DEFAULT '',
                flag TEXT,
                episode_id TEXT,
                poster TEXT,
                episodes_json TEXT,
                position REAL DEFAULT 0,
                duration REAL DEFAULT 0
            );
            INSERT INTO playback_history_v180(
                id, source_id, source_name, video_id, video_name, episode_name,
                url, played_at, flag, episode_id, poster, episodes_json, position, duration
            )
            SELECT
                id, source_id, source_name, video_id, video_name, episode_name,
                COALESCE(url, ''),
                CASE WHEN COALESCE(played_at, '') <> '' THEN played_at ELSE COALESCE(updated_at, '') END,
                flag, episode_id, poster, episodes_json,
                COALESCE(position, 0), COALESCE(duration, 0)
            FROM playback_history;
            DROP TABLE playback_history;
            ALTER TABLE playback_history_v180 RENAME TO playback_history;
            CREATE INDEX IF NOT EXISTS idx_playback_history_played_at ON playback_history(played_at DESC);
            COMMIT;
            "#,
        )?;
        Ok(())
    }

    fn ensure_column(conn: &Connection, table: &str, col: &str, col_def: &str) -> Result<(), DbError> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == col);
        if !exists {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {col_def}"), [])?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let version: Option<i64> = conn
            .query_row("SELECT MAX(version) FROM app_migrations", [], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(version.unwrap_or(0))
    }

    // ─── Settings ────────────────────────────────────────────────────────────────

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let value = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |row| row.get(0))
            .optional()?;
        Ok(value)
    }

    pub fn set_setting(&self, key: &str, value: &str, now: &str) -> Result<(), DbError> {
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key, value, now],
            )?;
        }
        if let Ok(mut guard) = self.l1.write() {
            guard.public_settings = None;
        }
        Ok(())
    }

    pub fn list_public_settings(&self) -> Result<HashMap<String, String>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.public_settings {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut map = HashMap::new();
        for item in rows {
            let (k, v) = item?;
            if k.starts_with("music.credential.")
                || k == "update.credential.github"
                || k == "favorites.vod"
                || k == "favorites.vod.recovery"
                || k == VOD_FAVORITES_KEY
                || k == VOD_FAVORITES_RECOVERY_KEY
                || k == "live.playlistCleanupQueue"
            {
                continue;
            }
            map.insert(k, v);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.public_settings = Some(map.clone());
        }
        Ok(map)
    }

    pub fn list_credential_entries(&self) -> Result<Vec<(String, String)>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT key, value FROM settings WHERE key = 'update.credential.github' OR key LIKE 'music.credential.%'",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ─── VOD Sources & Health (with L1 Index) ───────────────────────────────────

    pub fn list_sources(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.sources {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut hstmt = conn.prepare("SELECT source_id, ok, score FROM source_health")?;
        let mut health_map: HashMap<String, (bool, i64)> = HashMap::new();
        for row in hstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? == 1, r.get::<_, i64>(2)?)))? {
            let (id, ok, score) = row?;
            health_map.insert(id, (ok, score));
        }
        drop(hstmt);

        let mut stmt = conn.prepare(
            "SELECT id, name, kind, endpoint, enabled, trust, ext, jar, headers_json, searchable, categories_json,
                    play_url, player_type, config_shell, config_revision, type4_dialect,
                    import_group_id, source_label, imported_at, sort_order
             FROM sources",
        )?;
        let mut list: Vec<Value> = Vec::new();
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let endpoint: String = row.get(3)?;
            let enabled: i64 = row.get(4)?;
            let trust: String = row.get(5)?;
            let ext: Option<String> = row.get(6)?;
            let jar: Option<String> = row.get(7)?;
            let headers_json: Option<String> = row.get(8)?;
            let searchable: i64 = row.get(9)?;
            let categories_json: Option<String> = row.get(10)?;
            let play_url: Option<String> = row.get(11)?;
            let player_type: Option<i64> = row.get(12)?;
            let config_shell: Option<String> = row.get(13)?;
            let config_revision: Option<String> = row.get(14)?;
            let type4_dialect: Option<String> = row.get(15)?;
            let import_group_id: Option<String> = row.get(16)?;
            let source_label: Option<String> = row.get(17)?;
            let imported_at: Option<String> = row.get(18)?;
            let sort_order: Option<i64> = row.get(19)?;

            let mut obj = Map::new();
            obj.insert("id".into(), Value::String(id));
            obj.insert("name".into(), Value::String(name));
            obj.insert("kind".into(), Value::String(kind));
            obj.insert("endpoint".into(), Value::String(endpoint));
            obj.insert("enabled".into(), Value::Bool(enabled == 1));
            obj.insert("trust".into(), Value::String(trust));
            obj.insert("searchable".into(), Value::Bool(searchable != 0));
            if let Some(v) = ext.filter(|s| !s.is_empty()) {
                obj.insert("ext".into(), Value::String(v));
            }
            if let Some(v) = jar.filter(|s| !s.is_empty()) {
                obj.insert("jar".into(), Value::String(v));
            }
            if let Some(h) = parse_string_record(headers_json.as_deref()) {
                obj.insert("headers".into(), Value::Object(h));
            }
            if let Some(c) = parse_string_array(categories_json.as_deref()) {
                obj.insert("categories".into(), Value::Array(c));
            }
            if let Some(v) = play_url.filter(|s| !s.is_empty()) {
                obj.insert("playUrl".into(), Value::String(v));
            }
            if let Some(v) = player_type {
                obj.insert("playerType".into(), json!(v));
            }
            if let Some(v) = config_shell.filter(|s| !s.is_empty()) {
                obj.insert("configShell".into(), Value::String(v));
            }
            if let Some(v) = config_revision.filter(|s| !s.is_empty()) {
                obj.insert("configRevision".into(), Value::String(v));
            }
            if let Some(v) = type4_dialect.filter(|s| !s.is_empty()) {
                obj.insert("type4Dialect".into(), Value::String(v));
            }
            if let Some(v) = import_group_id.filter(|s| !s.is_empty()) {
                obj.insert("importGroupId".into(), Value::String(v));
            }
            if let Some(v) = source_label.filter(|s| !s.is_empty()) {
                obj.insert("sourceLabel".into(), Value::String(v));
            }
            if let Some(v) = imported_at.filter(|s| !s.is_empty()) {
                obj.insert("importedAt".into(), Value::String(v));
            }
            if let Some(v) = sort_order {
                obj.insert("sortOrder".into(), json!(v));
            }
            Ok(Value::Object(obj))
        })?;
        for r in rows {
            list.push(r?);
        }
        drop(stmt);
        drop(conn);

        // Sort identically to DataService.sortSourcesForDisplay
        let mut group_newest: HashMap<String, String> = HashMap::new();
        for s in &list {
            let g = s.get("importGroupId").and_then(Value::as_str).unwrap_or("").to_string();
            let ts = s.get("importedAt").and_then(Value::as_str).unwrap_or("").to_string();
            let entry = group_newest.entry(g).or_default();
            if ts > *entry {
                *entry = ts;
            }
        }
        list.sort_by(|a, b| {
            let ga = a.get("importGroupId").and_then(Value::as_str).unwrap_or("");
            let gb = b.get("importGroupId").and_then(Value::as_str).unwrap_or("");
            if ga != gb {
                if ga.is_empty() {
                    return std::cmp::Ordering::Greater;
                }
                if gb.is_empty() {
                    return std::cmp::Ordering::Less;
                }
                let ta = group_newest.get(ga).map(String::as_str).unwrap_or("");
                let tb = group_newest.get(gb).map(String::as_str).unwrap_or("");
                if ta != tb {
                    return tb.cmp(ta);
                }
                return ga.cmp(gb);
            }
            let ao = a.get("sortOrder").and_then(Value::as_i64);
            let bo = b.get("sortOrder").and_then(Value::as_i64);
            match (ao, bo) {
                (Some(x), Some(y)) if x != y => return x.cmp(&y),
                (Some(_), None) => return std::cmp::Ordering::Less,
                (None, Some(_)) => return std::cmp::Ordering::Greater,
                (None, None) => {
                    let ida = a.get("id").and_then(Value::as_str).unwrap_or("");
                    let idb = b.get("id").and_then(Value::as_str).unwrap_or("");
                    let na = a.get("name").and_then(Value::as_str).unwrap_or("");
                    let nb = b.get("name").and_then(Value::as_str).unwrap_or("");
                    let ea = a.get("endpoint").and_then(Value::as_str).unwrap_or("");
                    let eb = b.get("endpoint").and_then(Value::as_str).unwrap_or("");
                    let ca = i32::from(is_config_center_source(na, ida, ea));
                    let cb = i32::from(is_config_center_source(nb, idb, eb));
                    if ca != cb {
                        return cb.cmp(&ca);
                    }
                    let ha = health_map.get(ida);
                    let hb = health_map.get(idb);
                    let hra = ha.map(|(ok, _)| if *ok { 2 } else { 0 }).unwrap_or(1);
                    let hrb = hb.map(|(ok, _)| if *ok { 2 } else { 0 }).unwrap_or(1);
                    if hra != hrb {
                        return hrb.cmp(&hra);
                    }
                    let sa = ha.map(|(_, s)| *s).unwrap_or(-1);
                    let sb = hb.map(|(_, s)| *s).unwrap_or(-1);
                    if sa != sb {
                        return sb.cmp(&sa);
                    }
                    let ka = smart_kind_rank(a.get("kind").and_then(Value::as_str).unwrap_or(""));
                    let kb = smart_kind_rank(b.get("kind").and_then(Value::as_str).unwrap_or(""));
                    if ka != kb {
                        return ka.cmp(&kb);
                    }
                }
                _ => {}
            }
            let na = strip_leading_decor(a.get("name").and_then(Value::as_str).unwrap_or("")).to_lowercase();
            let nb = strip_leading_decor(b.get("name").and_then(Value::as_str).unwrap_or("")).to_lowercase();
            na.cmp(&nb).then_with(|| {
                let ida = a.get("id").and_then(Value::as_str).unwrap_or("");
                let idb = b.get("id").and_then(Value::as_str).unwrap_or("");
                ida.cmp(idb)
            })
        });

        if let Ok(mut guard) = self.l1.write() {
            guard.sources = Some(list.clone());
        }
        Ok(list)
    }

    pub fn get_source(&self, id: &str) -> Result<Option<Value>, DbError> {
        let all = self.list_sources()?;
        Ok(all
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id)))
    }

    fn bind_and_upsert_source_stmt(stmt: &mut rusqlite::Statement<'_>, source: &Value, now: &str) -> Result<String, DbError> {
        let id = source
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::Validation("来源缺少有效 id".into()))?;
        let name = source.get("name").and_then(Value::as_str).unwrap_or(id);
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("T1_JSON");
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let enabled = i64::from(source.get("enabled").and_then(Value::as_bool).unwrap_or(true));
        // Always derive trust server-side from source kind so renderer cannot forge trust="A" on executable kinds.
        let trust = derive_trust_for_kind(kind);
        let ext = source.get("ext").and_then(Value::as_str);
        let jar = source.get("jar").and_then(Value::as_str);
        let headers_json = source
            .get("headers")
            .filter(|v| v.is_object())
            .and_then(|v| serde_json::to_string(v).ok());
        let searchable = i64::from(source.get("searchable").and_then(Value::as_bool) != Some(false));
        let categories_json = source
            .get("categories")
            .filter(|v| v.is_array())
            .and_then(|v| serde_json::to_string(v).ok());
        let play_url = source.get("playUrl").and_then(Value::as_str);
        let player_type = source.get("playerType").and_then(Value::as_i64);
        let config_shell = source.get("configShell").and_then(Value::as_str);
        let config_revision = source.get("configRevision").and_then(Value::as_str);
        let type4_dialect = source.get("type4Dialect").and_then(Value::as_str);
        let import_group_id = source.get("importGroupId").and_then(Value::as_str);
        let source_label = source.get("sourceLabel").and_then(Value::as_str);
        let imported_at = source.get("importedAt").and_then(Value::as_str);
        let sort_order = source.get("sortOrder").and_then(Value::as_i64);

        stmt.execute(params![
            id, name, kind, endpoint, enabled, trust, ext, jar, headers_json, searchable,
            categories_json, play_url, player_type, config_shell, config_revision, type4_dialect,
            import_group_id, source_label, imported_at, sort_order, now
        ])?;
        Ok(id.to_string())
    }

    const UPSERT_SOURCE_SQL: &'static str = "INSERT INTO sources(
        id, name, kind, endpoint, enabled, trust, ext, jar, headers_json, searchable,
        categories_json, play_url, player_type, config_shell, config_revision, type4_dialect,
        import_group_id, source_label, imported_at, sort_order, updated_at
     ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
     ON CONFLICT(id) DO UPDATE SET
        name=excluded.name, kind=excluded.kind, endpoint=excluded.endpoint, enabled=excluded.enabled,
        trust=excluded.trust, ext=excluded.ext, jar=excluded.jar, headers_json=excluded.headers_json,
        searchable=excluded.searchable, categories_json=excluded.categories_json, play_url=excluded.play_url,
        player_type=excluded.player_type, config_shell=excluded.config_shell, config_revision=excluded.config_revision,
        type4_dialect=excluded.type4_dialect, import_group_id=excluded.import_group_id,
        source_label=excluded.source_label, imported_at=excluded.imported_at,
        sort_order=COALESCE(excluded.sort_order, sources.sort_order), updated_at=excluded.updated_at";

    pub fn save_source(&self, source: &Value) -> Result<Value, DbError> {
        let now = now_iso();
        let id = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            let mut stmt = conn.prepare(Self::UPSERT_SOURCE_SQL)?;
            Self::bind_and_upsert_source_stmt(&mut stmt, source, &now)?
        };
        self.invalidate_l1();
        Ok(self.get_source(&id)?.unwrap_or_else(|| source.clone()))
    }

    pub fn save_sources_bulk(&self, sources: &[Value]) -> Result<(), DbError> {
        if sources.is_empty() {
            return Ok(());
        }
        let now = now_iso();
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<(), DbError> {
                let mut stmt = conn.prepare(Self::UPSERT_SOURCE_SQL)?;
                for source in sources {
                    Self::bind_and_upsert_source_stmt(&mut stmt, source, &now)?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        self.invalidate_l1();
        Ok(())
    }

    pub fn remove_source(&self, id: &str) -> Result<bool, DbError> {
        let changed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<bool, DbError> {
                conn.execute("DELETE FROM playback_history WHERE source_id = ?1", params![id])?;
                conn.execute("DELETE FROM source_health WHERE source_id = ?1", params![id])?;
                let removed = conn.execute("DELETE FROM sources WHERE id = ?1", params![id])? > 0;
                // Filter out vod favorites belonging to removed source
                if let Some(raw) = conn
                    .query_row("SELECT value FROM settings WHERE key = ?1", params![VOD_FAVORITES_KEY], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) {
                        let kept: Vec<Value> = items
                            .into_iter()
                            .filter(|item| item.get("sourceId").and_then(Value::as_str) != Some(id))
                            .collect();
                        if let Ok(ser) = serde_json::to_string(&kept) {
                            let now = now_iso();
                            conn.execute(
                                "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                                params![VOD_FAVORITES_KEY, ser, now],
                            )?;
                        }
                    }
                }
                Ok(removed)
            })();
            match res {
                Ok(v) => {
                    conn.execute_batch("COMMIT")?;
                    v
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        };
        self.invalidate_l1();
        Ok(changed)
    }

    pub fn set_sources_enabled_bulk(
        &self,
        vod_ids: &[String],
        live_ids: &[String],
        enabled: bool,
    ) -> Result<Value, DbError> {
        let vod_set: Vec<&str> = {
            let mut seen = HashSet::new();
            vod_ids.iter().filter(|s| !s.is_empty() && seen.insert(s.as_str())).map(String::as_str).collect()
        };
        let live_set: Vec<&str> = {
            let mut seen = HashSet::new();
            live_ids.iter().filter(|s| !s.is_empty() && seen.insert(s.as_str())).map(String::as_str).collect()
        };
        let requested = vod_set.len() + live_set.len();
        let val = i64::from(enabled);
        let now = now_iso();
        let mut changed = 0usize;
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<(), DbError> {
                let mut vs = conn.prepare("UPDATE sources SET enabled=?1, updated_at=?2 WHERE id=?3 AND enabled<>?1")?;
                for id in &vod_set {
                    changed += vs.execute(params![val, &now, id])?;
                }
                let mut ls = conn.prepare("UPDATE live_sources SET enabled=?1, updated_at=?2 WHERE id=?3 AND enabled<>?1")?;
                for id in &live_set {
                    changed += ls.execute(params![val, &now, id])?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        self.invalidate_l1();
        Ok(json!({
            "requested": requested,
            "changed": changed,
            "unchanged": requested.saturating_sub(changed),
            "failed": []
        }))
    }

    pub fn list_source_health(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.source_health {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT source_id, ok, latency_ms, checked_at, score, message,
                    success_count, failure_count, last_success, last_failure,
                    failure_reason, compatibility_stage, retryable, evidence_json
             FROM source_health ORDER BY score DESC, latency_ms ASC",
        )?;
        let mut out = Vec::new();
        let rows = stmt.query_map([], |row| {
            let source_id: String = row.get(0)?;
            let ok: i64 = row.get(1)?;
            let latency_ms: i64 = row.get(2)?;
            let checked_at: String = row.get(3)?;
            let score: i64 = row.get(4)?;
            let message: Option<String> = row.get(5)?;
            let success_count: i64 = row.get(6)?;
            let failure_count: i64 = row.get(7)?;
            let last_success: Option<String> = row.get(8)?;
            let last_failure: Option<String> = row.get(9)?;
            let failure_reason: Option<String> = row.get(10)?;
            let compatibility_stage: Option<String> = row.get(11)?;
            let retryable: Option<i64> = row.get(12)?;
            let evidence_json: Option<String> = row.get(13)?;

            let total = success_count + failure_count;
            let rate = if total > 0 {
                success_count as f64 / total as f64
            } else {
                0.0
            };
            let mut obj = Map::new();
            obj.insert("sourceId".into(), Value::String(source_id));
            obj.insert("ok".into(), Value::Bool(ok == 1));
            obj.insert("latencyMs".into(), json!(latency_ms));
            obj.insert("checkedAt".into(), Value::String(checked_at));
            obj.insert("score".into(), json!(score));
            obj.insert("successCount".into(), json!(success_count));
            obj.insert("failureCount".into(), json!(failure_count));
            obj.insert("successRate".into(), json!(rate));
            if let Some(v) = message.filter(|s| !s.is_empty()) {
                obj.insert("message".into(), Value::String(v));
            }
            if let Some(v) = last_success.filter(|s| !s.is_empty()) {
                obj.insert("lastSuccess".into(), Value::String(v));
            }
            if let Some(v) = last_failure.filter(|s| !s.is_empty()) {
                obj.insert("lastFailure".into(), Value::String(v));
            }
            if let Some(v) = failure_reason.filter(|s| !s.is_empty()) {
                obj.insert("failureReason".into(), Value::String(v));
            }
            if let Some(v) = compatibility_stage.filter(|s| !s.is_empty()) {
                obj.insert("compatibilityStage".into(), Value::String(v));
            }
            if let Some(v) = retryable {
                obj.insert("retryable".into(), Value::Bool(v == 1));
            }
            if let Some(ev_str) = evidence_json.as_deref() {
                if let Ok(ev) = serde_json::from_str::<Value>(ev_str) {
                    if let Some(audit) = ev.get("audit") {
                        if audit.is_object() {
                            obj.insert("audit".into(), audit.clone());
                        }
                    }
                }
            }
            Ok(Value::Object(obj))
        })?;
        for r in rows {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.source_health = Some(out.clone());
        }
        Ok(out)
    }

    pub fn upsert_source_health(&self, health: &Value) -> Result<(), DbError> {
        let source_id = health
            .get("sourceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::Validation("source_health missing sourceId".into()))?;
        let ok = i64::from(health.get("ok").and_then(Value::as_bool).unwrap_or(false));
        let latency_ms = health.get("latencyMs").and_then(Value::as_i64).unwrap_or(0);
        let checked_at = health
            .get("checkedAt")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(now_iso);
        let score = health.get("score").and_then(Value::as_i64).unwrap_or(if ok == 1 { 90 } else { 20 });
        let message = health.get("message").and_then(Value::as_str);
        let success_count = health.get("successCount").and_then(Value::as_i64).unwrap_or(i64::from(ok == 1));
        let failure_count = health.get("failureCount").and_then(Value::as_i64).unwrap_or(i64::from(ok == 0));
        let last_success = health.get("lastSuccess").and_then(Value::as_str);
        let last_failure = health.get("lastFailure").and_then(Value::as_str);
        let failure_reason = health.get("failureReason").and_then(Value::as_str);
        let compatibility_stage = health.get("compatibilityStage").and_then(Value::as_str);
        let retryable = health.get("retryable").and_then(Value::as_bool).map(i64::from);
        let evidence_json = health
            .get("audit")
            .filter(|a| a.is_object())
            .and_then(|a| serde_json::to_string(&json!({ "audit": a })).ok());

        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "INSERT INTO source_health(
                    source_id, ok, latency_ms, checked_at, score, message,
                    success_count, failure_count, last_success, last_failure,
                    failure_reason, compatibility_stage, retryable, evidence_json
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(source_id) DO UPDATE SET
                    ok=excluded.ok, latency_ms=excluded.latency_ms, checked_at=excluded.checked_at,
                    score=excluded.score, message=excluded.message,
                    success_count=excluded.success_count, failure_count=excluded.failure_count,
                    last_success=COALESCE(excluded.last_success, source_health.last_success),
                    last_failure=COALESCE(excluded.last_failure, source_health.last_failure),
                    failure_reason=excluded.failure_reason,
                    compatibility_stage=excluded.compatibility_stage,
                    retryable=excluded.retryable,
                    evidence_json=COALESCE(excluded.evidence_json, source_health.evidence_json)",
                params![
                    source_id, ok, latency_ms, checked_at, score, message,
                    success_count, failure_count, last_success, last_failure,
                    failure_reason, compatibility_stage, retryable, evidence_json
                ],
            )?;
        }
        if let Ok(mut guard) = self.l1.write() {
            guard.source_health = None;
            guard.sources = None;
        }
        Ok(())
    }

    pub fn clear_stale_companion_health(&self) -> Result<usize, DbError> {
        let removed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<usize, DbError> {
                let mut n = conn.execute(
                    "DELETE FROM source_health WHERE ok=0 AND source_id IN (SELECT id FROM sources WHERE kind='T3_JAR')
                     AND (compatibility_stage='runtime'
                          OR failure_reason LIKE '%SRC_JAR_DEX_UNSUPPORTED%'
                          OR failure_reason LIKE '%SRC_JAR_NEEDS_ANDROID%'
                          OR failure_reason LIKE '%ANDROID_COMPANION_%'
                          OR failure_reason LIKE '%真实 Android runtime%')",
                    [],
                )?;
                n += conn.execute(
                    "DELETE FROM source_health WHERE ok=0 AND compatibility_stage='preflight'
                     AND source_id IN (SELECT id FROM sources WHERE enabled=1)",
                    [],
                )?;
                Ok(n)
            })();
            match res {
                Ok(n) => {
                    conn.execute_batch("COMMIT")?;
                    n
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        };
        self.invalidate_l1();
        Ok(removed)
    }

    // ─── Playback History ────────────────────────────────────────────────────────

    pub fn list_history(&self, limit: i64) -> Result<Vec<HistoryRow>, DbError> {
        let safe_limit = limit.clamp(1, 200);
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, source_id, source_name, video_id, video_name, episode_name, COALESCE(url, ''),
                    episode_id, flag, poster, episodes_json, COALESCE(position, 0), COALESCE(duration, 0), COALESCE(played_at, '')
             FROM playback_history ORDER BY played_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![safe_limit], |row| {
            let episodes_raw: Option<String> = row.get(10)?;
            let episodes = episodes_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok())
                .filter(|v| !v.is_empty());
            Ok(HistoryRow {
                id: row.get(0)?,
                source_id: row.get(1)?,
                source_name: row.get(2)?,
                video_id: row.get(3)?,
                video_name: row.get(4)?,
                episode_name: row.get(5)?,
                url: row.get(6)?,
                episode_id: row.get::<_, Option<String>>(7)?.filter(|s| !s.is_empty()),
                flag: row.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty()),
                poster: row.get::<_, Option<String>>(9)?.filter(|s| !s.is_empty()),
                episodes,
                position: row.get(11)?,
                duration: row.get(12)?,
                played_at: row.get(13)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn add_history(&self, entry: &Value) -> Result<String, DbError> {
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let source_id = entry.get("sourceId").and_then(Value::as_str).unwrap_or("");
        let source_name = entry.get("sourceName").and_then(Value::as_str).unwrap_or("");
        let video_id = entry.get("videoId").and_then(Value::as_str).unwrap_or("");
        let video_name = entry.get("videoName").and_then(Value::as_str).unwrap_or("");
        let episode_name = entry.get("episodeName").and_then(Value::as_str).unwrap_or("");
        let url = entry.get("url").and_then(Value::as_str).unwrap_or("");
        let played_at = entry
            .get("playedAt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(now_iso);
        let flag = entry.get("flag").and_then(Value::as_str);
        let episode_id = entry.get("episodeId").and_then(Value::as_str);
        let poster = entry.get("poster").and_then(Value::as_str);
        let episodes_json = entry
            .get("episodes")
            .filter(|v| v.is_array())
            .and_then(|v| serde_json::to_string(v).ok());
        let position = entry
            .get("position")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .max(0.0);
        let duration = entry
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .max(0.0);

        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<(), DbError> {
            conn.execute(
                "INSERT OR REPLACE INTO playback_history(
                    id, source_id, source_name, video_id, video_name, episode_name,
                    url, played_at, flag, episode_id, poster, episodes_json, position, duration
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    id, source_id, source_name, video_id, video_name, episode_name,
                    url, played_at, flag, episode_id, poster, episodes_json, position, duration
                ],
            )?;
            conn.execute(
                "DELETE FROM playback_history WHERE id NOT IN (SELECT id FROM playback_history ORDER BY played_at DESC LIMIT 200)",
                [],
            )?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(id)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn update_history_progress(&self, id: &str, position: f64, duration: f64) -> Result<bool, DbError> {
        let safe_pos = if position.is_finite() { position.max(0.0) } else { 0.0 };
        let safe_dur = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let changed = conn.execute(
            "UPDATE playback_history SET position = ?1, duration = ?2 WHERE id = ?3",
            params![safe_pos, safe_dur, id],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_history(&self, id: &str) -> Result<bool, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        Ok(conn.execute("DELETE FROM playback_history WHERE id = ?1", params![id])? > 0)
    }

    pub fn clear_history(&self) -> Result<usize, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        Ok(conn.execute("DELETE FROM playback_history", [])?)
    }

    // ─── VOD Favorites ───────────────────────────────────────────────────────────

    fn read_vod_favorites_locked(conn: &Connection) -> Result<(Vec<Value>, usize, bool), DbError> {
        let raw: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![VOD_FAVORITES_KEY], |r| r.get(0))
            .optional()?;
        let recovery: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![VOD_FAVORITES_RECOVERY_KEY], |r| r.get(0))
            .optional()?;
        let mut items = Vec::new();
        let mut keys = HashSet::new();
        let mut invalid_count = 0usize;
        if let Some(text) = raw.as_deref() {
            if text.len() > FAVORITES_MAX_BYTES {
                invalid_count = 1;
            } else if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text) {
                for v in arr {
                    if !is_valid_vod_favorite(&v) || items.len() >= 5000 {
                        invalid_count += 1;
                        continue;
                    }
                    let sid = v.get("sourceId").and_then(Value::as_str).unwrap_or("");
                    let vid = v.get("videoId").and_then(Value::as_str).unwrap_or("");
                    let key = fav_identity(sid, vid);
                    if !keys.insert(key) {
                        invalid_count += 1;
                        continue;
                    }
                    items.push(v);
                }
            } else if !text.is_empty() {
                invalid_count = 1;
            }
        }
        let recovery_avail = invalid_count > 0 || recovery.as_deref().is_some_and(|s| !s.is_empty());
        Ok((items, invalid_count, recovery_avail))
    }

    pub fn vod_favorite_state(&self) -> Result<Value, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let (items, invalid_count, recovery_available) = Self::read_vod_favorites_locked(&conn)?;
        Ok(json!({
            "items": items,
            "invalidCount": invalid_count,
            "recoveryAvailable": recovery_available
        }))
    }

    pub fn vod_favorite_recovery(&self) -> Result<Value, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let (_, invalid_count, _) = Self::read_vod_favorites_locked(&conn)?;
        let key = if invalid_count > 0 { VOD_FAVORITES_KEY } else { VOD_FAVORITES_RECOVERY_KEY };
        let val: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()?;
        Ok(val.map(Value::String).unwrap_or(Value::Null))
    }

    pub fn mutate_vod_favorites(&self, req: &Value) -> Result<Value, DbError> {
        let kind = req
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| DbError::Validation("收藏操作缺少 kind".into()))?;
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<Value, DbError> {
            let (mut items, invalid_count, _) = Self::read_vod_favorites_locked(&conn)?;
            let mut toggled_state: Option<bool> = None;
            match kind {
                "toggle" => {
                    let item = req
                        .get("item")
                        .filter(|v| is_valid_vod_favorite(v))
                        .ok_or_else(|| DbError::Validation("收藏数据校验失败：item 无效".into()))?
                        .clone();
                    let sid = item.get("sourceId").and_then(Value::as_str).unwrap_or("");
                    let vid = item.get("videoId").and_then(Value::as_str).unwrap_or("");
                    let key = fav_identity(sid, vid);
                    if let Some(pos) = items.iter().position(|it| {
                        fav_identity(
                            it.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                            it.get("videoId").and_then(Value::as_str).unwrap_or(""),
                        ) == key
                    }) {
                        items.remove(pos);
                        toggled_state = Some(false);
                    } else {
                        items.insert(0, item);
                        toggled_state = Some(true);
                    }
                }
                "remove" => {
                    let remove_keys: HashSet<String> = req
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .map(|it| {
                                    fav_identity(
                                        it.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                                        it.get("videoId").and_then(Value::as_str).unwrap_or(""),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    items.retain(|it| {
                        !remove_keys.contains(&fav_identity(
                            it.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                            it.get("videoId").and_then(Value::as_str).unwrap_or(""),
                        ))
                    });
                }
                "rename" => {
                    let sid = req.get("sourceId").and_then(Value::as_str).unwrap_or("");
                    let vid = req.get("videoId").and_then(Value::as_str).unwrap_or("");
                    let label = req
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| DbError::Validation("标签不能为空".into()))?;
                    let key = fav_identity(sid, vid);
                    let target = items
                        .iter_mut()
                        .find(|it| {
                            fav_identity(
                                it.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                                it.get("videoId").and_then(Value::as_str).unwrap_or(""),
                            ) == key
                        })
                        .ok_or_else(|| DbError::Validation("收藏已被其他窗口移除，请刷新后重试".into()))?;
                    if let Some(obj) = target.as_object_mut() {
                        obj.insert("label".into(), Value::String(label.to_string()));
                    }
                }
                _ => return Err(DbError::Validation(format!("未知收藏操作: {kind}"))),
            }
            let serialized = serde_json::to_string(&items)?;
            if serialized.len() > FAVORITES_MAX_BYTES {
                return Err(DbError::Validation("收藏内容超过8MiB，未保存任何更改".into()));
            }
            let now = now_iso();
            if invalid_count > 0 {
                let has_rec: Option<String> = conn
                    .query_row("SELECT value FROM settings WHERE key = ?1", params![VOD_FAVORITES_RECOVERY_KEY], |r| r.get(0))
                    .optional()?;
                if has_rec.as_deref().unwrap_or("").is_empty() {
                    if let Some(old_raw) = conn
                        .query_row("SELECT value FROM settings WHERE key = ?1", params![VOD_FAVORITES_KEY], |r| r.get::<_, String>(0))
                        .optional()?
                    {
                        conn.execute(
                            "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                            params![VOD_FAVORITES_RECOVERY_KEY, old_raw, &now],
                        )?;
                    }
                }
            }
            conn.execute(
                "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                params![VOD_FAVORITES_KEY, serialized, &now],
            )?;
            let (final_items, final_invalid, final_rec) = Self::read_vod_favorites_locked(&conn)?;
            let mut out = Map::new();
            out.insert("items".into(), Value::Array(final_items));
            out.insert("invalidCount".into(), json!(final_invalid));
            out.insert("recoveryAvailable".into(), Value::Bool(final_rec));
            if let Some(f) = toggled_state {
                out.insert("favorite".into(), Value::Bool(f));
            }
            Ok(Value::Object(out))
        })();
        match res {
            Ok(v) => {
                conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn import_vod_favorites(&self, input: &Value) -> Result<Value, DbError> {
        let raw_len = serde_json::to_string(input)?.len();
        if raw_len > FAVORITES_MAX_BYTES {
            return Err(DbError::Validation("收藏文件超过8MiB".into()));
        }
        let vod_arr = input.get("vod").and_then(Value::as_array);
        let live_arr = input.get("live").and_then(Value::as_array);
        if vod_arr.is_none() && live_arr.is_none() {
            return Err(DbError::Validation("收藏文件缺少 vod/live 数组".into()));
        }
        if vod_arr.is_some_and(|a| a.len() > 5000) || live_arr.is_some_and(|a| a.len() > 5000) {
            return Err(DbError::Validation("收藏数组超过5000条".into()));
        }
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<(), DbError> {
                if let Some(vods) = vod_arr {
                    let (existing, _, _) = Self::read_vod_favorites_locked(&conn)?;
                    let mut keys: HashSet<String> = existing
                        .iter()
                        .map(|it| {
                            fav_identity(
                                it.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                                it.get("videoId").and_then(Value::as_str).unwrap_or(""),
                            )
                        })
                        .collect();
                    let mut merged: Vec<Value> = Vec::new();
                    for item in vods {
                        if !is_valid_vod_favorite(item) {
                            continue;
                        }
                        let k = fav_identity(
                            item.get("sourceId").and_then(Value::as_str).unwrap_or(""),
                            item.get("videoId").and_then(Value::as_str).unwrap_or(""),
                        );
                        if keys.insert(k) {
                            merged.push(item.clone());
                        }
                    }
                    merged.extend(existing);
                    merged.truncate(5000);
                    let ser = serde_json::to_string(&merged)?;
                    if ser.len() > FAVORITES_MAX_BYTES {
                        return Err(DbError::Validation("收藏内容超过8MiB".into()));
                    }
                    let now = now_iso();
                    conn.execute(
                        "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                        params![VOD_FAVORITES_KEY, ser, now],
                    )?;
                }
                if let Some(lives) = live_arr {
                    for lf in lives {
                        Self::save_live_favorite_locked(&conn, lf)?;
                    }
                }
                Ok(())
            })();
            match res {
                Ok(()) => conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        self.invalidate_l1();
        self.vod_favorite_state()
    }

    // ─── Live Sources, Favorites, EPG & Reservations ─────────────────────────────

    pub fn list_live_sources(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.live_sources {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, name, endpoint, enabled, epg, logo, headers_json, origin, source_label, imported_at, import_group_id
             FROM live_sources ORDER BY name COLLATE NOCASE",
        )?;
        let mut out = Vec::new();
        let rows = stmt.query_map([], |row| {
            let mut obj = Map::new();
            obj.insert("id".into(), Value::String(row.get(0)?));
            obj.insert("name".into(), Value::String(row.get(1)?));
            obj.insert("endpoint".into(), Value::String(row.get(2)?));
            obj.insert("enabled".into(), Value::Bool(row.get::<_, i64>(3)? == 1));
            if let Some(v) = row.get::<_, Option<String>>(4)?.filter(|s| !s.is_empty()) {
                obj.insert("epg".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(5)?.filter(|s| !s.is_empty()) {
                obj.insert("logo".into(), Value::String(v));
            }
            if let Some(h) = parse_string_record(row.get::<_, Option<String>>(6)?.as_deref()) {
                obj.insert("headers".into(), Value::Object(h));
            }
            if let Some(v) = row.get::<_, Option<String>>(7)?.filter(|s| matches!(s.as_str(), "tvbox" | "remote-playlist" | "local-file" | "manual")) {
                obj.insert("origin".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty()) {
                obj.insert("sourceLabel".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(9)?.filter(|s| !s.is_empty()) {
                obj.insert("importedAt".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(10)?.filter(|s| !s.is_empty()) {
                obj.insert("importGroupId".into(), Value::String(v));
            }
            Ok(Value::Object(obj))
        })?;
        for r in rows {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.live_sources = Some(out.clone());
        }
        Ok(out)
    }

    pub fn save_live_source(&self, source: &Value) -> Result<Value, DbError> {
        let id = source
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_valid_live_source_id(s))
            .ok_or_else(|| DbError::Validation("直播来源 id 仅允许 1-64 位字母、数字、下划线或短横线".into()))?;
        let name = source.get("name").and_then(Value::as_str).unwrap_or(id);
        let endpoint = source.get("endpoint").and_then(Value::as_str).unwrap_or("");
        let enabled = i64::from(source.get("enabled").and_then(Value::as_bool).unwrap_or(true));
        let epg = source.get("epg").and_then(Value::as_str);
        let logo = source.get("logo").and_then(Value::as_str);
        let headers_json = source
            .get("headers")
            .filter(|v| v.is_object())
            .and_then(|v| serde_json::to_string(v).ok());
        let origin = source.get("origin").and_then(Value::as_str);
        let source_label = source.get("sourceLabel").and_then(Value::as_str);
        let imported_at = source.get("importedAt").and_then(Value::as_str);
        let import_group_id = source.get("importGroupId").and_then(Value::as_str);
        let now = now_iso();
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "INSERT INTO live_sources(id, name, endpoint, enabled, epg, logo, headers_json, origin, source_label, imported_at, import_group_id, updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                 ON CONFLICT(id) DO UPDATE SET
                    name=excluded.name, endpoint=excluded.endpoint, enabled=excluded.enabled,
                    epg=excluded.epg, logo=excluded.logo, headers_json=excluded.headers_json,
                    origin=excluded.origin, source_label=excluded.source_label,
                    imported_at=excluded.imported_at, import_group_id=excluded.import_group_id, updated_at=excluded.updated_at",
                params![id, name, endpoint, enabled, epg, logo, headers_json, origin, source_label, imported_at, import_group_id, now],
            )?;
        }
        self.invalidate_l1();
        Ok(source.clone())
    }

    pub fn remove_live_source(&self, id: &str) -> Result<bool, DbError> {
        let changed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<bool, DbError> {
                conn.execute("DELETE FROM live_favorites WHERE live_source_id = ?1", params![id])?;
                conn.execute("DELETE FROM epg_programs WHERE live_source_id = ?1", params![id])?;
                conn.execute("DELETE FROM reservations WHERE live_source_id = ?1", params![id])?;
                conn.execute("DELETE FROM source_health WHERE source_id = ?1", params![id])?;
                Ok(conn.execute("DELETE FROM live_sources WHERE id = ?1", params![id])? > 0)
            })();
            match res {
                Ok(v) => {
                    conn.execute_batch("COMMIT")?;
                    v
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        };
        self.invalidate_l1();
        Ok(changed)
    }

    pub fn list_live_favorites(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.live_favorites {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT live_source_id, channel_id, channel_name, group_name, url, urls_json, logo, tvg_id, created_at
             FROM live_favorites ORDER BY channel_name COLLATE NOCASE",
        )?;
        let mut out = Vec::new();
        let rows = stmt.query_map([], |row| {
            let url: String = row.get(4)?;
            let urls_raw: String = row.get(5)?;
            let urls = parse_string_array(Some(&urls_raw)).unwrap_or_else(|| vec![Value::String(url.clone())]);
            let mut obj = Map::new();
            obj.insert("liveSourceId".into(), Value::String(row.get(0)?));
            obj.insert("channelId".into(), Value::String(row.get(1)?));
            obj.insert("channelName".into(), Value::String(row.get(2)?));
            obj.insert("group".into(), Value::String(row.get(3)?));
            obj.insert("url".into(), Value::String(url));
            obj.insert("urls".into(), Value::Array(urls));
            if let Some(v) = row.get::<_, Option<String>>(6)?.filter(|s| !s.is_empty()) {
                obj.insert("logo".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(7)?.filter(|s| !s.is_empty()) {
                obj.insert("tvgId".into(), Value::String(v));
            }
            obj.insert("createdAt".into(), Value::String(row.get(8)?));
            Ok(Value::Object(obj))
        })?;
        for r in rows {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.live_favorites = Some(out.clone());
        }
        Ok(out)
    }

    fn save_live_favorite_locked(conn: &Connection, value: &Value) -> Result<(), DbError> {
        let sid = value.get("liveSourceId").and_then(Value::as_str).unwrap_or("");
        let cid = value.get("channelId").and_then(Value::as_str).unwrap_or("");
        let cname = value.get("channelName").and_then(Value::as_str).unwrap_or("");
        let group = value.get("group").and_then(Value::as_str).unwrap_or("未分组");
        let url = value.get("url").and_then(Value::as_str).unwrap_or("");
        if sid.is_empty() || cid.is_empty() || cname.is_empty() || url.is_empty() {
            return Err(DbError::Validation("直播收藏字段不完整".into()));
        }
        let urls_json = value
            .get("urls")
            .and_then(Value::as_array)
            .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "[]".into()))
            .unwrap_or_else(|| serde_json::to_string(&[url]).unwrap_or_else(|_| "[]".into()));
        let logo = value.get("logo").and_then(Value::as_str);
        let tvg_id = value.get("tvgId").and_then(Value::as_str);
        let created_at = value
            .get("createdAt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(now_iso);
        conn.execute(
            "INSERT OR REPLACE INTO live_favorites(live_source_id, channel_id, channel_name, group_name, url, urls_json, logo, tvg_id, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![sid, cid, cname, group, url, urls_json, logo, tvg_id, created_at],
        )?;
        Ok(())
    }

    pub fn save_live_favorite(&self, value: &Value) -> Result<(), DbError> {
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            Self::save_live_favorite_locked(&conn, value)?;
        }
        if let Ok(mut guard) = self.l1.write() {
            guard.live_favorites = None;
        }
        Ok(())
    }

    pub fn remove_live_favorite(&self, live_source_id: &str, channel_id: &str) -> Result<bool, DbError> {
        let changed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "DELETE FROM live_favorites WHERE live_source_id = ?1 AND channel_id = ?2",
                params![live_source_id, channel_id],
            )? > 0
        };
        if let Ok(mut guard) = self.l1.write() {
            guard.live_favorites = None;
        }
        Ok(changed)
    }

    pub fn replace_epg(&self, live_source_id: &str, programs: &[Value]) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<(), DbError> {
            conn.execute("DELETE FROM epg_programs WHERE live_source_id = ?1", params![live_source_id])?;
            let mut stmt = conn.prepare(
                "INSERT OR REPLACE INTO epg_programs(live_source_id, channel_id, title, start, stop, description)
                 VALUES(?1,?2,?3,?4,?5,?6)",
            )?;
            for p in programs {
                let cid = p.get("channelId").and_then(Value::as_str).unwrap_or("");
                let title = p.get("title").and_then(Value::as_str).unwrap_or("");
                let start = p.get("start").and_then(Value::as_str).unwrap_or("");
                let stop = p.get("stop").and_then(Value::as_str).unwrap_or(start);
                let desc = p.get("description").and_then(Value::as_str);
                if cid.is_empty() || title.is_empty() || start.is_empty() {
                    continue;
                }
                stmt.execute(params![live_source_id, cid, title, start, stop, desc])?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn list_epg(&self, live_source_id: &str, channel_id: Option<&str>) -> Result<Vec<Value>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut out = Vec::new();
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Value> {
            let mut obj = Map::new();
            obj.insert("channelId".into(), Value::String(row.get(0)?));
            obj.insert("title".into(), Value::String(row.get(1)?));
            obj.insert("start".into(), Value::String(row.get(2)?));
            obj.insert("stop".into(), Value::String(row.get(3)?));
            if let Some(d) = row.get::<_, Option<String>>(4)?.filter(|s| !s.is_empty()) {
                obj.insert("description".into(), Value::String(d));
            }
            Ok(Value::Object(obj))
        };
        if let Some(cid) = channel_id.filter(|s| !s.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT channel_id, title, start, stop, description FROM epg_programs
                 WHERE live_source_id = ?1 AND channel_id = ?2 ORDER BY start",
            )?;
            for r in stmt.query_map(params![live_source_id, cid], map_row)? {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT channel_id, title, start, stop, description FROM epg_programs
                 WHERE live_source_id = ?1 ORDER BY start",
            )?;
            for r in stmt.query_map(params![live_source_id], map_row)? {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn list_reservations(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.reservations {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, live_source_id, channel_id, channel_name, program_title, start, created_at
             FROM reservations ORDER BY start",
        )?;
        let mut out = Vec::new();
        for r in stmt.query_map([], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "liveSourceId": row.get::<_, String>(1)?,
                "channelId": row.get::<_, String>(2)?,
                "channelName": row.get::<_, String>(3)?,
                "programTitle": row.get::<_, String>(4)?,
                "start": row.get::<_, String>(5)?,
                "createdAt": row.get::<_, String>(6)?
            }))
        })? {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.reservations = Some(out.clone());
        }
        Ok(out)
    }

    pub fn save_reservation(&self, value: &Value) -> Result<Value, DbError> {
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let live_source_id = value.get("liveSourceId").and_then(Value::as_str).unwrap_or("");
        let channel_id = value.get("channelId").and_then(Value::as_str).unwrap_or("");
        let channel_name = value.get("channelName").and_then(Value::as_str).unwrap_or("");
        let program_title = value.get("programTitle").and_then(Value::as_str).unwrap_or("");
        let start = value
            .get("start")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(now_iso);
        let created_at = value
            .get("createdAt")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(now_iso);
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "INSERT OR REPLACE INTO reservations(id, live_source_id, channel_id, channel_name, program_title, start, created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![&id, live_source_id, channel_id, channel_name, program_title, &start, &created_at],
            )?;
        }
        if let Ok(mut guard) = self.l1.write() {
            guard.reservations = None;
        }
        Ok(json!({
            "id": id,
            "liveSourceId": live_source_id,
            "channelId": channel_id,
            "channelName": channel_name,
            "programTitle": program_title,
            "start": start,
            "createdAt": created_at
        }))
    }

    pub fn remove_reservation(&self, id: &str) -> Result<bool, DbError> {
        let changed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute("DELETE FROM reservations WHERE id = ?1", params![id])? > 0
        };
        if let Ok(mut guard) = self.l1.write() {
            guard.reservations = None;
        }
        Ok(changed)
    }

    // ─── Music Library Reads & Lightweight Writes ────────────────────────────────

    pub fn list_music_sources(&self) -> Result<Vec<Value>, DbError> {
        if let Ok(guard) = self.l1.read() {
            if let Some(ref cached) = guard.music_sources {
                return Ok(cached.clone());
            }
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, root, enabled, created_at, updated_at, credential_ref, last_scanned_at, scan_state, message
             FROM music_sources ORDER BY name COLLATE NOCASE",
        )?;
        let mut out = Vec::new();
        for r in stmt.query_map([], |row| {
            let mut obj = Map::new();
            obj.insert("id".into(), Value::String(row.get(0)?));
            obj.insert("name".into(), Value::String(row.get(1)?));
            obj.insert("kind".into(), Value::String(row.get(2)?));
            obj.insert("root".into(), Value::String(row.get(3)?));
            obj.insert("enabled".into(), Value::Bool(row.get::<_, i64>(4)? == 1));
            obj.insert("createdAt".into(), Value::String(row.get(5)?));
            obj.insert("updatedAt".into(), Value::String(row.get(6)?));
            if let Some(v) = row.get::<_, Option<String>>(7)?.filter(|s| !s.is_empty()) {
                obj.insert("credentialRef".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(8)?.filter(|s| !s.is_empty()) {
                obj.insert("lastScannedAt".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(9)?.filter(|s| {
                matches!(s.as_str(), "idle" | "scanning" | "ready" | "error" | "awaiting_credentials")
            }) {
                obj.insert("scanState".into(), Value::String(v));
            }
            if let Some(v) = row.get::<_, Option<String>>(10)?.filter(|s| !s.is_empty()) {
                obj.insert("message".into(), Value::String(v));
            }
            Ok(Value::Object(obj))
        })? {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        if let Ok(mut guard) = self.l1.write() {
            guard.music_sources = Some(out.clone());
        }
        Ok(out)
    }

    pub fn remove_import_group(&self, import_group_id: &str) -> Result<Value, DbError> {
        let out = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            let mut s_stmt = conn.prepare("SELECT id FROM sources WHERE import_group_id = ?1")?;
            let source_ids: Vec<String> = s_stmt
                .query_map(params![import_group_id], |r| r.get(0))?
                .filter_map(Result::ok)
                .collect();
            drop(s_stmt);
            let mut l_stmt = conn.prepare("SELECT id FROM live_sources WHERE import_group_id = ?1")?;
            let live_ids: Vec<String> = l_stmt
                .query_map(params![import_group_id], |r| r.get(0))?
                .filter_map(Result::ok)
                .collect();
            drop(l_stmt);

            let mut history = 0usize;
            let mut health = 0usize;
            let mut live_favorites = 0usize;
            let mut epg_programs = 0usize;
            let mut reservations = 0usize;

            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<(usize, usize), DbError> {
                for id in &source_ids {
                    history += conn.execute("DELETE FROM playback_history WHERE source_id = ?1", params![id])?;
                    health += conn.execute("DELETE FROM source_health WHERE source_id = ?1", params![id])?;
                }
                for id in &live_ids {
                    live_favorites += conn.execute("DELETE FROM live_favorites WHERE live_source_id = ?1", params![id])?;
                    epg_programs += conn.execute("DELETE FROM epg_programs WHERE live_source_id = ?1", params![id])?;
                    reservations += conn.execute("DELETE FROM reservations WHERE live_source_id = ?1", params![id])?;
                    health += conn.execute("DELETE FROM source_health WHERE source_id = ?1", params![id])?;
                }
                conn.execute("DELETE FROM config_snapshots WHERE import_group_id = ?1", params![import_group_id])?;
                let point_sources = conn.execute("DELETE FROM sources WHERE import_group_id = ?1", params![import_group_id])?;
                let live_sources = conn.execute("DELETE FROM live_sources WHERE import_group_id = ?1", params![import_group_id])?;
                if !source_ids.is_empty() {
                    let removed: HashSet<&str> = source_ids.iter().map(String::as_str).collect();
                    let (items, _, _) = Self::read_vod_favorites_locked(&conn)?;
                    let kept: Vec<Value> = items
                        .into_iter()
                        .filter(|it| !it.get("sourceId").and_then(Value::as_str).is_some_and(|s| removed.contains(s)))
                        .collect();
                    let ser = serde_json::to_string(&kept)?;
                    let now = now_iso();
                    conn.execute(
                        "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                        params![VOD_FAVORITES_KEY, ser, now],
                    )?;
                }
                Ok((point_sources, live_sources))
            })();
            match res {
                Ok((point_sources, live_sources)) => {
                    conn.execute_batch("COMMIT")?;
                    json!({
                        "importGroupId": import_group_id,
                        "sourceIds": source_ids,
                        "liveSourceIds": live_ids,
                        "pointSources": point_sources,
                        "liveSources": live_sources,
                        "history": history,
                        "health": health,
                        "liveFavorites": live_favorites,
                        "epgPrograms": epg_programs,
                        "reservations": reservations
                    })
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        };
        self.invalidate_l1();
        Ok(out)
    }

    pub fn save_music_source(&self, source: &Value) -> Result<(), DbError> {
        let id = source
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::Validation("音乐来源缺少 id".into()))?;
        let name = source.get("name").and_then(Value::as_str).unwrap_or(id);
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("local");
        let root = source.get("root").and_then(Value::as_str).unwrap_or("");
        let enabled = i64::from(source.get("enabled").and_then(Value::as_bool).unwrap_or(true));
        let now = now_iso();
        let created_at = source.get("createdAt").and_then(Value::as_str).unwrap_or(&now);
        let updated_at = source.get("updatedAt").and_then(Value::as_str).unwrap_or(&now);
        let credential_ref = source.get("credentialRef").and_then(Value::as_str);
        let last_scanned_at = source.get("lastScannedAt").and_then(Value::as_str);
        let scan_state = source.get("scanState").and_then(Value::as_str);
        let message = source.get("message").and_then(Value::as_str);
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute(
                "INSERT INTO music_sources(id, name, kind, root, enabled, created_at, updated_at, credential_ref, last_scanned_at, scan_state, message)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(id) DO UPDATE SET
                    name=excluded.name, kind=excluded.kind, root=excluded.root, enabled=excluded.enabled,
                    updated_at=excluded.updated_at, credential_ref=excluded.credential_ref,
                    last_scanned_at=excluded.last_scanned_at, scan_state=excluded.scan_state, message=excluded.message",
                params![id, name, kind, root, enabled, created_at, updated_at, credential_ref, last_scanned_at, scan_state, message],
            )?;
        }
        if let Ok(mut guard) = self.l1.write() {
            guard.music_sources = None;
        }
        Ok(())
    }

    pub fn replace_music_credential(&self, source_id: &str, new_ref: Option<&str>, encrypted: Option<&str>) -> Result<(), DbError> {
        {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<(), DbError> {
                let current_ref: Option<String> = conn
                    .query_row(
                        "SELECT credential_ref FROM music_sources WHERE id = ?1 AND kind IN ('webdav','smb')",
                        params![source_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or_else(|| DbError::Validation("网络音乐来源不存在".into()))?;
                let now = now_iso();
                if let (Some(r), Some(enc)) = (new_ref, encrypted) {
                    conn.execute(
                        "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                        params![format!("music.credential.{r}"), enc, &now],
                    )?;
                }
                conn.execute(
                    "UPDATE music_sources SET credential_ref = ?1, updated_at = ?2 WHERE id = ?3",
                    params![new_ref, &now, source_id],
                )?;
                if let Some(old_ref) = current_ref.as_deref() {
                    if !old_ref.is_empty() && Some(old_ref) != new_ref {
                        conn.execute(
                            "INSERT INTO settings(key, value, updated_at) VALUES(?1, '', ?2)
                             ON CONFLICT(key) DO UPDATE SET value='', updated_at=excluded.updated_at",
                            params![format!("music.credential.{old_ref}"), &now],
                        )?;
                    }
                }
                Ok(())
            })();
            match res {
                Ok(()) => conn.execute_batch("COMMIT")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        self.invalidate_l1();
        Ok(())
    }

    pub fn replace_music_tracks(&self, source_id: &str, tracks: &[Value], complete: bool) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<(), DbError> {
            if complete {
                conn.execute("UPDATE music_tracks SET available = 0 WHERE source_id = ?1", params![source_id])?;
            }
            let mut stmt = conn.prepare(
                "INSERT INTO music_tracks(
                    id, source_id, path, relative_path, title, artist, album, duration, format, size,
                    modified_at, etag, cover, lyrics_path, cue_file, cue_track, cue_start, cue_end,
                    favorite, available, metadata_json
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
                 ON CONFLICT(id) DO UPDATE SET
                    path=excluded.path, relative_path=excluded.relative_path, title=excluded.title,
                    artist=excluded.artist, album=excluded.album, duration=excluded.duration,
                    format=excluded.format, size=excluded.size, modified_at=excluded.modified_at,
                    etag=excluded.etag, cover=excluded.cover, lyrics_path=excluded.lyrics_path,
                    cue_file=excluded.cue_file, cue_track=excluded.cue_track, cue_start=excluded.cue_start,
                    cue_end=excluded.cue_end, available=excluded.available, metadata_json=excluded.metadata_json",
            )?;
            for t in tracks {
                let id = t.get("id").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let meta = json!({
                    "albumArtist": t.get("albumArtist"),
                    "albumId": t.get("albumId"),
                    "trackNumber": t.get("trackNumber"),
                    "discNumber": t.get("discNumber"),
                    "releaseDate": t.get("releaseDate"),
                    "albumVersion": t.get("albumVersion"),
                    "musicBrainzAlbumId": t.get("musicBrainzAlbumId"),
                    "metadataRevision": t.get("metadataRevision"),
                    "metadataStatus": t.get("metadataStatus")
                });
                stmt.execute(params![
                    id,
                    source_id,
                    t.get("path").and_then(Value::as_str).unwrap_or(""),
                    t.get("relativePath").and_then(Value::as_str).unwrap_or(""),
                    t.get("title").and_then(Value::as_str).unwrap_or(""),
                    t.get("artist").and_then(Value::as_str).unwrap_or(""),
                    t.get("album").and_then(Value::as_str).unwrap_or(""),
                    t.get("duration").and_then(Value::as_f64),
                    t.get("format").and_then(Value::as_str).unwrap_or("MP3"),
                    t.get("size").and_then(Value::as_i64),
                    t.get("modifiedAt").and_then(Value::as_str),
                    t.get("etag").and_then(Value::as_str),
                    t.get("cover").and_then(Value::as_str),
                    t.get("lyricsPath").and_then(Value::as_str),
                    t.get("cueFile").and_then(Value::as_str),
                    t.get("cueTrack").and_then(Value::as_i64),
                    t.get("cueStart").and_then(Value::as_f64),
                    t.get("cueEnd").and_then(Value::as_f64),
                    i64::from(t.get("favorite").and_then(Value::as_bool).unwrap_or(false)),
                    i64::from(t.get("available").and_then(Value::as_bool).unwrap_or(true)),
                    meta.to_string()
                ])?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    pub fn remove_music_source(&self, id: &str) -> Result<bool, DbError> {
        let removed = {
            let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let res = (|| -> Result<bool, DbError> {
                let cred_ref: Option<String> = conn
                    .query_row("SELECT credential_ref FROM music_sources WHERE id = ?1", params![id], |r| r.get(0))
                    .optional()?
                    .flatten();
                let deleted = conn.execute("DELETE FROM music_sources WHERE id = ?1", params![id])? > 0;
                if deleted {
                    if let Some(cr) = cred_ref.filter(|s| !s.is_empty()) {
                        let now = now_iso();
                        let key = format!("music.credential.{cr}");
                        conn.execute(
                            "INSERT INTO settings(key, value, updated_at) VALUES(?1, '', ?2)
                             ON CONFLICT(key) DO UPDATE SET value='', updated_at=excluded.updated_at",
                            params![key, now],
                        )?;
                    }
                }
                Ok(deleted)
            })();
            match res {
                Ok(v) => {
                    conn.execute_batch("COMMIT")?;
                    v
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        };
        self.invalidate_l1();
        Ok(removed)
    }

    pub fn get_music_track(&self, id: &str) -> Result<Option<Value>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let row = conn
            .query_row("SELECT * FROM music_tracks WHERE id = ?1 AND available = 1", params![id], map_music_track_row)
            .optional()?;
        Ok(row)
    }

    pub fn toggle_music_favorite(&self, id: &str) -> Result<bool, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let current: Option<i64> = conn
            .query_row("SELECT favorite FROM music_tracks WHERE id = ?1", params![id], |r| r.get(0))
            .optional()?;
        let Some(cur) = current else {
            return Ok(false);
        };
        let next = if cur == 1 { 0 } else { 1 };
        conn.execute("UPDATE music_tracks SET favorite = ?1 WHERE id = ?2", params![next, id])?;
        Ok(next == 1)
    }

    pub fn list_music_tracks(&self, source_id: Option<&str>, query: Option<&str>, limit: i64) -> Result<Vec<Value>, DbError> {
        let safe_limit = limit.clamp(1, 50_000);
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut clauses = vec!["available = 1".to_string()];
        let mut sql_params: Vec<SqlValue> = Vec::new();
        if let Some(sid) = source_id.filter(|s| !s.is_empty()) {
            clauses.push("source_id = ?".into());
            sql_params.push(SqlValue::Text(sid.to_string()));
        }
        if let Some(term) = query.map(str::trim).filter(|s| !s.is_empty()) {
            clauses.push("(title LIKE ? ESCAPE '\\' OR artist LIKE ? ESCAPE '\\' OR album LIKE ? ESCAPE '\\')".into());
            let pat = format!("%{}%", escape_sql_like(term));
            sql_params.push(SqlValue::Text(pat.clone()));
            sql_params.push(SqlValue::Text(pat.clone()));
            sql_params.push(SqlValue::Text(pat));
        }
        sql_params.push(SqlValue::Integer(safe_limit));
        let sql = format!(
            "SELECT * FROM music_tracks WHERE {} ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, title COLLATE NOCASE LIMIT ?",
            clauses.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut out = Vec::new();
        for r in stmt.query_map(rusqlite::params_from_iter(sql_params), map_music_track_row)? {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_music_tracks_page(&self, source_id: Option<&str>, after: &str, limit: i64) -> Result<Vec<Value>, DbError> {
        let safe_limit = limit.clamp(1, 500);
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut out = Vec::new();
        if let Some(sid) = source_id.filter(|s| !s.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT * FROM music_tracks WHERE available = 1 AND source_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
            )?;
            for r in stmt.query_map(params![sid, after, safe_limit], map_music_track_row)? {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT * FROM music_tracks WHERE available = 1 AND id > ?1 ORDER BY id LIMIT ?2",
            )?;
            for r in stmt.query_map(params![after, safe_limit], map_music_track_row)? {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn music_catalog(&self, q: &Value) -> Result<Value, DbError> {
        let source_id = q.get("sourceId").and_then(Value::as_str).filter(|s| !s.is_empty());
        let query_text = q.get("query").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let album_id = q.get("albumId").and_then(Value::as_str).filter(|s| !s.is_empty());
        let artist = q.get("artist").and_then(Value::as_str);
        let favorite = q.get("favorite").and_then(Value::as_bool).unwrap_or(false);
        let after = q.get("after").and_then(Value::as_str).unwrap_or("");
        let limit = q.get("limit").and_then(Value::as_i64).unwrap_or(500).clamp(1, 500);

        let album_key = "COALESCE(json_extract(metadata_json,'$.albumId'),json_array('legacy',source_id,album,artist))";
        let disc_order = "CASE WHEN CAST(json_extract(metadata_json,'$.discNumber') AS INTEGER)>0 THEN CAST(json_extract(metadata_json,'$.discNumber') AS INTEGER) ELSE 2147483647 END";
        let track_order = "CASE WHEN CAST(json_extract(metadata_json,'$.trackNumber') AS INTEGER)>0 THEN CAST(json_extract(metadata_json,'$.trackNumber') AS INTEGER) WHEN cue_track>0 THEN cue_track ELSE 2147483647 END";

        let mut clauses = vec!["available=1".to_string()];
        let mut base_args: Vec<SqlValue> = Vec::new();
        if let Some(sid) = source_id {
            clauses.push("source_id=?".into());
            base_args.push(SqlValue::Text(sid.to_string()));
        }
        if let Some(term) = query_text {
            clauses.push("(title LIKE ? ESCAPE '\\' OR artist LIKE ? ESCAPE '\\' OR album LIKE ? ESCAPE '\\')".into());
            let pat = format!("%{}%", escape_sql_like(term));
            base_args.push(SqlValue::Text(pat.clone()));
            base_args.push(SqlValue::Text(pat.clone()));
            base_args.push(SqlValue::Text(pat));
        }
        if let Some(aid) = album_id {
            clauses.push(format!("{album_key}=?"));
            base_args.push(SqlValue::Text(aid.to_string()));
        }
        if let Some(art) = artist {
            clauses.push("artist=?".into());
            base_args.push(SqlValue::Text(art.to_string()));
        }
        if favorite {
            clauses.push("favorite=1".into());
        }
        let where_sql = clauses.join(" AND ");

        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM music_tracks WHERE {where_sql}"),
            rusqlite::params_from_iter(base_args.clone()),
            |r| r.get(0),
        )?;

        let mut tracks: Vec<Value> = Vec::new();
        let mut next = String::new();

        if let Some(aid) = album_id {
            let scope = serde_json::to_string(&(source_id, aid, artist, query_text, favorite))?;
            let cursor = if !after.is_empty() {
                let raw_b64 = after
                    .strip_prefix("album-v1:")
                    .ok_or_else(|| DbError::Validation("[MUSIC_CURSOR_EXPIRED] 专辑排序或筛选条件已变化，请从第一页重新读取".into()))?;
                let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(raw_b64.trim_end_matches('='))
                    .map_err(|_| DbError::Validation("[MUSIC_CURSOR_EXPIRED] 专辑排序或筛选条件已变化，请从第一页重新读取".into()))?;
                let c: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| DbError::Validation("[MUSIC_CURSOR_EXPIRED] 专辑排序或筛选条件已变化，请从第一页重新读取".into()))?;
                if c.get("scope").and_then(Value::as_str) != Some(scope.as_str()) {
                    return Err(DbError::Validation("[MUSIC_CURSOR_EXPIRED] 专辑排序或筛选条件已变化，请从第一页重新读取".into()));
                }
                Some((
                    c.get("disc").and_then(Value::as_i64).unwrap_or(0),
                    c.get("track").and_then(Value::as_i64).unwrap_or(0),
                    c.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                    c.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                ))
            } else {
                None
            };
            let mut page_args = base_args.clone();
            let cond = if let Some((d, t, ti, id)) = cursor {
                page_args.push(SqlValue::Integer(d));
                page_args.push(SqlValue::Integer(t));
                page_args.push(SqlValue::Text(ti));
                page_args.push(SqlValue::Text(id));
                format!(" AND ({disc_order},{track_order},title COLLATE NOCASE,id)>(?,?,?,?)")
            } else {
                String::new()
            };
            page_args.push(SqlValue::Integer(limit));
            let sql = format!(
                "SELECT *, {disc_order} AS sort_disc, {track_order} AS sort_track FROM music_tracks
                 WHERE {where_sql}{cond} ORDER BY sort_disc, sort_track, title COLLATE NOCASE, id LIMIT ?"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut last_cursor: Option<(i64, i64, String, String)> = None;
            for r in stmt.query_map(rusqlite::params_from_iter(page_args), |row| {
                let disc: i64 = row.get("sort_disc")?;
                let trk: i64 = row.get("sort_track")?;
                let title: String = row.get("title")?;
                let id: String = row.get("id")?;
                let val = map_music_track_row(row)?;
                Ok((val, disc, trk, title, id))
            })? {
                let (val, disc, trk, title, id) = r?;
                last_cursor = Some((disc, trk, title, id));
                tracks.push(val);
            }
            if tracks.len() == limit as usize {
                if let Some((disc, trk, title, id)) = last_cursor {
                    let payload = serde_json::to_vec(&json!({ "scope": scope, "disc": disc, "track": trk, "title": title, "id": id }))?;
                    next = format!("album-v1:{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload));
                }
            }
        } else {
            let mut page_args = base_args.clone();
            page_args.push(SqlValue::Text(after.to_string()));
            page_args.push(SqlValue::Integer(limit));
            let sql = format!("SELECT * FROM music_tracks WHERE {where_sql} AND id>? ORDER BY id LIMIT ?");
            let mut stmt = conn.prepare(&sql)?;
            for r in stmt.query_map(rusqlite::params_from_iter(page_args), map_music_track_row)? {
                tracks.push(r?);
            }
            if tracks.len() == limit as usize {
                if let Some(last_id) = tracks.last().and_then(|t| t.get("id")).and_then(Value::as_str) {
                    next = last_id.to_string();
                }
            }
        }

        // Single JOIN query eliminates up to 2,000 N+1 representative-track lookups.
        let mut gstmt = conn.prepare(&format!(
            "SELECT t.*, g.album_key AS _album_key, g.track_count AS _track_count FROM (
                 SELECT MIN(id) AS rep_id, {album_key} AS album_key, COUNT(*) AS track_count
                 FROM music_tracks
                 WHERE {where_sql}
                 GROUP BY {album_key}
                 ORDER BY album COLLATE NOCASE
                 LIMIT 2000
             ) g
             JOIN music_tracks t ON t.id = g.rep_id AND t.available = 1
             ORDER BY t.album COLLATE NOCASE"
        ))?;
        let mut albums = Vec::new();
        for row_res in gstmt.query_map(rusqlite::params_from_iter(base_args.clone()), |row| {
            let akey: String = row.get("_album_key")?;
            let count: i64 = row.get("_track_count")?;
            let track = map_music_track_row(row)?;
            Ok((akey, count, track))
        })? {
            let (akey, count, track) = row_res?;
            let title = track
                .get("album")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("未知专辑")
                .to_string();
            let artist_name = track
                .get("albumArtist")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| track.get("artist").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            albums.push(json!({
                "key": akey,
                "title": title,
                "artist": artist_name,
                "track": track,
                "count": count
            }));
        }
        drop(gstmt);

        let album_count: i64 = conn.query_row(
            &format!("SELECT COUNT(DISTINCT {album_key}) FROM music_tracks WHERE {where_sql}"),
            rusqlite::params_from_iter(base_args.clone()),
            |r| r.get(0),
        )?;

        let mut astmt = conn.prepare(&format!(
            "SELECT DISTINCT artist FROM music_tracks WHERE {where_sql} ORDER BY artist COLLATE NOCASE LIMIT 2000"
        ))?;
        let artists: Vec<String> = astmt
            .query_map(rusqlite::params_from_iter(base_args), |r| r.get(0))?
            .filter_map(Result::ok)
            .collect();

        Ok(json!({
            "tracks": tracks,
            "albums": albums,
            "artists": artists,
            "total": total,
            "albumCount": album_count,
            "next": next
        }))
    }

    // ─── Skip Memory (Intro / Outro cross-source persistence) ───────────────

    pub fn get_skip_memory(&self, raw_title: &str) -> Result<Option<Value>, DbError> {
        let key = skip_memory_key(raw_title);
        if key.is_empty() {
            return Ok(None);
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT title_key, display_title, intro_ms, outro_ms, enabled, updated_at FROM skip_memory WHERE title_key=?1",
        )?;
        let row = stmt
            .query_row(params![key], |r| {
                Ok(json!({
                    "titleKey": r.get::<_, String>(0)?,
                    "displayTitle": r.get::<_, String>(1)?,
                    "introMs": r.get::<_, i64>(2)?,
                    "outroMs": r.get::<_, i64>(3)?,
                    "enabled": r.get::<_, i64>(4)? != 0,
                    "updatedAt": r.get::<_, String>(5)?,
                }))
            })
            .optional()?;
        Ok(row)
    }

    pub fn save_skip_memory(
        &self,
        raw_title: &str,
        intro_ms: i64,
        outro_ms: i64,
        enabled: bool,
    ) -> Result<Value, DbError> {
        let key = skip_memory_key(raw_title);
        if key.is_empty() {
            return Err(DbError::Validation("片名不能为空".into()));
        }
        let display = normalize_media_title(raw_title);
        let clean_intro = intro_ms.clamp(0, 15 * 60_000);
        let clean_outro = outro_ms.clamp(0, 15 * 60_000);
        let now = now_iso();
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        if clean_intro == 0 && clean_outro == 0 {
            conn.execute("DELETE FROM skip_memory WHERE title_key=?1", params![key])?;
        } else {
            conn.execute(
                "INSERT INTO skip_memory(title_key, display_title, intro_ms, outro_ms, enabled, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(title_key) DO UPDATE SET
                   display_title=excluded.display_title,
                   intro_ms=excluded.intro_ms,
                   outro_ms=excluded.outro_ms,
                   enabled=excluded.enabled,
                   updated_at=excluded.updated_at",
                params![key, display, clean_intro, clean_outro, if enabled { 1 } else { 0 }, now],
            )?;
            conn.execute(
                "DELETE FROM skip_memory WHERE title_key NOT IN (SELECT title_key FROM skip_memory ORDER BY updated_at DESC LIMIT 500)",
                [],
            )?;
        }
        Ok(json!({
            "titleKey": key,
            "displayTitle": display,
            "introMs": clean_intro,
            "outroMs": clean_outro,
            "enabled": enabled,
            "updatedAt": now,
        }))
    }

    pub fn clear_skip_memory(&self, raw_title: &str) -> Result<bool, DbError> {
        let key = skip_memory_key(raw_title);
        if key.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let n = conn.execute("DELETE FROM skip_memory WHERE title_key=?1", params![key])?;
        Ok(n > 0)
    }

    // ─── Subtitle Bindings (Per-episode persistent external subtitles) ──────

    pub fn get_subtitle_binding(&self, binding_key: &str) -> Result<Option<Value>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT binding_key, file_path, file_name, source, updated_at FROM subtitle_bindings WHERE binding_key=?1",
        )?;
        let row = stmt
            .query_row(params![binding_key], |r| {
                Ok(json!({
                    "bindingKey": r.get::<_, String>(0)?,
                    "path": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "source": r.get::<_, String>(3)?,
                    "updatedAt": r.get::<_, String>(4)?,
                }))
            })
            .optional()?;
        Ok(row)
    }

    pub fn save_subtitle_binding(
        &self,
        binding_key: &str,
        file_path: &str,
        file_name: &str,
        source: &str,
    ) -> Result<(), DbError> {
        let now = now_iso();
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute(
            "INSERT INTO subtitle_bindings(binding_key, file_path, file_name, source, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(binding_key) DO UPDATE SET
               file_path=excluded.file_path,
               file_name=excluded.file_name,
               source=excluded.source,
               updated_at=excluded.updated_at",
            params![binding_key, file_path, file_name, source, now],
        )?;
        conn.execute(
            "DELETE FROM subtitle_bindings WHERE binding_key NOT IN (SELECT binding_key FROM subtitle_bindings ORDER BY updated_at DESC LIMIT 500)",
            [],
        )?;
        Ok(())
    }

    pub fn clear_subtitle_binding(&self, binding_key: &str) -> Result<bool, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let n = conn.execute(
            "DELETE FROM subtitle_bindings WHERE binding_key=?1",
            params![binding_key],
        )?;
        Ok(n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_db_server_side_trust_derivation_and_live_id_guard() {
        let dir = std::env::temp_dir().join(format!("fnd-db-sec-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = AppDatabase::open(&dir.join("test.db")).expect("open test db");

        // Attempt to forge trust="A" on executable T3_JS and T3_JAR sources
        let forged_js = json!({
            "id": "evil-js",
            "name": "Evil JS",
            "kind": "T3_JS",
            "endpoint": "https://example.com/spider.js",
            "enabled": true,
            "trust": "A"
        });
        let saved = db.save_source(&forged_js).expect("save_source");
        assert_eq!(saved.get("trust").and_then(Value::as_str), Some("C"));

        let forged_bulk = vec![
            json!({
                "id": "bulk-jar",
                "name": "Bulk JAR",
                "kind": "T3_JAR",
                "endpoint": "csp_Demo",
                "enabled": true,
                "trust": "A"
            }),
            json!({
                "id": "bulk-cms",
                "name": "Bulk CMS",
                "kind": "T1_JSON",
                "endpoint": "https://example.com/api.php",
                "enabled": true,
                "trust": "C"
            }),
        ];
        db.save_sources_bulk(&forged_bulk).expect("save_sources_bulk");
        assert_eq!(
            db.get_source("bulk-jar").unwrap().unwrap().get("trust").and_then(Value::as_str),
            Some("C")
        );
        assert_eq!(
            db.get_source("bulk-cms").unwrap().unwrap().get("trust").and_then(Value::as_str),
            Some("A")
        );

        // Reject path-traversal live source id
        let bad_live = json!({
            "id": "../escape",
            "name": "Bad Live",
            "endpoint": "fnd-local://../escape"
        });
        assert!(db.save_live_source(&bad_live).is_err());

        // Skip memory cross-source title normalization & persistence
        assert_eq!(normalize_media_title("【4K原盘】庆余年 第二季 HDR10+"), "庆余年");
        assert_eq!(skip_memory_key("庆余年 4K HDR"), skip_memory_key("【蓝光】庆余年 - 第2季"));
        assert_eq!(extract_episode_number("第08集"), Some(8));
        assert_eq!(extract_episode_number("S01E12"), Some(12));
        db.save_skip_memory("【4K】庆余年", 90_000, 120_000, true).unwrap();
        let mem = db.get_skip_memory("庆余年 蓝光版").unwrap().expect("cross-source skip hit");
        assert_eq!(mem["introMs"], 90_000);
        assert_eq!(mem["outroMs"], 120_000);
        assert!(db.clear_skip_memory("庆余年").unwrap());
        assert!(db.get_skip_memory("庆余年").unwrap().is_none());

        // Subtitle bindings persistence
        db.save_subtitle_binding("s1|v1|ep1", "C:\\tmp\\demo.srt", "demo.srt", "online").unwrap();
        let sub = db.get_subtitle_binding("s1|v1|ep1").unwrap().expect("subtitle binding");
        assert_eq!(sub["name"], "demo.srt");
        assert!(db.clear_subtitle_binding("s1|v1|ep1").unwrap());

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
