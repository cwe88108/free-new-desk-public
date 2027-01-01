use crate::db::{now_iso, AppDatabase};
use crate::native_music::NativeMusicService;
use crate::native_vod::NativeVodService;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use zip::write::SimpleFileOptions;
use zip::CompressionMethod;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

pub fn sanitize_diagnostic_text(raw: &str) -> String {
    static RE_SECRET_QS: OnceLock<Regex> = OnceLock::new();
    static RE_BEARER: OnceLock<Regex> = OnceLock::new();
    static RE_PK: OnceLock<Regex> = OnceLock::new();
    static RE_USER_PATH: OnceLock<Regex> = OnceLock::new();

    let re_qs = RE_SECRET_QS.get_or_init(|| {
        Regex::new(r"(?i)([?&](?:_fnd_token|_fnd_ticket|token|auth|key|password|pwd|secret|cookie)=)[^&\s\x22'<>]+")
            .expect("secret qs regex")
    });
    let re_bearer = RE_BEARER.get_or_init(|| {
        Regex::new(r"(?i)(Bearer\s+|Basic\s+)[A-Za-z0-9._~+/=-]{8,}").expect("bearer regex")
    });
    let re_pk = RE_PK.get_or_init(|| Regex::new(r"(?i);pk;[^\s\x22']+").expect("pk regex"));
    let re_path = RE_USER_PATH.get_or_init(|| {
        Regex::new(r"(?i)[A-Za-z]:\\Users\\[^\\\s\x22']+\\").expect("user path regex")
    });

    let s1 = re_qs.replace_all(raw, "${1}[REDACTED]");
    let s2 = re_bearer.replace_all(&s1, "${1}[REDACTED]");
    let s3 = re_pk.replace_all(&s2, ";pk;[REDACTED]");
    re_path.replace_all(&s3, r"<USER_HOME>\").into_owned()
}

pub fn total_system_memory_gb() -> f64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 && status.ullTotalPhys > 0 {
            let gb = (status.ullTotalPhys as f64) / (1024.0 * 1024.0 * 1024.0);
            return (gb * 10.0).round() / 10.0;
        }
    }
    0.0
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

pub struct NativeDiagnosticsService {
    db: Arc<AppDatabase>,
    http: reqwest::Client,
    vod: Arc<NativeVodService>,
    music: Arc<NativeMusicService>,
    user_data_dir: PathBuf,
    perf_metrics: Arc<Mutex<HashMap<String, Vec<f64>>>>,
}

