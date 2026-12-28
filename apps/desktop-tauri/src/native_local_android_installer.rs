use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub struct SdkComponentSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub rel_url: &'static str,
    pub archive_name: &'static str,
    pub expected_bytes: u64,
    /// Relative extraction subdirectory inside `install_dir` (empty string means `install_dir` itself).
    pub extract_subdir: &'static str,
    /// Relative sentinel file inside `install_dir` proving this component is already extracted.
    pub sentinel_rel: &'static str,
}

pub const SDK_COMPONENTS: [SdkComponentSpec; 3] = [
    SdkComponentSpec {
        id: "platform-tools",
        name: "ADB 工具 (platform-tools r37.0.4)",
        rel_url: "platform-tools_r37.0.4-win.zip",
        archive_name: "platform-tools_r37.0.4-win.zip",
        expected_bytes: 8_186_951,
        extract_subdir: "",
        sentinel_rel: "platform-tools\\adb.exe",
    },
    SdkComponentSpec {
        id: "emulator",
        name: "稳定版引擎 (emulator 36.6.11)",
        rel_url: "emulator-windows_x64-15507667.zip",
        archive_name: "emulator-windows_x64-15507667.zip",
        expected_bytes: 418_510_366,
        extract_subdir: "",
        sentinel_rel: "emulator\\emulator.exe",
    },
    SdkComponentSpec {
        id: "system-image",
        name: "Android 15 镜像 (google_apis x86_64)",
        rel_url: "sys-img/google_apis/x86_64-35_r09.zip",
        archive_name: "x86_64-35_r09.zip",
        expected_bytes: 1_738_815_903,
        extract_subdir: "system-images\\android-35\\google_apis",
        sentinel_rel: "system-images\\android-35\\google_apis\\x86_64\\system.img",
    },
];

#[derive(Clone, Copy)]
struct MirrorSource {
    label: &'static str,
    base_url: &'static str,
    no_proxy: bool,
}

const MIRRORS: [MirrorSource; 3] = [
    MirrorSource {
        label: "腾讯云国内镜像",
        base_url: "https://mirrors.cloud.tencent.com/AndroidSDK",
        no_proxy: true,
    },
    MirrorSource {
        label: "Google 国内直连 CDN",
        base_url: "https://dl.google.com/android/repository",
        no_proxy: true,
    },
    MirrorSource {
        label: "Google 官方源（系统代理）",
        base_url: "https://dl.google.com/android/repository",
        no_proxy: false,
    },
];

#[derive(Clone, Debug)]
struct ComponentProgress {
    status: String,
    downloaded_bytes: u64,
    total_bytes: u64,
    mirror: String,
}

#[derive(Clone, Debug)]
struct InstallRuntime {
    phase: String,
    install_dir: PathBuf,
    active_component_id: String,
    active_label: String,
    mirror_label: String,
    speed_bps: u64,
    eta_secs: Option<u64>,
    error: Option<String>,
    components: Vec<ComponentProgress>,
}

impl InstallRuntime {
    fn idle(install_dir: &Path) -> Self {
        let components = inspect_components_on_disk(install_dir);
        Self {
            phase: "idle".to_string(),
            install_dir: install_dir.to_path_buf(),
            active_component_id: String::new(),
            active_label: String::new(),
            mirror_label: String::new(),
            speed_bps: 0,
            eta_secs: None,
            error: None,
            components,
        }
    }
}

pub struct LocalAndroidInstaller {
    state: Arc<Mutex<InstallRuntime>>,
    pause_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    running_flag: Arc<AtomicBool>,
}

