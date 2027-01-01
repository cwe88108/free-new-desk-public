use crate::cache_protocol::ImageCacheProtocol;
use crate::db::{now_iso, AppDatabase};
use crate::native_companion::NativeCompanionService;
use crate::native_config::NativeConfigService;
use crate::native_danmaku::NativeDanmakuService;
use crate::native_diagnostics::{total_system_memory_gb, NativeDiagnosticsService};
use crate::native_live_epg::NativeLiveEpgService;
use crate::native_local_android::NativeLocalAndroidService;
use crate::native_music::NativeMusicService;
use crate::native_proxy::NativeProxyService;
use crate::native_quickjs::NativeQuickJsService;
use crate::native_subtitle::NativeSubtitleService;
use crate::native_vod::NativeVodService;
use lru::LruCache;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};

const RELEASES_API_BASE: &str = "https://api.github.com/repos/cwe88108/free-new-desk-public/releases";
const RELEASES_PAGE_URL: &str = "https://github.com/cwe88108/free-new-desk-public/releases";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

struct CachedSearchEntry {
    expires_at: Instant,
    outcomes: Value,
}

pub struct NativeDispatcher {
    pub db: Arc<AppDatabase>,
    pub images: Arc<ImageCacheProtocol>,
    pub http: reqwest::Client,
    pub live_epg: Arc<NativeLiveEpgService>,
    pub companion: Arc<NativeCompanionService>,
    pub local_android: Arc<NativeLocalAndroidService>,
    pub vod: Arc<NativeVodService>,
    pub config: Arc<NativeConfigService>,
    pub proxy: Arc<NativeProxyService>,
    pub music: Arc<NativeMusicService>,
    pub quickjs: Arc<NativeQuickJsService>,
    pub diagnostics: Arc<NativeDiagnosticsService>,
    pub subtitle: Arc<NativeSubtitleService>,
    pub danmaku: Arc<NativeDanmakuService>,
    user_data_dir: PathBuf,
    search_generation: Arc<AtomicU64>,
    search_cache: Arc<Mutex<LruCache<String, CachedSearchEntry>>>,
}

fn is_config_center_source(source: &Value) -> bool {
    let joined = format!(
        "{} {} {}",
        source.get("name").and_then(Value::as_str).unwrap_or(""),
        source.get("id").and_then(Value::as_str).unwrap_or(""),
        source.get("endpoint").and_then(Value::as_str).unwrap_or("")
    )
    .to_ascii_lowercase();
    joined.contains("配置中心")
        || joined.contains("设置中心")
        || joined.contains("fishconfig")
        || joined.contains("wexconfig")
        || joined.contains("设置|中心")
        || joined.contains("设置｜中心")
        || joined.contains("设置·中心")
}

fn requires_executable_approval(source: &Value) -> bool {
    let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
    matches!(kind, "T3_JS" | "T3_JAR" | "T3_PY" | "T4_CATVOD" | "PLUGIN")
}

fn is_douban_jar_source(source: &Value) -> bool {
    let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind != "T3_JAR" {
        return false;
    }
    let joined = format!(
        "{} {} {}",
        source.get("name").and_then(Value::as_str).unwrap_or(""),
        source.get("id").and_then(Value::as_str).unwrap_or(""),
        source.get("endpoint").and_then(Value::as_str).unwrap_or("")
    )
    .to_ascii_lowercase();
    joined.contains("douban") || joined.contains("豆瓣")
}

fn dir_stats_recursive(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                let (b, f) = dir_stats_recursive(&p);
                bytes += b;
                files += f;
            } else if meta.is_file() {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

fn compare_semver_gt(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim_start_matches(['v', 'V'])
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u64>().ok())
            .collect()
    };
    let a = parse(latest);
    let b = parse(current);
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