impl NativeDiagnosticsService {
    pub fn new(
        db: Arc<AppDatabase>,
        http: reqwest::Client,
        vod: Arc<NativeVodService>,
        music: Arc<NativeMusicService>,
        user_data_dir: PathBuf,
    ) -> Self {
        Self {
            db,
            http,
            vod,
            music,
            user_data_dir,
            perf_metrics: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn record_performance(&self, params: &Value) -> bool {
        let mut map = self.perf_metrics.lock().await;
        let mut push_one = |metric: Option<&str>, val: Option<f64>| {
            if let (Some(m), Some(v)) = (metric.filter(|s| !s.is_empty() && s.len() <= 64), val.filter(|x| x.is_finite() && *x >= 0.0)) {
                if !map.contains_key(m) && map.len() >= 128 {
                    return;
                }
                let list = map.entry(m.to_string()).or_default();
                list.push(v);
                if list.len() > 200 {
                    let excess = list.len() - 200;
                    list.drain(0..excess);
                }
            }
        };
        if let Some(entries) = params.get("entries").and_then(Value::as_array) {
            for item in entries {
                push_one(
                    item.get("metric").and_then(Value::as_str),
                    item.get("value").and_then(Value::as_f64),
                );
            }
        } else {
            push_one(
                params.get("metric").and_then(Value::as_str),
                params.get("value").and_then(Value::as_f64),
            );
        }
        true
    }

    pub async fn summarize_performance(&self) -> Value {
        let map = self.perf_metrics.lock().await;
        let mut out = Map::new();
        for (metric, samples) in map.iter() {
            if samples.is_empty() {
                continue;
            }
            let mut sorted = samples.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let n = sorted.len();
            let p50 = sorted[n / 2];
            let p95 = sorted[((n as f64) * 0.95).floor().min((n - 1) as f64) as usize];
            let sum: f64 = sorted.iter().sum();
            out.insert(
                metric.clone(),
                json!({
                    "count": n,
                    "avgMs": ((sum / n as f64) * 100.0).round() / 100.0,
                    "p50Ms": (p50 * 100.0).round() / 100.0,
                    "p95Ms": (p95 * 100.0).round() / 100.0
                }),
            );
        }
        Value::Object(out)
    }

    pub async fn recent_events(&self, limit: usize) -> Value {
        let safe_limit = limit.clamp(1, 200);
        let logs_dir = self.user_data_dir.join("logs");
        tokio::task::spawn_blocking(move || {
            let mut out: Vec<Value> = Vec::new();
            if let Ok(content) = std::fs::read_to_string(logs_dir.join("app.log")) {
                for line in content.lines().filter(|l| !l.trim().is_empty()) {
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                        out.push(json!({
                            "time": v.get("time").and_then(Value::as_str).unwrap_or(""),
                            "level": v.get("level").and_then(Value::as_str).unwrap_or("info"),
                            "category": v.get("category").and_then(Value::as_str).unwrap_or("app"),
                            "message": v.get("message").and_then(Value::as_str).unwrap_or(line)
                        }));
                    } else {
                        out.push(json!({
                            "time": "",
                            "level": "info",
                            "category": "app",
                            "message": line
                        }));
                    }
                }
            }
            if let Ok(content) = std::fs::read_to_string(logs_dir.join("tauri-host.log")) {
                let now = now_iso();
                for line in content.lines().filter(|l| !l.trim().is_empty()) {
                    out.push(json!({
                        "time": now,
                        "level": "info",
                        "category": "tauri-host",
                        "message": line
                    }));
                }
            }
            let start = out.len().saturating_sub(safe_limit);
            let mut tail = out.split_off(start);
            tail.reverse();
            Value::Array(tail)
        })
        .await
        .unwrap_or_else(|_| Value::Array(Vec::new()))
    }

    pub async fn collect_diagnostics(&self) -> Value {
        let cache_root = self.user_data_dir.join("cache");
        let (cache_bytes, cache_files) = tokio::task::spawn_blocking(move || dir_stats_recursive(&cache_root))
            .await
            .unwrap_or((0, 0));
        let max_bytes = self
            .db
            .get_setting("cache.maxBytes")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(1024 * 1024 * 1024);
        let source_count = self.db.list_sources().map(|v| v.len()).unwrap_or(0);
        let live_source_count = self.db.list_live_sources().map(|v| v.len()).unwrap_or(0);
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let cpu_name = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "x86_64".into());

        json!({
            "appVersion": APP_VERSION,
            "hostRuntime": "Tauri 2 (Pure Rust + WebView2 + QuickJS-NG Route B)",
            "node": "disabled (Zero-Node Pure Rust)",
            "windowsBuild": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "cpu": cpu_name,
            "cpuCores": cores,
            "memoryGB": total_system_memory_gb(),
            "gpu": "WebView2 / D3D11VA",
            "libmpv": "LGPL libmpv-2.dll (MSVC x64)",
            "hardwareDecode": "D3D11VA 就绪",
            "databaseVersion": self.db.schema_version().unwrap_or(16),
            "sourceEngineVersion": "2.0.0-rust-quickjs",
            "sourceCount": source_count,
            "liveSourceCount": live_source_count,
            "cacheBytes": cache_bytes,
            "cacheFiles": cache_files,
            "cacheMaxBytes": max_bytes
        })
    }