impl LocalAndroidInstaller {
    pub fn new(default_install_dir: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(InstallRuntime::idle(&default_install_dir))),
            pause_flag: Arc::new(AtomicBool::new(false)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            running_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn snapshot(&self, install_dir: &Path) -> (Value, Vec<Value>) {
        let mut guard = self.state.lock().await;
        let is_busy = matches!(guard.phase.as_str(), "downloading" | "extracting");
        if !is_busy {
            // Refresh disk state when not actively downloading
            let disk = inspect_components_on_disk(install_dir);
            guard.install_dir = install_dir.to_path_buf();
            if guard.phase != "paused" && guard.phase != "error" && guard.phase != "done" {
                guard.components = disk;
            } else {
                // Keep paused/error phase label, but reflect any already-installed components on disk
                for (cur, d) in guard.components.iter_mut().zip(disk.iter()) {
                    if d.status == "installed" {
                        *cur = d.clone();
                    } else if cur.status == "installed" {
                        *cur = d.clone();
                    }
                }
            }
        }

        let total_bytes: u64 = guard.components.iter().map(|c| c.total_bytes).sum();
        let downloaded_bytes: u64 = guard
            .components
            .iter()
            .map(|c| c.downloaded_bytes.min(c.total_bytes))
            .sum();
        let percent = if total_bytes > 0 {
            ((downloaded_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let installed_count = guard
            .components
            .iter()
            .filter(|c| c.status == "installed")
            .count();

        let comp_json: Vec<Value> = SDK_COMPONENTS
            .iter()
            .zip(guard.components.iter())
            .map(|(spec, st)| {
                let c_pct = if st.total_bytes > 0 {
                    ((st.downloaded_bytes.min(st.total_bytes) as f64 / st.total_bytes as f64) * 100.0)
                        .round()
                } else {
                    0.0
                };
                json!({
                    "id": spec.id,
                    "name": spec.name,
                    "totalBytes": st.total_bytes,
                    "downloadedBytes": st.downloaded_bytes.min(st.total_bytes),
                    "percent": c_pct,
                    "status": st.status,
                    "mirror": st.mirror,
                })
            })
            .collect();

        let install_state = json!({
            "phase": guard.phase,
            "activeComponentId": guard.active_component_id,
            "activeLabel": guard.active_label,
            "mirrorLabel": guard.mirror_label,
            "downloadedBytes": downloaded_bytes,
            "totalBytes": total_bytes,
            "percent": (percent * 10.0).round() / 10.0,
            "speedBps": guard.speed_bps,
            "etaSecs": guard.eta_secs,
            "installedCount": installed_count,
            "totalCount": SDK_COMPONENTS.len(),
            "error": guard.error,
        });
        (install_state, comp_json)
    }

    pub async fn start_install(&self, install_dir: PathBuf) -> Result<Value, String> {
        if self.running_flag.swap(true, Ordering::SeqCst) {
            return Ok(json!({ "ok": true, "alreadyRunning": true }));
        }
        if let Some(free_gb) = query_free_space_gb(&install_dir) {
            if free_gb < 5.0 {
                self.running_flag.store(false, Ordering::SeqCst);
                return Err(format!(
                    "目标目录所在磁盘剩余空间不足（当前 {free_gb:.1} GB，至少需要 5.0 GB 空间用于下载和解压）。"
                ));
            }
        }
        fs::create_dir_all(&install_dir).map_err(|e| {
            self.running_flag.store(false, Ordering::SeqCst);
            format!("无法创建安装目录 {}：{e}", install_dir.display())
        })?;

        self.pause_flag.store(false, Ordering::SeqCst);
        self.cancel_flag.store(false, Ordering::SeqCst);

        {
            let mut guard = self.state.lock().await;
            let mut rt = InstallRuntime::idle(&install_dir);
            rt.phase = "downloading".to_string();
            rt.active_label = "正在测速优选国内免代理下载源…".to_string();
            *guard = rt;
        }

        let state = Arc::clone(&self.state);
        let pause_flag = Arc::clone(&self.pause_flag);
        let cancel_flag = Arc::clone(&self.cancel_flag);
        let running_flag = Arc::clone(&self.running_flag);

        tokio::spawn(async move {
            let res = run_install_pipeline(
                install_dir.clone(),
                Arc::clone(&state),
                Arc::clone(&pause_flag),
                Arc::clone(&cancel_flag),
            )
            .await;

            let mut guard = state.lock().await;
            match res {
                Ok(()) => {
                    guard.phase = "done".to_string();
                    guard.speed_bps = 0;
                    guard.eta_secs = Some(0);
                    guard.active_component_id.clear();
                    guard.active_label = "本机无头安卓引擎 3 项组件已全部安装校验完成！".to_string();
                    guard.error = None;
                }
                Err(InstallAbort::Paused) => {
                    guard.phase = "paused".to_string();
                    guard.speed_bps = 0;
                    guard.eta_secs = None;
                    guard.active_label = "已暂停下载（进度已保留，随时可点击继续断点续传）".to_string();
                    guard.error = None;
                }
                Err(InstallAbort::Cancelled) => {
                    let _ = fs::remove_dir_all(install_dir.join(".fnd-downloads"));
                    *guard = InstallRuntime::idle(&install_dir);
                }
                Err(InstallAbort::Failed(msg)) => {
                    guard.phase = "error".to_string();
                    guard.speed_bps = 0;
                    guard.eta_secs = None;
                    guard.error = Some(msg);
                }
            }
            running_flag.store(false, Ordering::SeqCst);
        });

        Ok(json!({ "ok": true, "started": true }))
    }

    pub async fn pause(&self) -> Value {
        self.pause_flag.store(true, Ordering::SeqCst);
        let mut guard = self.state.lock().await;
        if guard.phase == "downloading" {
            guard.active_label = "正在暂停并保存断点…".to_string();
        }
        json!({ "ok": true })
    }

    pub async fn cancel(&self, install_dir: &Path) -> Value {
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.pause_flag.store(false, Ordering::SeqCst);
        if !self.running_flag.load(Ordering::SeqCst) {
            let _ = fs::remove_dir_all(install_dir.join(".fnd-downloads"));
            let mut guard = self.state.lock().await;
            *guard = InstallRuntime::idle(install_dir);
        }
        json!({ "ok": true })
    }

    pub fn is_busy(&self) -> bool {
        self.running_flag.load(Ordering::SeqCst)
    }
}

enum InstallAbort {
    Paused,
    Cancelled,
    Failed(String),
}

fn inspect_components_on_disk(install_dir: &Path) -> Vec<ComponentProgress> {
    let dl_dir = install_dir.join(".fnd-downloads");
    SDK_COMPONENTS
        .iter()
        .map(|spec| {
            let sentinel = install_dir.join(spec.sentinel_rel);
            if sentinel.is_file() {
                ComponentProgress {
                    status: "installed".to_string(),
                    downloaded_bytes: spec.expected_bytes,
                    total_bytes: spec.expected_bytes,
                    mirror: String::new(),
                }
            } else {
                let part = dl_dir.join(format!("{}.part", spec.archive_name));
                let partial = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                ComponentProgress {
                    status: if partial > 0 { "paused" } else { "pending" }.to_string(),
                    downloaded_bytes: partial.min(spec.expected_bytes),
                    total_bytes: spec.expected_bytes,
                    mirror: String::new(),
                }
            }
        })
        .collect()
}

fn build_http_client(no_proxy: bool) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("Free-New-Desk/", env!("CARGO_PKG_VERSION")));
    if no_proxy {
        b = b.no_proxy();
    }
    b.build().map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))
}

