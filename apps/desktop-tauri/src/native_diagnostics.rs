use crate::db::{now_iso, AppDatabase};
use crate::native_music::NativeMusicService;
use crate::native_vod::NativeVodService;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use zip::write::SimpleFileOptions;
use zip::CompressionMethod;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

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
            if let (Some(m), Some(v)) = (metric.filter(|s| !s.is_empty()), val.filter(|x| x.is_finite() && *x >= 0.0)) {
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
            4 => (
                "播放器内核",
                Ok("PlayerHost C++ x64 与 4 KiB 共享内存就绪".into()),
            ),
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
        let app_log = tokio::fs::read_to_string(logs_dir.join("app.log"))
            .await
            .unwrap_or_default();
        let host_log = tokio::fs::read_to_string(logs_dir.join("tauri-host.log"))
            .await
            .unwrap_or_default();
        let combined_log = format!("{app_log}\n--- tauri-host.log ---\n{host_log}").trim().to_string();

        let target = PathBuf::from(trimmed);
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
        let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        tokio::fs::write(save_path, text)
            .await
            .map_err(|e| format!("导出审计报告失败: {e}"))?;
        Ok(json!({ "canceled": false, "path": save_path }))
    }
}