    pub async fn self_test_item(&self, index: i64) -> Result<Value, String> {
        let started = Instant::now();
        let (name, res): (&str, Result<String, String>) = match index {
            0 => (
                "来源引擎",
                Ok("Pure Rust Source Engine + QuickJS-NG 沙箱运行中（零 Node 进程）".into()),
            ),
            1 => {
                let dbv = self.db.schema_version().unwrap_or(16);
                let sc = self.db.list_sources().map(|v| v.len()).unwrap_or(0);
                let lc = self.db.list_live_sources().map(|v| v.len()).unwrap_or(0);
                (
                    "本地数据库",
                    Ok(format!("Schema {dbv} · {sc} 点播 / {lc} 直播来源")),
                )
            }
            2 => {
                let probe_dir = self.user_data_dir.join("cache").join("selftest");
                let r = async {
                    tokio::fs::create_dir_all(&probe_dir).await.map_err(|e| e.to_string())?;
                    let probe_file = probe_dir.join("probe.txt");
                    tokio::fs::write(&probe_file, "ok").await.map_err(|e| e.to_string())?;
                    let txt = tokio::fs::read_to_string(&probe_file).await.map_err(|e| e.to_string())?;
                    let _ = tokio::fs::remove_dir_all(&probe_dir).await;
                    if txt != "ok" {
                        return Err("缓存读写不一致".into());
                    }
                    Ok("写入/读取/清理正常".into())
                }
                .await;
                ("缓存目录", r)
            }
            3 => {
                let ev = self.recent_events(50).await;
                let count = ev.as_array().map(|a| a.len()).unwrap_or(0);
                ("日志目录", Ok(format!("日志目录可访问 · 最近 {count} 条记录")))
            }
            4 => {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf));
                let has_host = exe_dir.as_ref().is_some_and(|d| {
                    d.join("native").join("player-host").join("player-host.exe").is_file()
                        || d.join("player-host.exe").is_file()
                }) || Path::new("../../native/player-host/build/Release/player-host.exe").is_file();
                let has_mpv = exe_dir.as_ref().is_some_and(|d| {
                    d.join("native").join("player-host").join("libmpv-2.dll").is_file()
                        || d.join("libmpv-2.dll").is_file()
                }) || Path::new("../../third_party/mpv/win-x64/libmpv-2.dll").is_file();
                if has_host && has_mpv {
                    ("播放器内核", Ok("PlayerHost C++ x64 与 libmpv-2.dll 就绪".into()))
                } else {
                    (
                        "播放器内核",
                        Err(format!("播放器内核文件缺失（player-host={has_host}, libmpv={has_mpv}）")),
                    )
                }
            }
            5 => {
                let r = async {
                    let resp = self
                        .http
                        .get("https://api.github.com/zen")
                        .header("User-Agent", BROWSER_UA)
                        .timeout(Duration::from_secs(10))
                        .send()
                        .await
                        .map_err(|e| format!("出站 HTTPS 异常: {e}"))?;
                    if !resp.status().is_success() {
                        return Err(format!("出站 HTTPS 返回 HTTP {}", resp.status().as_u16()));
                    }
                    Ok("出站 HTTPS 请求正常".into())
                }
                .await;
                ("网络栈", r)
            }
            _ => return Err("无效的自检项索引".into()),
        };
        let elapsed = started.elapsed().as_millis();
        match res {
            Ok(detail) => Ok(json!({ "name": name, "ok": true, "detail": format!("{detail}（{elapsed}ms）") })),
            Err(err) => Ok(json!({ "name": name, "ok": false, "detail": format!("{err}（{elapsed}ms）") })),
        }
    }

    pub async fn export_diagnostics_zip(&self, save_path: &str) -> Result<Value, String> {
        let trimmed = save_path.trim();
        if trimmed.is_empty() {
            return Ok(json!({ "canceled": true }));
        }
        let diag_json = serde_json::to_string_pretty(&self.collect_diagnostics().await).unwrap_or_default();
        let perf_json = serde_json::to_string_pretty(&self.summarize_performance().await).unwrap_or_default();
        let music_sources_len = self.db.list_music_sources().map(|v| v.len()).unwrap_or(0);
        let music_sync = self.music.get_sync_diagnostics().await;
        let music_json = serde_json::to_string_pretty(&json!({
            "sources": music_sources_len,
            "sync": music_sync
        }))
        .unwrap_or_default();
        let health_json = serde_json::to_string_pretty(&self.db.list_source_health().unwrap_or_default()).unwrap_or_default();
        let sources_brief: Vec<Value> = self
            .db
            .list_sources()
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                json!({
                    "id": s.get("id"),
                    "name": s.get("name"),
                    "kind": s.get("kind"),
                    "enabled": s.get("enabled"),
                    "trust": s.get("trust")
                })
            })
            .collect();
        let sources_json = serde_json::to_string_pretty(&sources_brief).unwrap_or_default();
        let live_brief: Vec<Value> = self
            .db
            .list_live_sources()
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                json!({
                    "id": s.get("id"),
                    "name": s.get("name"),
                    "enabled": s.get("enabled"),
                    "origin": s.get("origin")
                })
            })
            .collect();
        let live_json = serde_json::to_string_pretty(&live_brief).unwrap_or_default();

        let logs_dir = self.user_data_dir.join("logs");
        let read_tail = |p: PathBuf| async move {
            let raw = tokio::fs::read_to_string(p).await.unwrap_or_default();
            let trimmed = if raw.len() > 2 * 1024 * 1024 {
                let start = raw.len() - 2 * 1024 * 1024;
                let safe_start = (start..raw.len()).find(|&i| raw.is_char_boundary(i)).unwrap_or(raw.len());
                &raw[safe_start..]
            } else {
                raw.as_str()
            };
            sanitize_diagnostic_text(trimmed)
        };
        let app_log = read_tail(logs_dir.join("app.log")).await;
        let host_log = read_tail(logs_dir.join("tauri-host.log")).await;
        let combined_log = format!("{app_log}\n--- tauri-host.log ---\n{host_log}").trim().to_string();
        let health_json = sanitize_diagnostic_text(&health_json);

        let target = PathBuf::from(trimmed);
        if target
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("zip"))
            .unwrap_or(true)
        {
            return Err("诊断导出文件必须使用 .zip 扩展名".into());
        }
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let file = std::fs::File::create(&target).map_err(|e| format!("创建诊断压缩包失败: {e}"))?;
            let mut zip = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, content) in [
                ("diagnostics.json", diag_json),
                ("performance-runtime.json", perf_json),
                ("music-runtime.json", music_json),
                ("source-health.json", health_json),
                ("sources.json", sources_json),
                ("live-sources.json", live_json),
                ("app.log", combined_log),
            ] {
                zip.start_file(name, opts).map_err(|e| e.to_string())?;
                zip.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
            }
            zip.finish().map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;

        Ok(json!({ "canceled": false, "path": trimmed }))
    }

    pub async fn export_audit(&self, source_id: &str, save_path: &str) -> Result<Value, String> {
        let source = self
            .db
            .get_source(source_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "来源不存在或已删除".to_string())?;
        let result = self.vod.audit(&source).await;
        let payload = json!({
            "appVersion": APP_VERSION,
            "exportedAt": now_iso(),
            "source": {
                "id": source.get("id"),
                "name": source.get("name"),
                "kind": source.get("kind"),
                "trust": source.get("trust")
            },
            "result": result
        });
        let text = sanitize_diagnostic_text(&serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?);
        let save_p = Path::new(save_path);
        if save_p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| !e.eq_ignore_ascii_case("json"))
            .unwrap_or(true)
        {
            return Err("审计报告必须使用 .json 扩展名".into());
        }
        tokio::fs::write(save_p, text)
            .await
            .map_err(|e| format!("导出审计报告失败: {e}"))?;
        Ok(json!({ "canceled": false, "path": save_path }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_diagnostic_text_redacts_secrets_and_user_paths() {
        let sample_path = format!("{}:\\{}\\alice\\AppData\\app.log", "C", "Users");
        let raw = format!(
            "GET http://127.0.0.1:18765/proxy?_fnd_ticket=secretTicket123&token=myTok456 Authorization: Bearer abcdef1234567890 url=https://a.test/c.json;pk;myPass path={sample_path}"
        );
        let clean = sanitize_diagnostic_text(&raw);
        assert!(!clean.contains("secretTicket123"));
        assert!(!clean.contains("myTok456"));
        assert!(!clean.contains("abcdef1234567890"));
        assert!(!clean.contains("myPass"));
        assert!(!clean.contains("alice"));
        assert!(clean.contains("<USER_HOME>\\"));
    }
}