async fn pick_fastest_mirror_order() -> Vec<MirrorSource> {
    // Race the two direct China mirrors on HEAD of platform-tools (tiny, 8MB)
    let mut direct_scored: Vec<(u128, MirrorSource)> = Vec::new();
    for m in MIRRORS.iter().filter(|m| m.no_proxy) {
        if let Ok(client) = build_http_client(true) {
            let probe_url = format!("{}/{}", m.base_url, SDK_COMPONENTS[0].rel_url);
            let t0 = Instant::now();
            let ok = tokio::time::timeout(Duration::from_secs(4), client.head(&probe_url).send())
                .await
                .ok()
                .and_then(|r| r.ok())
                .map(|resp| resp.status().is_success())
                .unwrap_or(false);
            if ok {
                direct_scored.push((t0.elapsed().as_millis(), *m));
            }
        }
    }
    direct_scored.sort_by_key(|(ms, _)| *ms);
    let mut ordered: Vec<MirrorSource> = direct_scored.into_iter().map(|(_, m)| m).collect();
    // Append any unreached direct mirrors and proxy fallback so resilience is maximal
    for m in MIRRORS {
        if !ordered.iter().any(|x| x.base_url == m.base_url && x.no_proxy == m.no_proxy) {
            ordered.push(m);
        }
    }
    ordered
}