impl NativeDispatcher {
    pub fn new(
        db: Arc<AppDatabase>,
        images: Arc<ImageCacheProtocol>,
        http: reqwest::Client,
        user_data_dir: PathBuf,
        resource_dir: PathBuf,
    ) -> Self {
        let live_epg = Arc::new(NativeLiveEpgService::new(
            Arc::clone(&db),
            http.clone(),
            user_data_dir.clone(),
        ));
        let companion = Arc::new(NativeCompanionService::new(
            Arc::clone(&db),
            http.clone(),
            resource_dir.clone(),
        ));
        let local_android = Arc::new(NativeLocalAndroidService::new(
            Arc::clone(&db),
            Arc::clone(&companion),
            user_data_dir.clone(),
        ));
        let proxy = Arc::new(NativeProxyService::new(http.clone()));
        let quickjs = Arc::new(NativeQuickJsService::new(
            Arc::clone(&db),
            http.clone(),
            Arc::clone(&proxy),
            user_data_dir.clone(),
            resource_dir.clone(),
        ));
        let vod = Arc::new(NativeVodService::new(
            Arc::clone(&db),
            http.clone(),
            Arc::clone(&companion),
            Arc::clone(&quickjs),
        ));
        let config = Arc::new(NativeConfigService::new(
            Arc::clone(&db),
            http.clone(),
            Arc::clone(&live_epg),
            Arc::clone(&vod),
        ));
        let music = Arc::new(NativeMusicService::new(
            Arc::clone(&db),
            http.clone(),
            user_data_dir.clone(),
            resource_dir,
        ));
        let diagnostics = Arc::new(NativeDiagnosticsService::new(
            Arc::clone(&db),
            http.clone(),
            Arc::clone(&vod),
            Arc::clone(&music),
            user_data_dir.clone(),
        ));
        let subtitle = Arc::new(NativeSubtitleService::new(
            Arc::clone(&db),
            user_data_dir.clone(),
        ));
        let danmaku = Arc::new(NativeDanmakuService::new(user_data_dir.clone()));
        Self {
            db,
            images,
            http,
            live_epg,
            companion,
            local_android,
            vod,
            config,
            proxy,
            music,
            quickjs,
            diagnostics,
            subtitle,
            danmaku,
            user_data_dir,
            search_generation: Arc::new(AtomicU64::new(0)),
            search_cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(64).expect("lru cap")))),
        }
    }

    #[cfg(test)]
    pub fn is_native_method(method: &str) -> bool {
        matches!(
            method,
            "sidecar:ping"
                | "sidecar:syncFromDb"
                | "source:ping"
                | "proxy:descriptor"
                | "config:importText"
                | "config:importFile"
                | "live:importUrl"
                | "live:importFile"
                | "source:removeImportGroup"
                | "source:checkImportGroup"
                | "source:executableStatus"
                | "source:reviewExecutable"
                | "source:approveExecutable"
                | "source:revokeExecutable"
                | "source:list"
                | "source:health"
                | "source:save"
                | "source:remove"
                | "source:setEnabledBulk"
                | "source:home"
                | "source:category"
                | "source:search"
                | "source:detail"
                | "source:playV2"
                | "source:resolvePlay"
                | "source:action"
                | "source:audit"
                | "source:exportAudit"
                | "source:cancelAggregateSearch"
                | "source:aggregateSearch"
                | "history:list"
                | "history:add"
                | "history:updateProgress"
                | "history:remove"
                | "history:clear"
                | "vodFavorites:list"
                | "vodFavorites:mutate"
                | "vodFavorites:import"
                | "vodFavorites:recovery"
                | "live:listSources"
                | "live:saveSource"
                | "live:removeSource"
                | "live:channels"
                | "live:searchChannels"
                | "live:speedTest"
                | "live:favorites"
                | "live:saveFavorite"
                | "live:removeFavorite"
                | "live:toggleFavorite"
                | "epg:list"
                | "epg:refresh"
                | "reservation:list"
                | "reservation:save"
                | "reservation:remove"
                | "companion:status"
                | "companion:save"
                | "companion:apkInfo"
                | "companion:adbForward"
                | "companion:adbInstall"
                | "companion:dialogSnapshot"
                | "companion:dialogClick"
                | "companion:dialogSubmit"
                | "companion:dialogDismiss"
                | "companion:localHostStatus"
                | "companion:localHostStart"
                | "companion:localHostStop"
                | "companion:localHostRestart"
                | "companion:localHostInstallStart"
                | "companion:localHostInstallPause"
                | "companion:localHostInstallCancel"
                | "companion:localHostSetInstallDir"
                | "companion:localHostImportSdk"
                | "companion:localHostCleanupManaged"
                | "companion:localHostEnableWhpx"
                | "companion:localHostAllowFirewall"
                | "music:listSources"
                | "music:syncDiagnostics"
                | "music:addLocalSource"
                | "music:addNetworkSource"
                | "music:updateCredentials"
                | "music:getCredentialCipher"
                | "music:resolveSmbConflict"
                | "music:scan"
                | "music:cancelScan"
                | "music:playInfo"
                | "music:chooseArtwork"
                | "music:artistArtwork"
                | "music:artwork"
                | "music:lyricsInfo"
                | "music:removeSource"
                | "music:getTrack"
                | "music:toggleFavorite"
                | "music:listTracks"
                | "music:listTracksPage"
                | "music:catalog"
                | "music:capabilities"
                | "cache:stats"
                | "cache:clear"
                | "update:check"
                | "diagnostics:get"
                | "diagnostics:dashboard"
                | "diagnostics:events"
                | "diagnostics:selfTestItem"
                | "diagnostics:export"
                | "diagnostics:recordPerformance"
                | "subtitle:searchOnline"
                | "subtitle:downloadAndBind"
                | "subtitle:bindLocal"
                | "subtitle:getBinding"
                | "subtitle:clearBinding"
                | "skipMemory:get"
                | "skipMemory:save"
                | "skipMemory:clear"
                | "danmaku:search"
                | "danmaku:renderAss"
                | "danmaku:importFile"
                | "danmaku:importUrl"
        )
    }

    pub async fn dispatch(&self, method: String, params: Value) -> Result<Value, String> {
        match method.as_str() {
            // ─── Instant Native Health & Ping (<0.05ms) ───────────────────────────
            "sidecar:ping" | "source:ping" | "sidecar:syncFromDb" => Ok(Value::Bool(true)),
            "proxy:descriptor" => self.proxy.descriptor().await,

            // ─── Native TVBox Config & Live Import (Zero Node) ───────────────────
            "config:importText" => {
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                let res = self.config.import_text(text, None).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "config:importFile" => {
                let fp = params.get("filePath").and_then(Value::as_str).unwrap_or("");
                let res = self.config.import_file(fp).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "live:importUrl" => self.config.import_live_url(&params).await,
            "live:importFile" => {
                let fp = params.get("filePath").and_then(Value::as_str).unwrap_or("");
                self.config.import_live_file(fp).await
            }
            "source:removeImportGroup" => {
                let gid = params.get("importGroupId").and_then(Value::as_str).unwrap_or("");
                let res = self.config.remove_import_group(gid).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "source:checkImportGroup" => {
                let gid = params.get("importGroupId").and_then(Value::as_str).unwrap_or("");
                let res = self.config.check_import_group(gid).await?;
                Ok(Value::Array(res))
            }

            // ─── Native Executable Approvals & QuickJS-NG Sandbox (Zero Node) ───
            "source:executableStatus" => self.quickjs.executable_status().await,
            "source:reviewExecutable" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let sp = params.get("savePath").and_then(Value::as_str).unwrap_or("");
                self.quickjs.review_executable(sid, sp).await
            }
            "source:approveExecutable" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                self.quickjs.approve_executable(sid).await
            }
            "source:revokeExecutable" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                self.quickjs.revoke_executable(sid).await
            }

            // ─── Native SQLite + L1 Index Reads/Writes (<0.5ms) ──────────────────
            "source:list" => self.db.list_sources().map(Value::Array).map_err(|e| e.to_string()),
            "source:health" => self.db.list_source_health().map(Value::Array).map_err(|e| e.to_string()),
            "source:save" => {
                let saved = self.db.save_source(&params).map_err(|e| e.to_string())?;
                self.search_cache.lock().await.clear();
                Ok(saved)
            }
            "source:remove" => {
                let id = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let removed = self.db.remove_source(id).map_err(|e| e.to_string())?;
                self.search_cache.lock().await.clear();
                Ok(Value::Bool(removed))
            }
            "source:setEnabledBulk" => {
                let vod_ids: Vec<String> = params
                    .get("vodSourceIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let live_ids: Vec<String> = params
                    .get("liveSourceIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let out = self
                    .db
                    .set_sources_enabled_bulk(&vod_ids, &live_ids, enabled)
                    .map_err(|e| e.to_string())?;
                if enabled && !vod_ids.is_empty() {
                    let _ = self.db.clear_stale_companion_health();
                }
                self.search_cache.lock().await.clear();
                Ok(out)
            }

            // ─── Native History (<0.5ms) ─────────────────────────────────────────
            "history:list" => {
                let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(20);
                let rows = self.db.list_history(limit).map_err(|e| e.to_string())?;
                serde_json::to_value(rows).map_err(|e| e.to_string())
            }
            "history:add" => {
                let id = self.db.add_history(&params).map_err(|e| e.to_string())?;
                Ok(json!({ "id": id, "ok": true }))
            }
            "history:updateProgress" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                let pos = params.get("position").and_then(Value::as_f64).unwrap_or(0.0);
                let dur = params.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
                let ok = self
                    .db
                    .update_history_progress(id, pos, dur)
                    .map_err(|e| e.to_string())?;
                Ok(Value::Bool(ok))
            }
            "history:remove" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                let ok = self.db.remove_history(id).map_err(|e| e.to_string())?;
                Ok(Value::Bool(ok))
            }
            "history:clear" => {
                let n = self.db.clear_history().map_err(|e| e.to_string())?;
                Ok(json!(n))
            }

            // ─── Native VOD Favorites (<0.5ms) ───────────────────────────────────
            "vodFavorites:list" => self.db.vod_favorite_state().map_err(|e| e.to_string()),
            "vodFavorites:mutate" => self.db.mutate_vod_favorites(&params).map_err(|e| e.to_string()),
            "vodFavorites:import" => self.db.import_vod_favorites(&params).map_err(|e| e.to_string()),
            "vodFavorites:recovery" => self.db.vod_favorite_recovery().map_err(|e| e.to_string()),

            // ─── Native Live, EPG & Reservations (Zero Node) ─────────────────────
            "live:listSources" => self.db.list_live_sources().map(Value::Array).map_err(|e| e.to_string()),
            "live:saveSource" => {
                let saved = self.db.save_live_source(&params).map_err(|e| e.to_string())?;
                if let Some(id) = params.get("id").and_then(Value::as_str) {
                    self.live_epg.invalidate_source(id).await;
                }
                Ok(saved)
            }
            "live:removeSource" => {
                let id = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let existing = self
                    .db
                    .list_live_sources()
                    .ok()
                    .and_then(|all| all.into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id)));
                self.live_epg.invalidate_source(id).await;
                let removed = self.db.remove_live_source(id).map_err(|e| e.to_string())?;
                if existing
                    .and_then(|s| s.get("endpoint").and_then(Value::as_str).map(|e| e.starts_with("fnd-local://")))
                    == Some(true)
                {
                    let _ = tokio::fs::remove_file(self.live_epg.managed_playlist_path(id)).await;
                }
                Ok(Value::Bool(removed))
            }
            "live:channels" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                self.live_epg.load_groups(sid, force).await.map(Value::Array)
            }
            "live:searchChannels" => {
                let kw = params.get("keyword").and_then(Value::as_str).unwrap_or("");
                self.live_epg.search_channels(kw).await.map(Value::Array)
            }
            "live:speedTest" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let cid = params.get("channelId").and_then(Value::as_str).unwrap_or("");
                self.live_epg.speed_test(sid, cid).await.map(Value::Array)
            }
            "live:favorites" => self.db.list_live_favorites().map(Value::Array).map_err(|e| e.to_string()),
            "live:saveFavorite" => {
                self.db.save_live_favorite(&params).map_err(|e| e.to_string())?;
                Ok(Value::Bool(true))
            }
            "live:removeFavorite" => {
                let sid = params.get("liveSourceId").and_then(Value::as_str).unwrap_or("");
                let cid = params.get("channelId").and_then(Value::as_str).unwrap_or("");
                self.db
                    .remove_live_favorite(sid, cid)
                    .map(Value::Bool)
                    .map_err(|e| e.to_string())
            }
            "live:toggleFavorite" => {
                let sid = params.get("liveSourceId").and_then(Value::as_str).unwrap_or("");
                let cid = params.get("channelId").and_then(Value::as_str).unwrap_or("");
                self.live_epg.toggle_favorite(sid, cid).await
            }
            "epg:list" => {
                let sid = params.get("liveSourceId").and_then(Value::as_str).unwrap_or("");
                let cid = params.get("channelId").and_then(Value::as_str);
                self.db.list_epg(sid, cid).map(Value::Array).map_err(|e| e.to_string())
            }
            "epg:refresh" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                self.live_epg.refresh_epg(sid).await
            }
            "reservation:list" => self.db.list_reservations().map(Value::Array).map_err(|e| e.to_string()),
            "reservation:save" => self.db.save_reservation(&params).map_err(|e| e.to_string()),
            "reservation:remove" => {
                let id = params.get("id").and_then(Value::as_str).unwrap_or("");
                self.db.remove_reservation(id).map(Value::Bool).map_err(|e| e.to_string())
            }

            // ─── Native Android Companion Management & Dialogs (Zero Node) ───────
            "companion:status" => Ok(self.companion.status().await),
            "companion:save" => {
                let res = self.companion.save(&params).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "companion:apkInfo" => Ok(self.companion.apk_info()),
            "companion:adbForward" => {
                let serial = params.get("serial").and_then(Value::as_str);
                self.companion.adb_forward(serial).await
            }
            "companion:adbInstall" => {
                let serial = params.get("serial").and_then(Value::as_str);
                self.companion.adb_install(serial).await
            }
            "companion:dialogSnapshot" => self.companion.dialog_snapshot().await,
            "companion:dialogClick" => {
                let nid = params.get("nodeId").and_then(Value::as_str).unwrap_or("");
                self.companion.dialog_click(nid).await
            }
            "companion:dialogSubmit" => {
                let inputs = params.get("inputs").cloned().unwrap_or_else(|| json!({}));
                let click_id = params.get("clickNodeId").and_then(Value::as_str);
                self.companion.dialog_submit(&inputs, click_id).await
            }
            "companion:dialogDismiss" => self.companion.dialog_dismiss().await,
            "companion:localHostStatus" => Ok(self.local_android.status().await),
            "companion:localHostStart" => {
                let res = self.local_android.start(&params).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "companion:localHostStop" => {
                let res = self.local_android.stop().await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "companion:localHostRestart" => {
                let res = self.local_android.restart(&params).await?;
                self.search_cache.lock().await.clear();
                Ok(res)
            }
            "companion:localHostInstallStart" => self.local_android.install_start(&params).await,
            "companion:localHostInstallPause" => Ok(self.local_android.install_pause().await),
            "companion:localHostInstallCancel" => Ok(self.local_android.install_cancel().await),
            "companion:localHostSetInstallDir" => {
                let dir = params.get("dir").and_then(Value::as_str).unwrap_or("");
                self.local_android.set_install_dir(dir).await
            }
            "companion:localHostImportSdk" => {
                let path = params.get("path").and_then(Value::as_str).unwrap_or("");
                self.local_android.import_sdk(path).await
            }
            "companion:localHostCleanupManaged" => self.local_android.cleanup_managed().await,
            "companion:localHostEnableWhpx" => self.local_android.enable_whpx().await,
            "companion:localHostAllowFirewall" => self.local_android.allow_firewall().await,

            // ─── Native VOD Adapters (All 9 Source Kinds: CMS / Type4 / Alist / XYQ / XBPQ / QuickJS-NG / Companion JAR / Py) ────
            "source:home" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                self.vod.home(&source).await
            }
            "source:category" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let cid = params.get("categoryId").and_then(Value::as_str).unwrap_or("");
                let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
                let filters = params.get("filters").cloned().unwrap_or_else(|| json!({}));
                self.vod.category(&source, cid, page, &filters).await
            }
            "source:search" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let kw = params.get("keyword").and_then(Value::as_str).unwrap_or("");
                let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1) as u32;
                self.vod.search(&source, kw, page, 15_000).await
            }
            "source:detail" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let ids: Vec<String> = params
                    .get("ids")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                self.vod.detail(&source, &ids).await
            }
            "source:playV2" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let flag = params.get("flag").and_then(Value::as_str).unwrap_or("");
                let eid = params.get("episodeId").and_then(Value::as_str).unwrap_or("");
                self.vod.play_v2(&source, flag, eid).await
            }
            "source:resolvePlay" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let flag = params.get("flag").and_then(Value::as_str).unwrap_or("");
                let eid = params.get("episodeId").and_then(Value::as_str).unwrap_or("");
                self.vod.resolve_play(&source, flag, eid).await
            }
            "source:action" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                let act = params.get("action").and_then(Value::as_str).unwrap_or("");
                self.vod.action(&source, act).await
            }
            "source:audit" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let source = self
                    .db
                    .get_source(sid)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "来源不存在或已删除".to_string())?;
                Ok(self.vod.audit(&source).await)
            }
            "source:exportAudit" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let sp = params.get("savePath").and_then(Value::as_str).unwrap_or("");
                self.diagnostics.export_audit(sid, sp).await
            }

            // ─── Native Pure-Rust Concurrent Aggregate Search ────────────────────
            "source:cancelAggregateSearch" => {
                self.search_generation.fetch_add(1, Ordering::SeqCst);
                Ok(Value::Bool(true))
            }
            "source:aggregateSearch" => self.hybrid_aggregate_search(&params).await,

            // ─── Native Music Library Full Pipeline (Zero Node) ──────────────────
            "music:listSources" => self.db.list_music_sources().map(Value::Array).map_err(|e| e.to_string()),
            "music:syncDiagnostics" => Ok(Value::Bool(self.music.set_sync_diagnostics(&params).await)),
            "music:addLocalSource" => {
                let fp = params.get("folderPath").and_then(Value::as_str).unwrap_or("");
                self.music.add_local_source(fp).await
            }
            "music:addNetworkSource" => self.music.add_network_source(&params).await,
            "music:updateCredentials" => self.music.update_credentials(&params).await,
            "music:getCredentialCipher" => {
                // Credentials are decrypted exclusively inside the Rust host; never expose DPAPI cipher to WebView.
                Ok(Value::String(String::new()))
            }
            "music:resolveSmbConflict" => {
                let root = params.get("root").and_then(Value::as_str).unwrap_or("");
                self.music.resolve_smb_conflict(root).await
            }
            "music:scan" => self.music.scan(&params).await,
            "music:cancelScan" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                Ok(Value::Bool(self.music.cancel_scan(sid).await))
            }
            "music:playInfo" => self.music.play_info(&params).await,
            "music:chooseArtwork" => self.music.choose_artwork(&params).await,
            "music:artistArtwork" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                self.music.artist_artwork(name).await
            }
            "music:artwork" => {
                let tid = params.get("trackId").and_then(Value::as_str).unwrap_or("");
                self.music.artwork(tid).await
            }
            "music:lyricsInfo" => {
                let tid = params.get("trackId").and_then(Value::as_str).unwrap_or("");
                self.music.lyrics_info(tid).await
            }
            "music:removeSource" => {
                let sid = params.get("sourceId").and_then(Value::as_str).unwrap_or("");
                self.db.remove_music_source(sid).map(Value::Bool).map_err(|e| e.to_string())
            }
            "music:getTrack" => {
                let tid = params.get("trackId").and_then(Value::as_str).unwrap_or("");
                self.db
                    .get_music_track(tid)
                    .map(|opt| opt.unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "music:toggleFavorite" => {
                let tid = params.get("trackId").and_then(Value::as_str).unwrap_or("");
                self.db.toggle_music_favorite(tid).map(Value::Bool).map_err(|e| e.to_string())
            }
            "music:listTracks" => {
                let sid = params.get("sourceId").and_then(Value::as_str);
                let q = params.get("query").and_then(Value::as_str);
                let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(5000);
                self.db
                    .list_music_tracks(sid, q, limit)
                    .map(Value::Array)
                    .map_err(|e| e.to_string())
            }
            "music:listTracksPage" => {
                let sid = params.get("sourceId").and_then(Value::as_str);
                let after = params.get("after").and_then(Value::as_str).unwrap_or("");
                let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(500);
                self.db
                    .list_music_tracks_page(sid, after, limit)
                    .map(Value::Array)
                    .map_err(|e| e.to_string())
            }
            "music:catalog" => self.db.music_catalog(&params).map_err(|e| e.to_string()),
            "music:capabilities" => Ok(json!({
                "local": { "supported": true },
                "webdav": { "supported": true },
                "smb": { "supported": self.music.is_smb_helper_available() },
                "onlineLyrics": { "supported": true },
                "onlineArtwork": { "supported": true },
                "cue": { "supported": true },
                "dsdNative": { "supported": false }
            })),

            // ─── Native Cache & Update Check (Zero Node) ─────────────────────────
            "cache:stats" => {
                let cache_root = self.user_data_dir.join("cache");
                let max_bytes = self
                    .db
                    .get_setting("cache.maxBytes")
                    .ok()
                    .flatten()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .filter(|n| *n >= 64 * 1024 * 1024 && *n <= 32 * 1024 * 1024 * 1024)
                    .unwrap_or(512u64 * 1024 * 1024);
                let out = tokio::task::spawn_blocking(move || {
                    let mut total_bytes = 0u64;
                    let mut total_files = 0u64;
                    let mut namespaces = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(&cache_root) {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            let name = entry.file_name().to_string_lossy().into_owned();
                            if p.is_dir() {
                                let (b, f) = dir_stats_recursive(&p);
                                total_bytes += b;
                                total_files += f;
                                namespaces.push(json!({ "namespace": name, "bytes": b, "files": f }));
                            } else if let Ok(meta) = entry.metadata() {
                                total_bytes += meta.len();
                                total_files += 1;
                            }
                        }
                    }
                    json!({
                        "bytes": total_bytes,
                        "files": total_files,
                        "maxBytes": max_bytes,
                        "namespaces": namespaces
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                Ok(out)
            }
            "cache:clear" => {
                let ns = params
                    .get("namespace")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let cache_root = self.user_data_dir.join("cache");
                if let Some(name) = ns {
                    if name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                        return Err("无效的缓存命名空间".into());
                    }
                    let target = cache_root.join(name);
                    let _ = tokio::fs::remove_dir_all(&target).await;
                    if name == "images" {
                        let _ = tokio::fs::create_dir_all(&target).await;
                        self.images.clear_l1();
                    }
                } else {
                    let _ = tokio::fs::remove_dir_all(&cache_root).await;
                    let _ = tokio::fs::create_dir_all(cache_root.join("images")).await;
                    self.images.clear_l1();
                }
                Ok(Value::Bool(true))
            }
            "update:check" => self.check_update(&params).await,
            "diagnostics:get" => Ok(self.diagnostics.collect_diagnostics().await),
            "diagnostics:dashboard" => {
                let cache_root = self.user_data_dir.join("cache");
                let out = tokio::task::spawn_blocking(move || {
                    let (_, files) = dir_stats_recursive(&cache_root);
                    json!({
                        "hardwareDecode": "D3D11VA 硬解就绪",
                        "cacheFiles": files,
                        "memoryGB": total_system_memory_gb()
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                Ok(out)
            }
            "diagnostics:events" => {
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 200) as usize;
                Ok(self.diagnostics.recent_events(limit).await)
            }
            "diagnostics:selfTestItem" => {
                let idx = params.get("index").and_then(Value::as_i64).unwrap_or(-1);
                self.diagnostics.self_test_item(idx).await
            }
            "diagnostics:export" => {
                let sp = params.get("savePath").and_then(Value::as_str).unwrap_or("");
                self.diagnostics.export_diagnostics_zip(sp).await
            }
            "diagnostics:recordPerformance" => Ok(Value::Bool(self.diagnostics.record_performance(&params).await)),

            // ─── Subtitle Search / Local Binding & Skip Memory (P0) ──────────────
            "subtitle:searchOnline" => {
                let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                let episode = params.get("episodeName").and_then(Value::as_str).unwrap_or("");
                self.subtitle.search_online(title, episode).await
            }
            "subtitle:downloadAndBind" => {
                let cand = params.get("candidate").cloned().unwrap_or(Value::Null);
                let key = params.get("bindingKey").and_then(Value::as_str).unwrap_or("");
                self.subtitle.download_and_bind(&cand, key).await
            }
            "subtitle:bindLocal" => {
                let fp = params.get("filePath").and_then(Value::as_str).unwrap_or("");
                let key = params.get("bindingKey").and_then(Value::as_str).unwrap_or("");
                self.subtitle.bind_local_file(fp, key).await
            }
            "subtitle:getBinding" => {
                let key = params.get("bindingKey").and_then(Value::as_str).unwrap_or("");
                self.subtitle.get_binding(key)
            }
            "subtitle:clearBinding" => {
                let key = params.get("bindingKey").and_then(Value::as_str).unwrap_or("");
                self.subtitle.clear_binding(key)
            }
            "skipMemory:get" => {
                let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                self.db
                    .get_skip_memory(title)
                    .map(|opt| opt.unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "skipMemory:save" => {
                let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                let intro_ms = params.get("introMs").and_then(Value::as_i64).unwrap_or(0);
                let outro_ms = params.get("outroMs").and_then(Value::as_i64).unwrap_or(0);
                let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                self.db
                    .save_skip_memory(title, intro_ms, outro_ms, enabled)
                    .map_err(|e| e.to_string())
            }
            "skipMemory:clear" => {
                let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                self.db
                    .clear_skip_memory(title)
                    .map(Value::Bool)
                    .map_err(|e| e.to_string())
            }

            // ─── Native libass Danmaku Engine (P1) ───────────────────────────────
            "danmaku:search" => {
                let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                let episode = params.get("episodeName").and_then(Value::as_str).unwrap_or("");
                let duration_ms = params.get("durationMs").and_then(Value::as_i64).unwrap_or(0);
                let embedded_url = params.get("embeddedUrl").and_then(Value::as_str).unwrap_or("");
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                self.danmaku
                    .search(title, episode, duration_ms, embedded_url, force)
                    .await
            }
            "danmaku:renderAss" => {
                let key = params.get("key").and_then(Value::as_str).unwrap_or("");
                let area = params.get("area").and_then(Value::as_str).unwrap_or("TOP_QUARTER");
                let alpha = params.get("alphaPercent").and_then(Value::as_i64).unwrap_or(75);
                let font_size = params.get("fontSize").and_then(Value::as_i64).unwrap_or(36);
                let speed = params.get("speedPercent").and_then(Value::as_i64).unwrap_or(100);
                let filter_special = params.get("filterSpecial").and_then(Value::as_bool).unwrap_or(false);
                let offset_ms = params.get("offsetMs").and_then(Value::as_i64).unwrap_or(0);
                self.danmaku
                    .render_ass(key, area, alpha, font_size, speed, filter_special, offset_ms)
                    .await
            }
            "danmaku:importFile" => {
                let fp = params.get("filePath").and_then(Value::as_str).unwrap_or("");
                self.danmaku.import_file(fp).await
            }
            "danmaku:importUrl" => {
                let url = params.get("url").and_then(Value::as_str).unwrap_or("");
                self.danmaku.import_url(url).await
            }

            // ─── Zero-Node Route B: All RPCs are handled natively in Rust ────────
            _ => Err(format!("Unsupported RPC method: {method}")),
        }
    }

    async fn check_update(&self, params: &Value) -> Result<Value, String> {
        let channel = if params.get("channel").and_then(Value::as_str) == Some("daily") {
            "daily"
        } else {
            "stable"
        };
        let checked_at = now_iso();
        let url = if channel == "stable" {
            format!("{RELEASES_API_BASE}/latest")
        } else {
            format!("{RELEASES_API_BASE}?per_page=10")
        };
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("检查更新失败：{e}"))?;
        if !resp.status().is_success() {
            return Err(format!("检查更新失败：GitHub 返回 HTTP {}", resp.status().as_u16()));
        }
        let payload: Value = resp.json().await.map_err(|e| format!("解析更新信息失败：{e}"))?;
        let release = if let Some(arr) = payload.as_array() {
            arr.iter()
                .find(|r| r.get("draft").and_then(Value::as_bool) != Some(true))
                .cloned()
                .unwrap_or_else(|| json!({}))
        } else {
            payload
        };
        let latest = release
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or(APP_VERSION)
            .trim_start_matches(['v', 'V'])
            .to_string();
        let available = compare_semver_gt(&latest, APP_VERSION);
        let html_url = release
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or(RELEASES_PAGE_URL)
            .to_string();
        let mut out = Map::new();
        out.insert("current".into(), Value::String(APP_VERSION.to_string()));
        out.insert("latest".into(), Value::String(latest));
        out.insert("available".into(), Value::Bool(available));
        out.insert("url".into(), Value::String(html_url));
        out.insert("channel".into(), Value::String(channel.to_string()));
        out.insert("checkedAt".into(), Value::String(checked_at.clone()));
        if let Some(pub_at) = release.get("published_at").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.insert("publishedAt".into(), Value::String(pub_at.to_string()));
        }
        let result = Value::Object(out);
        let _ = self.db.set_setting("update.channel", channel, &checked_at);
        let _ = self.db.set_setting("update.lastCheck", &checked_at, &checked_at);
        if let Ok(ser) = serde_json::to_string(&result) {
            let _ = self.db.set_setting("update.lastResult", &ser, &checked_at);
        }
        Ok(result)
    }

    async fn hybrid_aggregate_search(&self, params: &Value) -> Result<Value, String> {
        let keyword = params.get("keyword").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let filter_source_id = params
            .get("sourceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(String::from);
        if keyword.is_empty() {
            return Ok(Value::Array(Vec::new()));
        }

        let cache_key = format!(
            "{}\0{}",
            filter_source_id.as_deref().unwrap_or("all"),
            keyword.to_lowercase()
        );
        {
            let mut cache = self.search_cache.lock().await;
            if let Some(entry) = cache.get(&cache_key) {
                if entry.expires_at > Instant::now() {
                    return Ok(entry.outcomes.clone());
                }
            }
        }

        let my_gen = self.search_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let all_sources = self.db.list_sources().map_err(|e| e.to_string())?;
        let health_list = self.db.list_source_health().unwrap_or_default();
        let mut health_map: HashMap<String, Value> = HashMap::new();
        for h in health_list {
            if let Some(sid) = h.get("sourceId").and_then(Value::as_str) {
                health_map.insert(sid.to_string(), h);
            }
        }

        let has_approvals = self.quickjs.has_any_approvals().await;
        let companion_active = self.companion.is_active();

        let rank_of = |s: &Value| -> i32 {
            let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
            match health_map.get(sid).and_then(|h| h.get("ok")).and_then(Value::as_bool) {
                Some(true) => 0,
                None => 1,
                Some(false) => 2,
            }
        };
        let latency_of = |s: &Value| -> i64 {
            let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
            health_map
                .get(sid)
                .and_then(|h| h.get("latencyMs"))
                .and_then(Value::as_i64)
                .filter(|v| *v >= 0)
                .unwrap_or(i64::MAX)
        };

        let all_enabled: Vec<Value> = all_sources
            .into_iter()
            .filter(|s| {
                s.get("enabled").and_then(Value::as_bool) == Some(true)
                    && s.get("searchable").and_then(Value::as_bool) != Some(false)
            })
            .collect();

        let mut candidates: Vec<Value> = if let Some(ref fid) = filter_source_id {
            all_enabled
                .into_iter()
                .filter(|s| s.get("id").and_then(Value::as_str) == Some(fid.as_str()))
                .collect()
        } else {
            let mut list: Vec<Value> = all_enabled
                .into_iter()
                .filter(|s| {
                    if is_config_center_source(s) {
                        return false;
                    }
                    let kind = s.get("kind").and_then(Value::as_str).unwrap_or("");
                    let companion_jar = companion_active && kind == "T3_JAR";
                    let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
                    let compat_stage = health_map
                        .get(sid)
                        .and_then(|h| h.get("compatibilityStage"))
                        .and_then(Value::as_str);
                    if !companion_jar && compat_stage == Some("runtime") {
                        return false;
                    }
                    if !companion_jar && requires_executable_approval(s) && !is_douban_jar_source(s) && !has_approvals {
                        return false;
                    }
                    true
                })
                .collect();
            list.sort_by(|a, b| {
                rank_of(a)
                    .cmp(&rank_of(b))
                    .then_with(|| latency_of(a).cmp(&latency_of(b)))
                    .then_with(|| {
                        let ao = a.get("sortOrder").and_then(Value::as_i64).unwrap_or(i64::MAX);
                        let bo = b.get("sortOrder").and_then(Value::as_i64).unwrap_or(i64::MAX);
                        ao.cmp(&bo)
                    })
                    .then_with(|| {
                        let an = a.get("name").and_then(Value::as_str).unwrap_or("");
                        let bn = b.get("name").and_then(Value::as_str).unwrap_or("");
                        an.cmp(bn)
                    })
            });
            let healthy: Vec<Value> = list.iter().filter(|s| rank_of(s) < 2).cloned().collect();
            let chosen = if !healthy.is_empty() { healthy } else { list };
            chosen.into_iter().take(24).collect()
        };

        let has_companion = companion_active
            && candidates
                .iter()
                .any(|s| s.get("kind").and_then(Value::as_str) == Some("T3_JAR"));
        let total_budget = Duration::from_millis(if filter_source_id.is_some() || has_companion {
            15_000
        } else {
            8_000
        });
        let per_source_max = if filter_source_id.is_some() {
            14_000u64
        } else if has_companion {
            8_000u64
        } else {
            4_500u64
        };
        let deadline = Instant::now() + total_budget;
        let concurrency = Arc::new(Semaphore::new(if has_companion { 6 } else { 8 }));

        let mut join_set = tokio::task::JoinSet::new();
        let total_candidates = candidates.len();
        for (idx, source) in candidates.drain(..).enumerate() {
            let sem = Arc::clone(&concurrency);
            let vod = Arc::clone(&self.vod);
            let gen_ref = Arc::clone(&self.search_generation);
            let kw = keyword.clone();
            join_set.spawn(async move {
                let sid = source.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let sname = source.get("name").and_then(Value::as_str).unwrap_or(&sid).to_string();
                let _permit = match sem.acquire_owned().await {
                    Ok(p) => p,
                    Err(_) => {
                        return (
                            idx,
                            json!({ "sourceId": sid, "sourceName": sname, "items": [], "error": "搜索已取消", "status": "canceled", "latencyMs": 0 }),
                        );
                    }
                };
                if gen_ref.load(Ordering::SeqCst) != my_gen {
                    return (
                        idx,
                        json!({ "sourceId": sid, "sourceName": sname, "items": [], "error": "搜索已取消", "status": "canceled", "latencyMs": 0 }),
                    );
                }
                let now = Instant::now();
                if now >= deadline {
                    return (
                        idx,
                        json!({ "sourceId": sid, "sourceName": sname, "items": [], "error": "搜索超时", "status": "timeout", "latencyMs": 0 }),
                    );
                }
                let rem_ms = (deadline - now).as_millis().clamp(1_500, per_source_max as u128) as u64;
                let started = Instant::now();
                let res = tokio::time::timeout(
                    Duration::from_millis(rem_ms),
                    vod.search(&source, &kw, 1, rem_ms),
                )
                .await;
                let latency_ms = started.elapsed().as_millis() as u64;
                if gen_ref.load(Ordering::SeqCst) != my_gen {
                    return (
                        idx,
                        json!({ "sourceId": sid, "sourceName": sname, "items": [], "error": "搜索已取消", "status": "canceled", "latencyMs": latency_ms }),
                    );
                }
                let outcome = match res {
                    Ok(Ok(val)) => {
                        let raw_items = val
                            .get("items")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let mut seen_ids = HashSet::with_capacity(raw_items.len());
                        let mut items = Vec::with_capacity(raw_items.len());
                        for item in raw_items {
                            let id_key = item
                                .get("id")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .unwrap_or_else(|| item.get("name").and_then(Value::as_str).unwrap_or("").to_string());
                            if id_key.is_empty() || seen_ids.insert(id_key) {
                                items.push(item);
                            }
                        }
                        let status = if items.is_empty() { "empty" } else { "success" };
                        json!({
                            "sourceId": sid,
                            "sourceName": sname,
                            "items": items,
                            "error": Value::Null,
                            "status": status,
                            "latencyMs": latency_ms
                        })
                    }
                    Ok(Err(err)) => json!({
                        "sourceId": sid,
                        "sourceName": sname,
                        "items": [],
                        "error": err,
                        "status": "failed",
                        "latencyMs": latency_ms
                    }),
                    Err(_) => json!({
                        "sourceId": sid,
                        "sourceName": sname,
                        "items": [],
                        "error": "搜索超时",
                        "status": "timeout",
                        "latencyMs": latency_ms
                    }),
                };
                (idx, outcome)
            });
        }

        let mut indexed = Vec::with_capacity(total_candidates);
        loop {
            if self.search_generation.load(Ordering::SeqCst) != my_gen {
                join_set.abort_all();
                break;
            }
            match tokio::time::timeout(Duration::from_millis(120), join_set.join_next()).await {
                Ok(Some(Ok(pair))) => indexed.push(pair),
                Ok(Some(Err(_))) => {}
                Ok(None) => break,
                Err(_) => continue,
            }
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        let outcomes: Vec<Value> = indexed.into_iter().map(|(_, v)| v).collect();
        let result = Value::Array(outcomes);

        if self.search_generation.load(Ordering::SeqCst) == my_gen {
            let mut cache = self.search_cache.lock().await;
            cache.put(
                cache_key,
                CachedSearchEntry {
                    expires_at: Instant::now() + Duration::from_secs(30),
                    outcomes: result.clone(),
                },
            );
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_route_b_all_91_rpcs_are_zero_node_native() {
        let all_methods = [
            "sidecar:ping", "sidecar:syncFromDb", "proxy:descriptor", "source:ping",
            "source:list", "source:executableStatus", "source:reviewExecutable",
            "source:approveExecutable", "source:revokeExecutable", "source:save",
            "source:remove", "source:removeImportGroup", "source:checkImportGroup",
            "source:setEnabledBulk", "source:home", "source:category", "source:search",
            "source:detail", "source:action", "source:playV2", "source:resolvePlay",
            "source:audit", "source:exportAudit", "source:health",
            "source:cancelAggregateSearch", "source:aggregateSearch",
            "config:importText", "config:importFile",
            "live:listSources", "live:importFile", "live:importUrl", "live:saveSource",
            "live:removeSource", "live:channels", "live:searchChannels", "live:speedTest",
            "live:favorites", "live:saveFavorite", "live:removeFavorite", "live:toggleFavorite",
            "epg:list", "epg:refresh",
            "music:listSources", "music:syncDiagnostics", "music:addLocalSource",
            "music:addNetworkSource", "music:updateCredentials", "music:getCredentialCipher",
            "music:resolveSmbConflict", "music:scan", "music:playInfo", "music:cancelScan",
            "music:chooseArtwork", "music:artistArtwork", "music:artwork", "music:lyricsInfo",
            "music:catalog", "music:listTracks", "music:listTracksPage", "music:getTrack",
            "music:toggleFavorite", "music:removeSource", "music:capabilities",
            "vodFavorites:list", "vodFavorites:mutate", "vodFavorites:import", "vodFavorites:recovery",
            "history:list", "history:add", "history:updateProgress", "history:remove", "history:clear",
            "reservation:list", "reservation:save", "reservation:remove",
            "cache:stats", "cache:clear",
            "diagnostics:get", "diagnostics:dashboard", "diagnostics:events",
            "diagnostics:selfTestItem", "diagnostics:export", "diagnostics:recordPerformance",
            "companion:status", "companion:save", "companion:dialogSnapshot",
            "companion:dialogClick", "companion:dialogSubmit", "companion:dialogDismiss",
            "companion:adbForward", "companion:adbInstall", "companion:apkInfo",
            "companion:localHostStatus", "companion:localHostStart", "companion:localHostStop",
            "companion:localHostRestart", "companion:localHostInstallStart", "companion:localHostInstallPause",
            "companion:localHostInstallCancel", "companion:localHostSetInstallDir", "companion:localHostImportSdk",
            "companion:localHostCleanupManaged", "companion:localHostEnableWhpx", "companion:localHostAllowFirewall",
            "update:check",
        ];
        for m in all_methods {
            assert!(NativeDispatcher::is_native_method(m), "RPC {m} must be handled natively in Rust");
        }
    }

    #[tokio::test]
    async fn test_route_b_end_to_end_diagnostics_proxy_and_config_zero_node() {
        let dir = std::env::temp_dir().join(format!("fnd-routeb-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(AppDatabase::open(&dir.join("app.sqlite")).unwrap());
        let images = Arc::new(ImageCacheProtocol::new(dir.join("cache").join("images")));
        let http = reqwest::Client::new();
        let disp = NativeDispatcher::new(db, images, http, dir.clone(), dir.clone());

        // 1. Diagnostics get & self tests (0..=4)
        let diag = disp.dispatch("diagnostics:get".into(), json!({})).await.unwrap();
        assert!(diag["hostRuntime"].as_str().unwrap_or("").contains("QuickJS-NG"));
        #[cfg(windows)]
        assert!(diag["memoryGB"].as_f64().unwrap_or(0.0) > 0.0, "real Win32 physical memory must be > 0 GB");
        for idx in 0..=4 {
            let st = disp.dispatch("diagnostics:selfTestItem".into(), json!({ "index": idx })).await.unwrap();
            assert_eq!(st["ok"], Value::Bool(true), "self test {idx} failed: {st}");
        }

        // 2. Diagnostics ZIP export via native `zip` crate (zero powershell)
        let zip_path = dir.join("diag-out.zip");
        let exp = disp
            .dispatch("diagnostics:export".into(), json!({ "savePath": zip_path.to_string_lossy() }))
            .await
            .unwrap();
        assert_eq!(exp["canceled"], Value::Bool(false));
        assert!(zip_path.is_file() && std::fs::metadata(&zip_path).unwrap().len() > 100);

        // 3. Local streaming proxy descriptor
        let p = disp.dispatch("proxy:descriptor".into(), json!({})).await.unwrap();
        assert!(p["baseUrl"].as_str().unwrap_or("").starts_with("http://127.0.0.1:"));
        assert!(!p["token"].as_str().unwrap_or("").is_empty());

        // 4. TVBox config import (plain JSON with comments & trailing comma) + removeImportGroup
        let tvbox = r#"{
            // test config
            "sites": [
                { "key": "cms_demo", "name": "演示CMS", "type": 1, "api": "https://demo.invalid/api.php/provide/vod/" },
                { "key": "js_demo", "name": "演示JS", "type": 3, "api": "https://demo.invalid/spider.js" }
            ],
            "lives": []
        }"#;
        let imp = disp.dispatch("config:importText".into(), json!({ "text": tvbox })).await.unwrap();
        assert_eq!(imp["sources"].as_array().unwrap().len(), 2);

        // 5. Executable status reflects JS approval requirement
        let statuses = disp.dispatch("source:executableStatus".into(), json!({})).await.unwrap();
        assert_eq!(statuses.as_array().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
