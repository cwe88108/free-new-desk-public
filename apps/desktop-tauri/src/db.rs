use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Database lock poisoned")]
    Lock,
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
    pub episode_id: Option<String>,
    pub flag: Option<String>,
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episodes: Option<Vec<serde_json::Value>>,
    pub position: f64,
    pub duration: f64,
    pub played_at: String,
}

pub struct AppDatabase {
    conn: Mutex<Connection>,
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
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "cache_size", -16384)?;
        conn.pragma_update(None, "mmap_size", 67_108_864i64)?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Self::ensure_core_tables(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn ensure_core_tables(conn: &Connection) -> Result<(), DbError> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS app_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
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
            "#,
        )?;
        Self::ensure_column(conn, "playback_history", "url", "TEXT NOT NULL DEFAULT ''")?;
        Self::ensure_column(conn, "playback_history", "played_at", "TEXT NOT NULL DEFAULT ''")?;
        Self::ensure_column(conn, "playback_history", "flag", "TEXT")?;
        Self::ensure_column(conn, "playback_history", "episode_id", "TEXT")?;
        Self::ensure_column(conn, "playback_history", "poster", "TEXT")?;
        Self::ensure_column(conn, "playback_history", "episodes_json", "TEXT")?;
        Self::ensure_column(conn, "playback_history", "position", "REAL DEFAULT 0")?;
        Self::ensure_column(conn, "playback_history", "duration", "REAL DEFAULT 0")?;
        Self::migrate_legacy_history_table(conn)?;
        Ok(())
    }

    /// Rebuilds legacy `playback_history` tables that carried a NOT NULL `updated_at` column
    /// without a default, which blocked DataService INSERT statements.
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

    #[allow(dead_code)]
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let value = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(value)
    }

    pub fn set_setting(&self, key: &str, value: &str, now_iso: &str) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute(
            "INSERT INTO settings(key, value, updated_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now_iso],
        )?;
        Ok(())
    }

    pub fn list_public_settings(&self) -> Result<HashMap<String, String>, DbError> {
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
                || k == "live.playlistCleanupQueue"
            {
                continue;
            }
            map.insert(k, v);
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

    pub fn list_history(&self, limit: i64) -> Result<Vec<HistoryRow>, DbError> {
        let safe_limit = limit.clamp(1, 500);
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, source_id, source_name, video_id, video_name, episode_name, COALESCE(url, ''), episode_id, flag, poster, episodes_json, COALESCE(position, 0), COALESCE(duration, 0), COALESCE(played_at, '')
             FROM playback_history ORDER BY played_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![safe_limit], |row| {
            let episodes_raw: Option<String> = row.get(10)?;
            let episodes = episodes_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok());
            Ok(HistoryRow {
                id: row.get(0)?,
                source_id: row.get(1)?,
                source_name: row.get(2)?,
                video_id: row.get(3)?,
                video_name: row.get(4)?,
                episode_name: row.get(5)?,
                url: row.get(6)?,
                episode_id: row.get(7)?,
                flag: row.get(8)?,
                poster: row.get(9)?,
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
}