async fn run_install_pipeline(
    install_dir: PathBuf,
    state: Arc<Mutex<InstallRuntime>>,
    pause_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), InstallAbort> {
    let dl_dir = install_dir.join(".fnd-downloads");
    fs::create_dir_all(&dl_dir).map_err(|e| InstallAbort::Failed(format!("创建下载缓存目录失败：{e}")))?;

    let mirrors = pick_fastest_mirror_order().await;

    for (idx, spec) in SDK_COMPONENTS.iter().enumerate() {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err(InstallAbort::Cancelled);
        }
        if pause_flag.load(Ordering::SeqCst) {
            return Err(InstallAbort::Paused);
        }
        if install_dir.join(spec.sentinel_rel).is_file() {
            let mut guard = state.lock().await;
            if let Some(c) = guard.components.get_mut(idx) {
                c.status = "installed".to_string();
                c.downloaded_bytes = spec.expected_bytes;
            }
            continue;
        }

        let part_path = dl_dir.join(format!("{}.part", spec.archive_name));
        let mut downloaded_ok = false;
        let mut last_err = String::new();

        for mirror in &mirrors {
            if cancel_flag.load(Ordering::SeqCst) {
                return Err(InstallAbort::Cancelled);
            }
            if pause_flag.load(Ordering::SeqCst) {
                return Err(InstallAbort::Paused);
            }
            {
                let mut guard = state.lock().await;
                guard.phase = "downloading".to_string();
                guard.active_component_id = spec.id.to_string();
                guard.active_label = format!("正在下载 {}…", spec.name);
                guard.mirror_label = mirror.label.to_string();
                if let Some(c) = guard.components.get_mut(idx) {
                    c.status = "downloading".to_string();
                    c.mirror = mirror.label.to_string();
                }
            }

            match download_with_resume(
                *mirror,
                spec,
                idx,
                &part_path,
                Arc::clone(&state),
                Arc::clone(&pause_flag),
                Arc::clone(&cancel_flag),
            )
            .await
            {
                Ok(()) => {
                    downloaded_ok = true;
                    break;
                }
                Err(InstallAbort::Paused) => return Err(InstallAbort::Paused),
                Err(InstallAbort::Cancelled) => return Err(InstallAbort::Cancelled),
                Err(InstallAbort::Failed(e)) => {
                    last_err = format!("{}：{}", mirror.label, e);
                }
            }
        }

        if !downloaded_ok {
            let mut guard = state.lock().await;
            if let Some(c) = guard.components.get_mut(idx) {
                c.status = "error".to_string();
            }
            return Err(InstallAbort::Failed(format!(
                "下载 {} 失败，已尝试全部国内镜像与官方源（{last_err}）",
                spec.name
            )));
        }

        // Extract ZIP safely in blocking thread pool
        {
            let mut guard = state.lock().await;
            guard.phase = "extracting".to_string();
            guard.speed_bps = 0;
            guard.eta_secs = None;
            guard.active_label = format!("正在校验并解压 {}…", spec.name);
            if let Some(c) = guard.components.get_mut(idx) {
                c.status = "extracting".to_string();
            }
        }

        let target_dir = if spec.extract_subdir.is_empty() {
            install_dir.clone()
        } else {
            install_dir.join(spec.extract_subdir)
        };
        let part_clone = part_path.clone();
        let sentinel_path = install_dir.join(spec.sentinel_rel);
        let is_sys_img = spec.id == "system-image";
        let extract_res = tokio::task::spawn_blocking(move || {
            extract_zip_safely(&part_clone, &target_dir)?;
            if is_sys_img {
                let props = target_dir.join("x86_64").join("source.properties");
                if !props.is_file() {
                    let _ = fs::write(
                        &props,
                        "Pkg.Revision=9\nAndroidVersion.ApiLevel=35\nSystemImage.Abi=x86_64\nSystemImage.TagId=google_apis\nSystemImage.TagDisplay=Google APIs\n",
                    );
                }
            }
            if !sentinel_path.is_file() {
                return Err(format!(
                    "解压完成但未找到核心文件：{}",
                    sentinel_path.display()
                ));
            }
            let _ = fs::remove_file(&part_clone);
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| InstallAbort::Failed(format!("解压任务异常：{e}")))?;

        if let Err(e) = extract_res {
            let mut guard = state.lock().await;
            if let Some(c) = guard.components.get_mut(idx) {
                c.status = "error".to_string();
            }
            return Err(InstallAbort::Failed(e));
        }

        let mut guard = state.lock().await;
        if let Some(c) = guard.components.get_mut(idx) {
            c.status = "installed".to_string();
            c.downloaded_bytes = spec.expected_bytes;
        }
    }

    let _ = fs::remove_dir_all(&dl_dir);
    Ok(())
}

async fn download_with_resume(
    mirror: MirrorSource,
    spec: &SdkComponentSpec,
    comp_idx: usize,
    part_path: &Path,
    state: Arc<Mutex<InstallRuntime>>,
    pause_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
) -> Result<(), InstallAbort> {
    let client = build_http_client(mirror.no_proxy).map_err(InstallAbort::Failed)?;
    let url = format!("{}/{}", mirror.base_url, spec.rel_url);

    let mut existing_len = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
    if existing_len == spec.expected_bytes && spec.expected_bytes > 0 {
        return Ok(());
    }
    if existing_len > spec.expected_bytes {
        let _ = fs::remove_file(part_path);
        existing_len = 0;
    }

    let mut req = client.get(&url);
    if existing_len > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing_len}-"));
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| InstallAbort::Failed(format!("网络请求失败：{e}")))?;

    let status = resp.status();
    if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        let _ = fs::remove_file(part_path);
        return Err(InstallAbort::Failed("断点区间失效，正在重新拉取".into()));
    }
    if !status.is_success() {
        return Err(InstallAbort::Failed(format!("HTTP {status}")));
    }

    let append = existing_len > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
    if !append {
        existing_len = 0;
    }
    let expected_total = if append {
        resp.content_length()
            .map(|rem| existing_len + rem)
            .unwrap_or(spec.expected_bytes)
    } else {
        resp.content_length().unwrap_or(spec.expected_bytes)
    };

    let mut file = if append {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(part_path)
            .map_err(|e| InstallAbort::Failed(format!("打开断点文件失败：{e}")))?
    } else {
        File::create(part_path)
            .map_err(|e| InstallAbort::Failed(format!("创建下载文件失败：{e}")))?
    };

    let mut downloaded = existing_len;
    let mut window_bytes = 0u64;
    let mut last_tick = Instant::now();

    loop {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err(InstallAbort::Cancelled);
        }
        if pause_flag.load(Ordering::SeqCst) {
            let _ = file.flush();
            let mut guard = state.lock().await;
            if let Some(c) = guard.components.get_mut(comp_idx) {
                c.status = "paused".to_string();
                c.downloaded_bytes = downloaded;
            }
            return Err(InstallAbort::Paused);
        }

        let chunk_opt = tokio::time::timeout(Duration::from_secs(20), resp.chunk())
            .await
            .map_err(|_| InstallAbort::Failed("下载流读取超时（20s）".into()))?
            .map_err(|e| InstallAbort::Failed(format!("下载流中断：{e}")))?;

        let Some(chunk) = chunk_opt else {
            break;
        };
        file.write_all(&chunk)
            .map_err(|e| InstallAbort::Failed(format!("写入磁盘失败：{e}")))?;
        let n = chunk.len() as u64;
        downloaded += n;
        window_bytes += n;

        let elapsed = last_tick.elapsed();
        if elapsed >= Duration::from_millis(350) {
            let bps = ((window_bytes as f64) / elapsed.as_secs_f64()).round() as u64;
            let mut guard = state.lock().await;
            if let Some(c) = guard.components.get_mut(comp_idx) {
                c.downloaded_bytes = downloaded;
                c.total_bytes = expected_total;
            }
            let total_all: u64 = guard.components.iter().map(|c| c.total_bytes).sum();
            let done_all: u64 = guard
                .components
                .iter()
                .map(|c| c.downloaded_bytes.min(c.total_bytes))
                .sum();
            let remaining = total_all.saturating_sub(done_all);
            guard.speed_bps = bps;
            guard.eta_secs = if bps > 1024 {
                Some(remaining / bps)
            } else {
                None
            };
            window_bytes = 0;
            last_tick = Instant::now();
        }
    }

    file.flush()
        .map_err(|e| InstallAbort::Failed(format!("刷新下载文件失败：{e}")))?;

    if expected_total > 0 && downloaded < expected_total {
        return Err(InstallAbort::Failed(format!(
            "文件不完整（已下载 {downloaded} / {expected_total} 字节）"
        )));
    }
    let mut guard = state.lock().await;
    if let Some(c) = guard.components.get_mut(comp_idx) {
        c.downloaded_bytes = downloaded;
        c.total_bytes = expected_total;
    }
    Ok(())
}

pub fn extract_zip_safely(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(target_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败：{e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("读取压缩包索引失败（可能文件已损坏）：{e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目 #{i} 失败：{e}"))?;
        let Some(rel_path) = entry.enclosed_name().map(PathBuf::from) else {
            return Err(format!("检测到不安全的压缩包路径越界条目：{}", entry.name()));
        };
        let out_path = target_dir.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| format!("创建目录失败：{e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建父目录失败：{e}"))?;
            }
            let mut out_file =
                File::create(&out_path).map_err(|e| format!("创建文件 {} 失败：{e}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("解压文件 {} 失败：{e}", out_path.display()))?;
        }
    }
    Ok(())
}

/// Validates that a candidate directory is strictly a safe app-managed storage directory
/// (never a drive root, never system folders, never a user's external Android Studio SDK).
pub fn is_safe_managed_cleanup_dir(path: &Path, expected_managed_dir: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let a = norm(path);
    let b = norm(expected_managed_dir);
    if a.is_empty() || a != b {
        return false;
    }
    // Must not be a drive root (e.g. "d:" or "c:\") or top-level system folder
    if a.len() <= 3 || a.ends_with(':') {
        return false;
    }
    let depth = a.split('\\').filter(|s| !s.is_empty()).count();
    if depth < 2 {
        return false;
    }
    // Never delete standard external Android Studio SDK directories
    let forbidden_suffixes = [
        r"\appdata\local\android\sdk",
        r"\program files\android\androidsdk",
        r"\android\sdk",
    ];
    for suf in forbidden_suffixes {
        if a.ends_with(suf) {
            return false;
        }
    }
    true
}

pub fn query_free_space_gb(path: &Path) -> Option<f64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        // Walk up until an existing ancestor or drive root is found
        let mut probe = path.to_path_buf();
        while !probe.exists() {
            if let Some(p) = probe.parent() {
                probe = p.to_path_buf();
            } else {
                break;
            }
        }
        let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail as *mut u64,
                &mut total_bytes as *mut u64,
                &mut total_free as *mut u64,
            )
        };
        if ok != 0 {
            let gb = (free_avail as f64) / (1024.0 * 1024.0 * 1024.0);
            return Some((gb * 10.0).round() / 10.0);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safe_managed_cleanup_dir_guards_external_sdks() {
        let managed = PathBuf::from(r"D:\FreeNewDesk\android-sdk");
        assert!(is_safe_managed_cleanup_dir(&managed, &managed));
        assert!(!is_safe_managed_cleanup_dir(Path::new(r"D:\Android\Sdk"), Path::new(r"D:\Android\Sdk")));
        assert!(!is_safe_managed_cleanup_dir(
            Path::new(r"D:\Program Files\Android\AndroidSDK"),
            Path::new(r"D:\Program Files\Android\AndroidSDK")
        ));
        assert!(!is_safe_managed_cleanup_dir(
            Path::new(r"C:\Users\Public\AppData\Local\Android\Sdk"),
            Path::new(r"C:\Users\Public\AppData\Local\Android\Sdk")
        ));
        assert!(!is_safe_managed_cleanup_dir(Path::new(r"D:\"), Path::new(r"D:\")));
        assert!(!is_safe_managed_cleanup_dir(Path::new(r"D:\Other"), &managed));
    }

    #[test]
    fn test_zip_safe_extract_and_disk_inspection() {
        let dir = std::env::temp_dir().join(format!("fnd-zip-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("sample.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("platform-tools/adb.exe", opts).unwrap();
            zw.write_all(b"MZ-stub").unwrap();
            zw.finish().unwrap();
        }
        let target = dir.join("sdk");
        extract_zip_safely(&zip_path, &target).expect("valid zip should extract");
        assert!(target.join("platform-tools").join("adb.exe").is_file());

        let comps = inspect_components_on_disk(&target);
        assert_eq!(comps.len(), 3);
        assert_eq!(comps[0].status, "installed");
        assert_eq!(comps[1].status, "pending");
        assert_eq!(comps[2].status, "pending");

        let _ = fs::remove_dir_all(&dir);
    }
}
