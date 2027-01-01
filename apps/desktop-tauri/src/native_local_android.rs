use crate::db::AppDatabase;
use crate::native_companion::{CompanionConfig, NativeCompanionService};
use crate::native_local_android_installer::{
    extract_zip_safely, is_safe_managed_cleanup_dir, query_free_space_gb, write_managed_marker,
    LocalAndroidInstaller, MANAGED_MARKER_FILE,
};
use base64::Engine as _;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

const MANAGED_AVD_NAME: &str = "FreeNewDesk_Companion";
const MANAGED_EMU_PORT: u16 = 5564;
const MANAGED_EMU_SERIAL: &str = "emulator-5564";
const MANAGED_SLOTS: [(&str, u16); 4] = [
    ("FreeNewDesk_Companion", 5564),
    ("FreeNewDesk_Companion_2", 5566),
    ("FreeNewDesk_Companion_3", 5568),
    ("FreeNewDesk_Companion_4", 5570),
];
const MANAGED_MEMORY_MB: u32 = 2048;
const COMPANION_PKG: &str = "org.freenewdesk.companion";
const SETTING_INSTALL_DIR: &str = "localAndroid.installDir";
const SETTING_CUSTOM_SDK_DIR: &str = "localAndroid.customSdkDir";

struct ManagedEmulator {
    child: Child,
    serial: String,
    port: u16,
    avd_name: String,
    started_at: Instant,
}

#[derive(Clone, Debug, Default)]
struct ManagedAvdProcs {
    /// Active emulator/qemu PIDs (ThreadCount > 1)
    live_pids: Vec<u32>,
    /// Active managed console ports parsed from live command lines
    live_ports: Vec<u16>,
    /// Windows WHPX kernel-terminating zombie PIDs (ThreadCount <= 1, cannot be terminated until OS reboot)
    zombie_pids: Vec<u32>,
    /// Ports held by kernel-terminating zombies so we skip them automatically
    zombie_ports: Vec<u16>,
}

#[derive(Clone, Debug)]
pub struct LocalSdkInfo {
    pub sdk_root: PathBuf,
    pub emulator_exe: PathBuf,
    pub adb_exe: PathBuf,
    pub sys_image_rel: String,
    pub api_level: u32,
    pub source: &'static str,
}

pub struct NativeLocalAndroidService {
    db: Arc<AppDatabase>,
    companion: Arc<NativeCompanionService>,
    user_data_dir: PathBuf,
    managed: Arc<Mutex<Option<ManagedEmulator>>>,
    op_lock: Arc<Mutex<()>>,
    installer: Arc<LocalAndroidInstaller>,
    health_http: reqwest::Client,
    last_clock_sync_at: Arc<Mutex<Option<Instant>>>,
}

impl NativeLocalAndroidService {
    pub fn new(
        db: Arc<AppDatabase>,
        companion: Arc<NativeCompanionService>,
        user_data_dir: PathBuf,
    ) -> Self {
        let default_dir = Self::default_install_dir_for(&user_data_dir);
        let health_http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(800))
            .timeout(Duration::from_millis(1200))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            db,
            companion,
            user_data_dir,
            managed: Arc::new(Mutex::new(None)),
            op_lock: Arc::new(Mutex::new(())),
            installer: Arc::new(LocalAndroidInstaller::new(default_dir)),
            health_http,
            last_clock_sync_at: Arc::new(Mutex::new(None)),
        }
    }

    #[cfg(windows)]
    fn encode_ps_utf16le_base64(script: &str) -> String {
        let utf16: Vec<u8> = script
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        base64::engine::general_purpose::STANDARD.encode(utf16)
    }

    #[cfg(windows)]
    fn validate_safe_windows_exe_path(path: &Path) -> Result<String, String> {
        let resolved = if path.is_file() {
            path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
        } else {
            path.to_path_buf()
        };
        let mut s = resolved.to_string_lossy().into_owned();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            s = stripped.to_string();
        }
        if s.is_empty() || !s.to_ascii_lowercase().ends_with(".exe") {
            return Err(format!("无效的模拟器可执行路径：{}", path.display()));
        }
        if s.chars().any(|c| matches!(c, '\r' | '\n' | '\0' | '"' | '\'' | '%' | '&' | '|' | '<' | '>' | '$' | '`' | ';')) {
            return Err("安全保护：路径包含非法控制或脚本注入字符".into());
        }
        Ok(s)
    }

    fn default_install_dir_for(user_data_dir: &Path) -> PathBuf {
        let d_drive = Path::new(r"D:\");
        if d_drive.is_dir() {
            PathBuf::from(r"D:\FreeNewDesk\android-sdk")
        } else {
            user_data_dir.join("android-sdk")
        }
    }

    pub fn install_dir(&self) -> PathBuf {
        if let Ok(Some(saved)) = self.db.get_setting(SETTING_INSTALL_DIR) {
            let trimmed = saved.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        Self::default_install_dir_for(&self.user_data_dir)
    }

    fn custom_sdk_dir(&self) -> Option<PathBuf> {
        self.db
            .get_setting(SETTING_CUSTOM_SDK_DIR)
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    fn now_iso() -> String {
        chrono::Utc::now().to_rfc3339()
    }

    async fn run_cmd(cmd: &str, args: &[&str], timeout_ms: u64) -> Result<(i32, String, String), String> {
        let mut c = Command::new(cmd);
        c.args(args)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let child = c.spawn().map_err(|e| format!("无法执行 {cmd}: {e}"))?;
        let out = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output())
            .await
            .map_err(|_| format!("执行超时 ({timeout_ms}ms): {cmd}"))?
            .map_err(|e| e.to_string())?;
        Ok((
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }

    pub fn discover_sdk(&self) -> Option<LocalSdkInfo> {
        let managed_dir = self.install_dir();
        let custom_dir = self.custom_sdk_dir();
        let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
        if let Some(ref c) = custom_dir {
            candidates.push((c.clone(), "custom"));
        }
        candidates.push((managed_dir.clone(), "managed"));
        candidates.push((PathBuf::from(r"D:\Program Files\Android\AndroidSDK"), "system"));
        candidates.push((PathBuf::from(r"D:\Android\Sdk"), "system"));
        if let Ok(v) = std::env::var("ANDROID_HOME") {
            if !v.trim().is_empty() {
                candidates.push((PathBuf::from(v), "system"));
            }
        }
        if let Ok(v) = std::env::var("ANDROID_SDK_ROOT") {
            if !v.trim().is_empty() {
                candidates.push((PathBuf::from(v), "system"));
            }
        }
        if let Ok(la) = std::env::var("LOCALAPPDATA") {
            candidates.push((PathBuf::from(la).join("Android").join("Sdk"), "system"));
        }
        candidates.push((PathBuf::from(r"C:\Android\Sdk"), "system"));

        // Prefer stable Emulator 36.x over known-crashing 37.1.x headless netsimd builds,
        // and pair with the best available x86_64 system-image SDK root.
        let mut best_emu: Option<(u8, PathBuf, &'static str)> = None;
        let mut best_adb: Option<PathBuf> = None;
        let mut best_img: Option<(u32, u8, PathBuf, String, &'static str)> = None;

        for (root, src_tag) in candidates {
            let emu = root.join("emulator").join("emulator.exe");
            if emu.is_file() {
                let props = std::fs::read_to_string(root.join("emulator").join("source.properties"))
                    .unwrap_or_default();
                let is_buggy_37_1 = props.contains("Pkg.Revision=37.1.");
                let prio = if is_buggy_37_1 {
                    1u8
                } else if src_tag == "custom" || src_tag == "managed" {
                    3u8
                } else {
                    2u8
                };
                if best_emu.as_ref().map(|(p, _, _)| prio > *p).unwrap_or(true) {
                    best_emu = Some((prio, emu, src_tag));
                }
            }
            let adb = root.join("platform-tools").join("adb.exe");
            if adb.is_file() && best_adb.is_none() {
                best_adb = Some(adb);
            }
            if let Some((rel, api)) = find_best_x86_64_sys_image(&root) {
                let prio = if rel.contains("/default/") {
                    3u8
                } else if rel.contains("/google_apis/") {
                    2u8
                } else {
                    1u8
                };
                let replace = match &best_img {
                    None => true,
                    Some((b_api, b_prio, _, _, _)) => {
                        api > *b_api || (api == *b_api && prio > *b_prio)
                    }
                };
                if replace {
                    best_img = Some((api, prio, root, rel, src_tag));
                }
            }
        }

        let (_, emulator_exe, emu_src) = best_emu?;
        let adb_exe = best_adb?;
        let (api_level, _, sdk_root, sys_image_rel, img_src) = best_img?;
        let source = if img_src == "managed" && emu_src == "managed" {
            "managed"
        } else if img_src == "custom" || emu_src == "custom" {
            "custom"
        } else {
            "system"
        };
        Some(LocalSdkInfo {
            sdk_root,
            emulator_exe,
            adb_exe,
            sys_image_rel,
            api_level,
            source,
        })
    }

    fn avd_storage_dir_for(&self, avd_name: &str) -> PathBuf {
        let legacy_d = PathBuf::from(r"D:\FreeNewDesk\android-avd").join(format!("{avd_name}.avd"));
        if legacy_d.is_dir() {
            return legacy_d;
        }
        let install = self.install_dir();
        if let Some(parent) = install.parent() {
            return parent.join("android-avd").join(format!("{avd_name}.avd"));
        }
        let d_drive = Path::new(r"D:\");
        if d_drive.is_dir() {
            legacy_d
        } else {
            self.user_data_dir
                .join("android-avd")
                .join(format!("{avd_name}.avd"))
        }
    }

    fn avd_pointer_ini_for(avd_name: &str) -> Option<PathBuf> {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .ok()?;
        Some(
            PathBuf::from(home)
                .join(".android")
                .join("avd")
                .join(format!("{avd_name}.ini")),
        )
    }

    fn is_file_locked(path: &Path) -> bool {
        if !path.is_file() {
            return false;
        }
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .is_err()
    }

    fn is_port_pair_free(port: u16) -> bool {
        let a = std::net::TcpListener::bind(("127.0.0.1", port)).is_ok();
        let b = std::net::TcpListener::bind(("127.0.0.1", port + 1)).is_ok();
        a && b
    }

    fn pick_available_avd_slot(&self, blocked_ports: &[u16]) -> Result<(&'static str, u16), String> {
        for &(avd_name, port) in &MANAGED_SLOTS {
            if blocked_ports.contains(&port) {
                continue;
            }
            if !Self::is_port_pair_free(port) {
                continue;
            }
            let avd_dir = self.avd_storage_dir_for(avd_name);
            if Self::is_file_locked(&avd_dir.join("multiinstance.lock"))
                || Self::is_file_locked(&avd_dir.join("userdata-qemu.img.qcow2"))
            {
                continue;
            }
            return Ok((avd_name, port));
        }
        Err("本机无头安卓引擎的所有备用端口槽位（5564–5570）均被系统虚拟化句柄占用，请重启 Windows 后恢复。".into())
    }

    pub fn ensure_managed_avd_for(&self, sdk: &LocalSdkInfo, avd_name: &str, memory_mb: u32) -> Result<PathBuf, String> {
        let avd_dir = self.avd_storage_dir_for(avd_name);
        let ini_path = Self::avd_pointer_ini_for(avd_name)
            .ok_or_else(|| "无法解析用户目录以写入 AVD 索引".to_string())?;
        std::fs::create_dir_all(&avd_dir).map_err(|e| format!("创建 AVD 目录失败: {e}"))?;
        if let Some(parent) = ini_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建 .android/avd 目录失败: {e}"))?;
        }
        let ini_body = format!(
            "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd\\{avd_name}.avd\ntarget=android-{}\n",
            avd_dir.display(),
            sdk.api_level
        );
        std::fs::write(&ini_path, ini_body).map_err(|e| format!("写入 AVD 指针文件失败: {e}"))?;

        let cfg_path = avd_dir.join("config.ini");
        let sysdir_norm = sdk.sys_image_rel.replace('/', "\\");
        let cfg_body = build_headless_avd_config_for(avd_name, &sysdir_norm, sdk.api_level, memory_mb);
        std::fs::write(&cfg_path, cfg_body).map_err(|e| format!("写入 AVD config.ini 失败: {e}"))?;
        Ok(avd_dir)
    }

    async fn check_accel(&self, sdk: &LocalSdkInfo) -> (bool, String) {
        let exe = sdk.emulator_exe.to_string_lossy().into_owned();
        match Self::run_cmd(&exe, &["-accel-check"], 8_000).await {
            Ok((code, stdout, stderr)) => {
                let text = format!("{stdout}\n{stderr}");
                let detail = text
                    .lines()
                    .map(str::trim)
                    .find(|l| l.contains("WHPX") || l.contains("AEHD") || l.contains("HAXM") || l.contains("usable") || l.contains("not installed"))
                    .unwrap_or(if code == 0 { "硬件虚拟化加速就绪" } else { "未检测到虚拟化加速" })
                    .to_string();
                (code == 0, detail)
            }
            Err(e) => (false, e),
        }
    }

    async fn detect_online_local_serial(
        &self,
        adb_exe: &str,
        ignore_ports: &[u16],
    ) -> Option<(String, &'static str)> {
        // First list already-attached local ADB targets
        let (code, stdout, _) = Self::run_cmd(adb_exe, &["devices"], 5_000).await.ok()?;
        if code == 0 {
            let mut online: Vec<String> = Vec::new();
            for line in stdout.lines().skip(1) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() >= 2 && parts[1] == "device" {
                    online.push(parts[0].to_string());
                }
            }
            for &(_, port) in &MANAGED_SLOTS {
                if ignore_ports.contains(&port) {
                    continue;
                }
                let ser = format!("emulator-{port}");
                if online.iter().any(|s| s == &ser) {
                    return Some((ser, "headless-avd"));
                }
            }
            if online.iter().any(|s| s == "127.0.0.1:58526") {
                return Some(("127.0.0.1:58526".to_string(), "wsa"));
            }
            if online.iter().any(|s| s == "127.0.0.1:16384") {
                return Some(("127.0.0.1:16384".to_string(), "local-emulator"));
            }
            if let Some(emu) = online.iter().find(|s| {
                if let Some(p) = s.strip_prefix("emulator-").and_then(|n| n.parse::<u16>().ok()) {
                    !ignore_ports.contains(&p)
                } else {
                    false
                }
            }) {
                return Some((emu.clone(), "local-emulator"));
            }
        }
        // Lightly probe WSA localhost port 58526 via TCP before calling adb connect (avoids 2s stall)
        if tokio::time::timeout(
            Duration::from_millis(250),
            tokio::net::TcpStream::connect("127.0.0.1:58526"),
        )
        .await
        .map(|r| r.is_ok())
        .unwrap_or(false)
        {
            let _ = Self::run_cmd(adb_exe, &["connect", "127.0.0.1:58526"], 3_000).await;
            return Some(("127.0.0.1:58526".to_string(), "wsa"));
        }
        None
    }

    async fn check_whpx_without_sdk(&self) -> (bool, String) {
        #[cfg(windows)]
        {
            if !Path::new(r"C:\Windows\System32\WinHvPlatform.dll").is_file() {
                return (false, "未检测到 WHPX 硬件虚拟化组件（可点击右侧一键开启）".to_string());
            }
            if let Ok((0, out, _)) = Self::run_cmd(
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-Command",
                    "(Get-CimInstance -ClassName Win32_ComputerSystem -EA SilentlyContinue).HypervisorPresent",
                ],
                5_000,
            )
            .await
            {
                if out.trim().eq_ignore_ascii_case("true") {
                    return (true, "WHPX 硬件虚拟化已开启".to_string());
                }
            }
            (true, "WHPX 平台已就绪".to_string())
        }
        #[cfg(not(windows))]
        {
            (false, "仅支持 Windows 10/11 x64".to_string())
        }
    }

    fn resolve_qemu_binaries(&self, sdk: Option<&LocalSdkInfo>) -> (PathBuf, PathBuf) {
        let base_emu_dir = sdk
            .and_then(|s| s.emulator_exe.parent().map(PathBuf::from))
            .unwrap_or_else(|| self.install_dir().join("emulator"));
        let qemu_dir = base_emu_dir.join("qemu").join("windows-x86_64");
        (
            qemu_dir.join("qemu-system-x86_64-headless.exe"),
            qemu_dir.join("qemu-system-x86_64.exe"),
        )
    }

    async fn check_firewall_loopback(&self, sdk: Option<&LocalSdkInfo>) -> (bool, String) {
        #[cfg(windows)]
        {
            let (headless, _) = self.resolve_qemu_binaries(sdk);
            if let Ok((0, out, _)) = Self::run_cmd(
                "netsh",
                &[
                    "advfirewall",
                    "firewall",
                    "show",
                    "rule",
                    "name=Android Emulator Headless Localhost In",
                    "verbose",
                ],
                4_000,
            )
            .await
            {
                let expected = if sdk.is_some() { Some(headless.as_path()) } else { None };
                if parse_netsh_rule_allows_program(&out, expected) {
                    return (true, "本机回环防火墙已放行".to_string());
                }
            }
            if sdk.is_none() {
                return (true, "将在下载完成后自动检测回环策略".to_string());
            }
            (false, "尚未配置 qemu-system-x86_64-headless.exe 的 127.0.0.1 回环放行规则".to_string())
        }
        #[cfg(not(windows))]
        {
            let _ = sdk;
            (true, "无需 Windows 防火墙配置".to_string())
        }
    }

    /// Inspects all Windows `emulator*` / `qemu*` processes belonging to our managed AVD family
    /// (`FreeNewDesk_Companion*`), separating live processes (`ThreadCount > 1`) from unkillable
    /// Windows WHPX kernel-terminating zombies (`ThreadCount <= 1`).
    async fn find_managed_avd_processes() -> ManagedAvdProcs {
        let mut out = ManagedAvdProcs::default();
        #[cfg(windows)]
        {
            let ps = format!(
                "Get-CimInstance Win32_Process -Filter \"Name LIKE 'qemu%' OR Name LIKE 'emulator%'\" -EA SilentlyContinue | Where-Object {{ $_.CommandLine -like '*{MANAGED_AVD_NAME}*' }} | ForEach-Object {{ \"$($_.ProcessId)|$($_.ThreadCount)|$($_.CommandLine)\" }}"
            );
            if let Ok((0, text, _)) =
                Self::run_cmd("powershell.exe", &["-NoProfile", "-Command", &ps], 5_000).await
            {
                for line in text.lines() {
                    let mut parts = line.splitn(3, '|');
                    let Some(pid) = parts.next().and_then(|s| s.trim().parse::<u32>().ok()) else {
                        continue;
                    };
                    let threads = parts
                        .next()
                        .and_then(|s| s.trim().parse::<u32>().ok())
                        .unwrap_or(0);
                    let cmdline = parts.next().unwrap_or("");
                    let port = cmdline
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .windows(2)
                        .find(|w| w[0] == "-port")
                        .and_then(|w| w[1].parse::<u16>().ok())
                        .unwrap_or(MANAGED_EMU_PORT);
                    if threads <= 1 {
                        out.zombie_pids.push(pid);
                        if !out.zombie_ports.contains(&port) {
                            out.zombie_ports.push(port);
                        }
                    } else {
                        out.live_pids.push(pid);
                        if !out.live_ports.contains(&port) {
                            out.live_ports.push(port);
                        }
                    }
                }
            }
        }
        out
    }

    async fn force_kill_managed_avd_processes() -> ManagedAvdProcs {
        let procs = Self::find_managed_avd_processes().await;
        if procs.live_pids.is_empty() {
            return procs;
        }
        #[cfg(windows)]
        {
            for pid in &procs.live_pids {
                let pid_str = pid.to_string();
                let _ = Self::run_cmd("taskkill", &["/F", "/T", "/PID", &pid_str], 5_000).await;
                let _ = Self::run_cmd("taskkill", &["/F", "/PID", &pid_str], 4_000).await;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let cur = Self::find_managed_avd_processes().await;
            if cur.live_pids.is_empty() {
                return cur;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Self::find_managed_avd_processes().await
    }

    async fn probe_local_companion_health(&self) -> Option<Option<i64>> {
        let resp = self
            .health_http
            .get("http://127.0.0.1:18765/health")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let guest_epoch_ms = resp
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("nowEpochMs").and_then(Value::as_i64));
        Some(guest_epoch_ms)
    }

    async fn is_serial_responsive(adb_exe: &str, serial: &str) -> bool {
        matches!(
            Self::run_cmd(
                adb_exe,
                &["-s", serial, "shell", "getprop", "sys.boot_completed"],
                3_000,
            )
            .await,
            Ok((0, ref out, _)) if out.trim() == "1"
        )
    }

    pub async fn status(&self) -> Value {
        let install_dir = self.install_dir();
        let sdk = self.discover_sdk();
        let (accel_ready, accel_detail) = match &sdk {
            Some(s) => self.check_accel(s).await,
            None => self.check_whpx_without_sdk().await,
        };
        let (firewall_ready, firewall_detail) = self.check_firewall_loopback(sdk.as_ref()).await;
        let (install_state, components) = self.installer.snapshot(&install_dir).await;
        let free_space_gb = query_free_space_gb(&install_dir);

        let adb_exe = sdk
            .as_ref()
            .map(|s| s.adb_exe.to_string_lossy().into_owned())
            .unwrap_or_else(|| "adb".to_string());
        let procs = Self::find_managed_avd_processes().await;
        let local_online = self.detect_online_local_serial(&adb_exe, &procs.zombie_ports).await;

        let mut managed_pid: Option<u32> = None;
        let mut managed_uptime_secs: Option<u64> = None;
        let mut managed_serial: Option<String> = None;
        let mut managed_avd_name = MANAGED_AVD_NAME.to_string();
        {
            let mut guard = self.managed.lock().await;
            if let Some(m) = guard.as_mut() {
                if let Ok(Some(_)) = m.child.try_wait() {
                    *guard = None;
                } else {
                    managed_pid = m.child.id();
                    managed_uptime_secs = Some(m.started_at.elapsed().as_secs());
                    managed_serial = Some(m.serial.clone());
                    managed_avd_name = m.avd_name.clone();
                }
            }
        }

        let effective_pid = managed_pid.or_else(|| procs.live_pids.first().copied());
        let avd_dir = self.avd_storage_dir_for(&managed_avd_name);
        let avd_exists = avd_dir.join("config.ini").is_file()
            && Self::avd_pointer_ini_for(&managed_avd_name)
                .map(|p| p.is_file())
                .unwrap_or(false);
        let managed_sdk_exists = install_dir.join("emulator").join("emulator.exe").is_file()
            || install_dir.join("platform-tools").join("adb.exe").is_file()
            || install_dir.join("system-images").is_dir()
            || install_dir.join(".fnd-downloads").is_dir();
        let running = effective_pid.is_some() || local_online.is_some();
        let (active_serial, mode) = match &local_online {
            Some((s, m)) => (s.clone(), *m),
            None if effective_pid.is_some() => (
                managed_serial
                    .or_else(|| procs.live_ports.first().map(|p| format!("emulator-{p}")))
                    .unwrap_or_else(|| MANAGED_EMU_SERIAL.to_string()),
                "headless-avd",
            ),
            None => (String::new(), if sdk.is_some() { "ready" } else { "unavailable" }),
        };
        let (healthy, health_detail) = if running {
            if let Some(guest_epoch_ms_opt) = self.probe_local_companion_health().await {
                // Keep status() read-only and non-disruptive: at most throttle-sync guest clock
                // if drift > 30s without ever wiping active spider caches mid-browsing.
                if mode == "headless-avd" && !active_serial.is_empty() {
                    if let Some(guest_epoch_ms) = guest_epoch_ms_opt {
                        let host_epoch_ms = chrono::Utc::now().timestamp_millis();
                        let drift_secs = (host_epoch_ms - guest_epoch_ms).abs() / 1000;
                        if drift_secs > 30 {
                            let should_sync = {
                                let mut last = self.last_clock_sync_at.lock().await;
                                if last.map(|t| t.elapsed() >= Duration::from_secs(60)).unwrap_or(true) {
                                    *last = Some(Instant::now());
                                    true
                                } else {
                                    false
                                }
                            };
                            if should_sync {
                                let _ = self.sync_headless_clock_and_timezone(&adb_exe, &active_serial).await;
                            }
                        }
                    }
                }
                (true, "本机无头引擎与伴侣服务通信正常".to_string())
            } else {
                (
                    false,
                    "模拟器进程仍在运行但伴侣未响应（可能休眠挂起或异常，建议点击重启引擎）"
                        .to_string(),
                )
            }
        } else {
            (true, String::new())
        };

        json!({
            "supported": cfg!(windows),
            "sdkReady": sdk.is_some(),
            "sdkSource": sdk.as_ref().map(|s| s.source).unwrap_or("none"),
            "sdkRoot": sdk.as_ref().map(|s| s.sdk_root.to_string_lossy().into_owned()).unwrap_or_default(),
            "installDir": install_dir.to_string_lossy(),
            "freeSpaceGb": free_space_gb,
            "managedSdkExists": managed_sdk_exists,
            "apiLevel": sdk.as_ref().map(|s| s.api_level).unwrap_or(0),
            "accelReady": accel_ready,
            "accelDetail": accel_detail,
            "firewallReady": firewall_ready,
            "firewallDetail": firewall_detail,
            "avdName": managed_avd_name,
            "avdPath": avd_dir.to_string_lossy(),
            "avdExists": avd_exists,
            "memoryLimitMb": MANAGED_MEMORY_MB,
            "running": running,
            "healthy": healthy,
            "healthDetail": health_detail,
            "managedByApp": managed_pid.is_some() || !procs.live_pids.is_empty(),
            "pid": effective_pid,
            "uptimeSecs": managed_uptime_secs,
            "serial": active_serial,
            "mode": mode,
            "components": components,
            "installState": install_state
        })
    }

    pub async fn restart(&self, params: &Value) -> Result<Value, String> {
        let stop_res = self.stop().await?;
        let forced = stop_res
            .get("forced")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let mut next_params = params.clone();
        if forced {
            if let Some(obj) = next_params.as_object_mut() {
                obj.insert("coldBoot".into(), Value::Bool(true));
            }
        }
        self.start(&next_params).await
    }

    pub async fn install_start(&self, params: &Value) -> Result<Value, String> {
        if let Some(dir) = params.get("installDir").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let _ = self.set_install_dir(dir).await?;
        }
        let dir = self.install_dir();
        self.installer.start_install(dir).await
    }

    pub async fn install_pause(&self) -> Value {
        self.installer.pause().await
    }

    pub async fn install_cancel(&self) -> Value {
        let dir = self.install_dir();
        self.installer.cancel(&dir).await
    }

    pub async fn set_install_dir(&self, dir: &str) -> Result<Value, String> {
        if self.installer.is_busy() {
            return Err("下载或解压进行中，请先暂停或取消后再更改安装目录。".into());
        }
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return Err("安装目录不能为空".into());
        }
        let candidate = PathBuf::from(trimmed);
        let target = if candidate
            .file_name()
            .and_then(|s| s.to_str())
            .map(|n| n.eq_ignore_ascii_case("android-sdk"))
            .unwrap_or(false)
        {
            candidate
        } else {
            candidate.join("android-sdk")
        };
        self.db
            .set_setting(SETTING_INSTALL_DIR, &target.to_string_lossy(), &Self::now_iso())
            .map_err(|e| format!("保存安装目录失败：{e}"))?;
        Ok(self.status().await)
    }

    pub async fn import_sdk(&self, raw_path: &str) -> Result<Value, String> {
        if self.installer.is_busy() {
            return Err("当前正在下载引擎，请先暂停或取消后再导入。".into());
        }
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err("请选择有效的 Android SDK 目录或离线压缩包".into());
        }
        let p = PathBuf::from(trimmed);
        if p.is_file() && p.extension().and_then(|s| s.to_str()).map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false) {
            let dest = self.install_dir();
            let p_clone = p.clone();
            let dest_clone = dest.clone();
            tokio::task::spawn_blocking(move || {
                extract_zip_safely(&p_clone, &dest_clone)?;
                let _ = write_managed_marker(&dest_clone);
                Ok::<(), String>(())
            })
            .await
            .map_err(|e| format!("离线包解压任务异常：{e}"))??;
            let st = self.status().await;
            return Ok(json!({
                "ok": true,
                "imported": dest.to_string_lossy(),
                "status": st,
                "message": format!("已解压离线引擎包到 {}", dest.display())
            }));
        }
        if !p.is_dir() {
            return Err(format!("所选路径不存在：{}", p.display()));
        }
        let has_emu = p.join("emulator").join("emulator.exe").is_file();
        let has_adb = p.join("platform-tools").join("adb.exe").is_file();
        let has_img = find_best_x86_64_sys_image(&p).is_some();
        if !has_emu && !has_adb && !has_img {
            return Err("所选目录中未检测到 emulator / platform-tools / x86_64 系统镜像，请确认选择了正确的 Android SDK 根目录。".into());
        }
        self.db
            .set_setting(SETTING_CUSTOM_SDK_DIR, &p.to_string_lossy(), &Self::now_iso())
            .map_err(|e| format!("保存自定义 SDK 路径失败：{e}"))?;
        let st = self.status().await;
        Ok(json!({
            "ok": true,
            "imported": p.to_string_lossy(),
            "status": st,
            "message": format!("已关联本地 Android SDK：{}", p.display())
        }))
    }

    pub async fn cleanup_managed(&self) -> Result<Value, String> {
        if self.installer.is_busy() {
            let _ = self.install_cancel().await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let _ = self.stop().await;
        tokio::time::sleep(Duration::from_millis(600)).await;

        let mut removed: Vec<String> = Vec::new();
        let managed_sdk = self.install_dir();
        if managed_sdk.exists() {
            let default_dir = Self::default_install_dir_for(&self.user_data_dir);
            let app_data_default = self.user_data_dir.join("android-sdk");
            let has_marker = managed_sdk.join(MANAGED_MARKER_FILE).is_file();
            let is_known_default = is_safe_managed_cleanup_dir(&managed_sdk, &default_dir)
                || is_safe_managed_cleanup_dir(&managed_sdk, &app_data_default);
            if !is_safe_managed_cleanup_dir(&managed_sdk, &managed_sdk) || (!has_marker && !is_known_default) {
                return Err(format!(
                    "安全保护：拒绝清理非托管或无托管标记的目录 {}（仅允许清理软件托管目录）。",
                    managed_sdk.display()
                ));
            }
            // Stop adb daemon started from managed platform-tools so adb.exe lock is released cleanly.
            let managed_adb = managed_sdk.join("platform-tools").join("adb.exe");
            if managed_adb.is_file() {
                let adb_str = managed_adb.to_string_lossy().into_owned();
                let _ = Self::run_cmd(&adb_str, &["kill-server"], 4_000).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            std::fs::remove_dir_all(&managed_sdk)
                .map_err(|e| format!("清理托管 SDK 目录失败（请确认无残留进程占用）：{e}"))?;
            removed.push(managed_sdk.to_string_lossy().into_owned());
        }

        for &(avd_name, _) in &MANAGED_SLOTS {
            let avd_dir = self.avd_storage_dir_for(avd_name);
            if avd_dir.exists() && std::fs::remove_dir_all(&avd_dir).is_ok() {
                removed.push(avd_dir.to_string_lossy().into_owned());
            }
            if let Some(ini) = Self::avd_pointer_ini_for(avd_name) {
                if ini.is_file() {
                    let _ = std::fs::remove_file(&ini);
                }
            }
        }
        let st = self.status().await;
        Ok(json!({
            "ok": true,
            "removed": removed,
            "status": st,
            "message": if removed.is_empty() {
                "当前没有需要清理的托管引擎文件（外部已有 Android SDK 未受影响）。".to_string()
            } else {
                "已安全清理软件托管的无头安卓引擎与 AVD 快照（未触碰外部已有 Android SDK）。".to_string()
            }
        }))
    }

    pub async fn enable_whpx(&self) -> Result<Value, String> {
        #[cfg(windows)]
        {
            let ps_script = "$p = Start-Process -FilePath 'dism.exe' -Verb RunAs -Wait -PassThru -ArgumentList @('/online','/enable-feature','/featurename:HypervisorPlatform','/all','/norestart'); if ($null -eq $p) { exit 1 }; exit $p.ExitCode";
            let encoded = Self::encode_ps_utf16le_base64(ps_script);
            let (code, stdout, stderr) = Self::run_cmd(
                "powershell.exe",
                &["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded],
                120_000,
            )
            .await?;
            // dism returns 0 (success) or 3010 (ERROR_SUCCESS_REBOOT_REQUIRED)
            if code != 0 && code != 3010 {
                let msg = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
                return Err(format!("开启 WHPX 未完成（退出码 {code}，可能已取消 UAC 授权）：{msg}"));
            }
            let st = self.status().await;
            Ok(json!({
                "ok": true,
                "rebootRequired": code == 3010,
                "status": st,
                "message": "已提交开启 Windows 虚拟机监控程序平台（WHPX），如首次开启请重启电脑使硬件虚拟化生效。"
            }))
        }
        #[cfg(not(windows))]
        {
            Err("仅 Windows 支持一键开启 WHPX".into())
        }
    }

    pub async fn allow_firewall(&self) -> Result<Value, String> {
        #[cfg(windows)]
        {
            let sdk = self.discover_sdk();
            let (headless, gui) = self.resolve_qemu_binaries(sdk.as_ref());
            let headless_str = Self::validate_safe_windows_exe_path(&headless)?;
            let gui_str = Self::validate_safe_windows_exe_path(&gui)?;

            // Build elevated PowerShell script using EncodedCommand (zero %TEMP% .cmd files, zero cmd.exe /c).
            let inner_ps = format!(
                "$ErrorActionPreference = 'Stop'\n\
                 $headless = '{headless_str}'\n\
                 $gui = '{gui_str}'\n\
                 $names = @('Android Emulator Headless Localhost In','Android Emulator Headless Localhost Out','Android Emulator Localhost In','Android Emulator Localhost Out')\n\
                 foreach ($n in $names) {{ & netsh.exe advfirewall firewall delete rule name=\"$n\" | Out-Null }}\n\
                 & netsh.exe advfirewall firewall add rule name='Android Emulator Headless Localhost In' dir=in action=allow protocol=TCP remoteip=127.0.0.1 program=\"$headless\" profile=any | Out-Null\n\
                 if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n\
                 & netsh.exe advfirewall firewall add rule name='Android Emulator Headless Localhost Out' dir=out action=allow protocol=TCP remoteip=127.0.0.1 program=\"$headless\" profile=any | Out-Null\n\
                 if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n\
                 & netsh.exe advfirewall firewall add rule name='Android Emulator Localhost In' dir=in action=allow protocol=TCP remoteip=127.0.0.1 program=\"$gui\" profile=any | Out-Null\n\
                 if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\n\
                 & netsh.exe advfirewall firewall add rule name='Android Emulator Localhost Out' dir=out action=allow protocol=TCP remoteip=127.0.0.1 program=\"$gui\" profile=any | Out-Null\n\
                 exit $LASTEXITCODE"
            );
            let inner_encoded = Self::encode_ps_utf16le_base64(&inner_ps);
            let outer_ps = format!(
                "$p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile','-NonInteractive','-EncodedCommand','{inner_encoded}'); if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode"
            );
            let outer_encoded = Self::encode_ps_utf16le_base64(&outer_ps);

            let (code, stdout, stderr) = Self::run_cmd(
                "powershell.exe",
                &["-NoProfile", "-NonInteractive", "-EncodedCommand", &outer_encoded],
                60_000,
            )
            .await?;
            if code != 0 {
                let msg = if !stderr.trim().is_empty() { stderr.trim() } else { stdout.trim() };
                return Err(format!("防火墙规则配置未完成（退出码 {code}，可能已取消 UAC 授权）：{msg}"));
            }
            let st = self.status().await;
            Ok(json!({
                "ok": true,
                "status": st,
                "message": "已添加仅限 127.0.0.1 本地回环的模拟器防火墙放行规则（不对外网/局域网开放）。"
            }))
        }
        #[cfg(not(windows))]
        {
            Err("仅 Windows 支持配置防火墙规则".into())
        }
    }

    pub async fn start(&self, params: &Value) -> Result<Value, String> {
        let _op_guard = self.op_lock.lock().await;
        let memory_mb = params
            .get("memoryMb")
            .and_then(Value::as_u64)
            .map(|n| n.clamp(1024, 4096) as u32)
            .unwrap_or(MANAGED_MEMORY_MB);
        let mut force_cold_boot = params
            .get("coldBoot")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sdk = self.discover_sdk();
        let adb_exe = sdk
            .as_ref()
            .map(|s| s.adb_exe.to_string_lossy().into_owned())
            .unwrap_or_else(|| "adb".to_string());

        // 1. Reuse already-running local WSA / headless AVD / local emulator ONLY if responsive!
        // Ignore unkillable Windows WHPX kernel-terminating zombie ports (ThreadCount <= 1) and
        // automatically switch to the next clean AVD/port slot so the user never has to reboot Windows.
        let mut procs = Self::find_managed_avd_processes().await;
        let mut reusable: Option<(String, &'static str)> = None;
        if let Some((existing_serial, existing_mode)) =
            self.detect_online_local_serial(&adb_exe, &procs.zombie_ports).await
        {
            if Self::is_serial_responsive(&adb_exe, &existing_serial).await {
                reusable = Some((existing_serial, existing_mode));
            } else if existing_mode == "headless-avd" {
                let _ = self.stop_inner().await;
                procs = Self::find_managed_avd_processes().await;
                force_cold_boot = true;
            }
        } else if !procs.live_pids.is_empty() {
            let _ = self.stop_inner().await;
            procs = Self::find_managed_avd_processes().await;
            force_cold_boot = true;
        }

        let (serial, mode) = if let Some((existing_serial, existing_mode)) = reusable {
            (existing_serial, existing_mode)
        } else {
            let sdk = sdk.ok_or_else(|| {
                "未检测到本机 Android SDK / Emulator 或 x86_64 系统镜像，请安装 Android SDK 或 WSABuilds 后重试。".to_string()
            })?;
            let (accel_ok, accel_msg) = self.check_accel(&sdk).await;
            if !accel_ok {
                return Err(format!("本机硬件虚拟化加速不可用：{accel_msg}"));
            }
            let (avd_name, port) = self.pick_available_avd_slot(&procs.zombie_ports)?;
            let target_serial = format!("emulator-{port}");
            let avd_dir = self.ensure_managed_avd_for(&sdk, avd_name, memory_mb)?;
            if force_cold_boot {
                let _ = std::fs::remove_dir_all(avd_dir.join("snapshots").join("default_boot"));
            }

            // Launch headless emulator on chosen clean port with hard memory cap
            let mut cmd = Command::new(&sdk.emulator_exe);
            let mem_str = memory_mb.to_string();
            let port_str = port.to_string();
            let mut args: Vec<&str> = vec![
                "-avd",
                avd_name,
                "-port",
                &port_str,
                "-no-window",
                "-no-audio",
                "-no-boot-anim",
                "-gpu",
                "swiftshader",
                "-feature",
                "-Vulkan",
                "-feature",
                "-VirtioWifi",
                "-dns-server",
                "223.5.5.5,114.114.114.114,8.8.8.8",
                "-memory",
                &mem_str,
            ];
            if force_cold_boot {
                args.push("-no-snapshot-load");
            }
            cmd.args(&args)
            .env("ANDROID_SDK_ROOT", &sdk.sdk_root)
            .env("ANDROID_HOME", &sdk.sdk_root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let child = cmd
                .spawn()
                .map_err(|e| format!("启动本机无头 Android 引擎失败: {e}"))?;
            {
                let mut guard = self.managed.lock().await;
                *guard = Some(ManagedEmulator {
                    child,
                    serial: target_serial.clone(),
                    port,
                    avd_name: avd_name.to_string(),
                    started_at: Instant::now(),
                });
            }

            // Wait for chosen emulator port to finish Android boot
            let active_serial = self
                .wait_for_boot_completed(&adb_exe, &sdk.emulator_exe, port, &target_serial, Duration::from_secs(180))
                .await?;
            {
                let mut guard = self.managed.lock().await;
                if let Some(ref mut m) = *guard {
                    m.serial = active_serial.clone();
                }
            }
            (active_serial, "headless-avd")
        };

        // 1.5 Ensure headless AVD has active eth0 SLiRP route + Android dnsresolver DNS
        // and exact host UTC clock (Quick Boot snapshots / host sleep freeze guest time,
        // breaking timestamp-signed spiders such as Amns/AppV7/Rbys/JinPai and CDN auth keys).
        let mut clock_drift_secs: Option<i64> = None;
        if mode == "headless-avd" {
            self.ensure_headless_eth0_network(&adb_exe, &serial).await;
            clock_drift_secs = self.sync_headless_clock_and_timezone(&adb_exe, &serial).await;
        }

        // 2. Install/update built-in 3 MB Companion APK.
        // On x86_64 emulators/WSA with Berberis/NDK Translation (arm64-v8a supported), install with
        // `--abi arm64-v8a` so the companion process runs as aarch64 and can `dlopen` arm64-only
        // packed TVBox DexNative `.so` libraries without `EM_AARCH64 vs EM_X86_64` UnsatisfiedLinkError.
        let apk = self.companion.find_apk_path();
        if !apk.is_file() {
            return Err(format!("未找到内置伴侣安装包：{}", apk.display()));
        }
        let apk_str = apk.to_string_lossy().into_owned();
        let prefer_arm64 = Self::run_cmd(
            &adb_exe,
            &["-s", &serial, "shell", "getprop", "ro.product.cpu.abilist"],
            5_000,
        )
        .await
        .map(|(c, out, _)| c == 0 && out.contains("arm64-v8a"))
        .unwrap_or(false);
        let (inst_code, inst_out, inst_err) = if prefer_arm64 {
            let arm_res = Self::run_cmd(
                &adb_exe,
                &["-s", &serial, "install", "-r", "--abi", "arm64-v8a", &apk_str],
                90_000,
            )
            .await?;
            if arm_res.0 == 0 {
                arm_res
            } else {
                Self::run_cmd(&adb_exe, &["-s", &serial, "install", "-r", &apk_str], 90_000).await?
            }
        } else {
            Self::run_cmd(&adb_exe, &["-s", &serial, "install", "-r", &apk_str], 90_000).await?
        };
        if inst_code != 0 {
            let msg = if !inst_err.trim().is_empty() { inst_err.trim() } else { inst_out.trim() };
            return Err(format!("本机伴侣 APK 自动安装失败：{msg}"));
        }

        // 3. Grant overlay + notification permissions & establish localhost ADB forward
        let _ = Self::run_cmd(
            &adb_exe,
            &["-s", &serial, "shell", "appops", "set", COMPANION_PKG, "SYSTEM_ALERT_WINDOW", "allow"],
            8_000,
        )
        .await;
        let _ = Self::run_cmd(
            &adb_exe,
            &["-s", &serial, "shell", "pm", "grant", COMPANION_PKG, "android.permission.POST_NOTIFICATIONS"],
            8_000,
        )
        .await;
        let (fwd_code, fwd_out, fwd_err) =
            Self::run_cmd(&adb_exe, &["-s", &serial, "forward", "tcp:18765", "tcp:18765"], 10_000).await?;
        if fwd_code != 0 {
            let msg = if !fwd_err.trim().is_empty() { fwd_err.trim() } else { fwd_out.trim() };
            return Err(format!("ADB 端口转发失败：{msg}"));
        }

        // 4. Generate or reuse a strong random pairing token & launch companion with zero-touch pairing
        let existing_cfg = self.companion.read_config();
        let token = if existing_cfg.token.len() >= 16 && existing_cfg.endpoint == "http://127.0.0.1:18765" {
            existing_cfg.token
        } else {
            let raw = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes())[..32].to_string()
        };

        if clock_drift_secs.unwrap_or(0) > 120 {
            // If guest time jumped by >2 minutes (e.g. Quick Boot snapshot or sleep resume),
            // force-restart companion so JAR global Init.init() re-authenticates with accurate time.
            let _ = Self::run_cmd(
                &adb_exe,
                &["-s", &serial, "shell", "am", "force-stop", COMPANION_PKG],
                6_000,
            )
            .await;
            self.companion.clear_initialized_spiders().await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        let (am_code, am_out, am_err) = Self::run_cmd(
            &adb_exe,
            &[
                "-s",
                &serial,
                "shell",
                "am",
                "start",
                "-n",
                "org.freenewdesk.companion/.MainActivity",
                "--ez",
                "auto_start",
                "true",
                "--ez",
                "allow_lan",
                "false",
                "--es",
                "token",
                &token,
            ],
            12_000,
        )
        .await?;
        if am_code != 0 {
            let msg = if !am_err.trim().is_empty() { am_err.trim() } else { am_out.trim() };
            return Err(format!("拉起本机伴侣服务失败：{msg}"));
        }

        // 5. Poll http://127.0.0.1:18765/health until Companion HTTP server is ready
        let target_cfg = CompanionConfig {
            enabled: true,
            endpoint: "http://127.0.0.1:18765".to_string(),
            token: token.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut last_probe = json!({ "ok": false, "error": "伴侣服务启动超时" });
        while Instant::now() < deadline {
            let p = self.companion.probe(&target_cfg).await;
            if p.get("ok").and_then(Value::as_bool) == Some(true) {
                last_probe = p;
                break;
            }
            last_probe = p;
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        if last_probe.get("ok").and_then(Value::as_bool) != Some(true) {
            let err = last_probe
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("探活失败");
            return Err(format!("本机无头安卓已启动，但伴侣服务未响应：{err}"));
        }

        // 6. Persist enabled local companion config & clear stale health records
        let saved = self
            .companion
            .save(&json!({
                "enabled": true,
                "endpoint": "http://127.0.0.1:18765",
                "token": token
            }))
            .await?;

        Ok(json!({
            "ok": true,
            "serial": serial,
            "mode": mode,
            "endpoint": "http://127.0.0.1:18765",
            "memoryLimitMb": memory_mb,
            "probe": saved.get("probe").cloned().unwrap_or(last_probe),
            "clearedHealth": saved.get("clearedHealth").and_then(Value::as_u64).unwrap_or(0),
            "message": format!("本机无头安卓伴侣已就绪（{serial} · 零窗口运行），已自动完成配对并连接。")
        }))
    }

    async fn ensure_adbd_root(adb_exe: &str, serial: &str) {
        if let Ok((0, id_out, _)) = Self::run_cmd(adb_exe, &["-s", serial, "shell", "id"], 3_000).await {
            if id_out.contains("uid=0") {
                return;
            }
        }
        if let Ok((_, root_out, _)) = Self::run_cmd(adb_exe, &["-s", serial, "root"], 8_000).await {
            if root_out.contains("restarting adbd") {
                for _ in 0..12 {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    if let Ok((0, id_out, _)) =
                        Self::run_cmd(adb_exe, &["-s", serial, "shell", "id"], 3_000).await
                    {
                        if id_out.contains("uid=0") {
                            break;
                        }
                    }
                }
            }
        }
    }

    fn host_iana_timezone_hint() -> String {
        let offset_secs = chrono::Local::now().offset().local_minus_utc();
        match offset_secs {
            28_800 => "Asia/Shanghai".to_string(),
            32_400 => "Asia/Tokyo".to_string(),
            0 => "UTC".to_string(),
            s if s % 3600 == 0 => {
                let hours = s / 3600;
                // POSIX Etc/GMT sign convention is inverted (UTC+8 => Etc/GMT-8)
                if hours > 0 {
                    format!("Etc/GMT-{hours}")
                } else {
                    format!("Etc/GMT+{}", -hours)
                }
            }
            _ => "Asia/Shanghai".to_string(),
        }
    }

    /// Synchronizes guest Android UTC clock and timezone to match the Windows host.
    /// Returns `Some(abs_drift_secs)` when observed, or `None` if probing guest clock failed.
    async fn sync_headless_clock_and_timezone(&self, adb_exe: &str, serial: &str) -> Option<i64> {
        let host_now = chrono::Utc::now();
        let guest_secs = Self::run_cmd(adb_exe, &["-s", serial, "shell", "date +%s"], 4_000)
            .await
            .ok()
            .and_then(|(c, out, _)| if c == 0 { out.trim().parse::<i64>().ok() } else { None });
        let drift_secs = guest_secs.map(|g| (host_now.timestamp() - g).abs());
        let tz = Self::host_iana_timezone_hint();
        let cur_tz = Self::run_cmd(
            adb_exe,
            &["-s", serial, "shell", "getprop", "persist.sys.timezone"],
            3_000,
        )
        .await
        .ok()
        .map(|(_, out, _)| out.trim().to_string())
        .unwrap_or_default();

        if drift_secs.map(|d| d <= 15).unwrap_or(false) && cur_tz == tz {
            return drift_secs;
        }

        Self::ensure_adbd_root(adb_exe, serial).await;
        let utc_stamp = chrono::Utc::now().format("%m%d%H%M%Y.%S").to_string();
        let script = format!(
            "date -u {utc_stamp} >/dev/null 2>&1 || true; setprop persist.sys.timezone {tz} >/dev/null 2>&1 || true; service call alarm 3 s16 {tz} >/dev/null 2>&1 || true"
        );
        let _ = Self::run_cmd(adb_exe, &["-s", serial, "shell", &script], 6_000).await;
        drift_secs
    }

    /// Configures QEMU SLiRP wired networking (`eth0`, 10.0.2.15/24 -> 10.0.2.2), disables
    /// non-routable QEMU IPv6 (`fec0::`) so OkHttp spiders never stall 10s on AAAA timeouts,
    /// and registers system-wide DNS servers (`223.5.5.5`, `114.114.114.114`, `8.8.8.8`) into
    /// Android's `dnsresolver` Binder service for `netId=100`.
    async fn ensure_headless_eth0_network(&self, adb_exe: &str, serial: &str) {
        // Skip if a default network with working DNS and IPv6-disabled eth0 is already registered
        if let Ok((0, out, _)) = Self::run_cmd(
            adb_exe,
            &[
                "-s",
                serial,
                "shell",
                "dumpsys dnsresolver | grep -q '223.5.5.5' && ip addr show eth0 | grep -q '10.0.2.15' && [ \"$(cat /proc/sys/net/ipv6/conf/eth0/disable_ipv6 2>/dev/null)\" = '1' ] && echo NET_OK",
            ],
            5_000,
        )
        .await
        {
            if out.contains("NET_OK") {
                return;
            }
        }

        Self::ensure_adbd_root(adb_exe, serial).await;

        // Bring up eth0 SLiRP, disable bogus fec0:: IPv6, bind netId=100 as default network,
        // and register Stable AIDL ResolverParamsParcel (136 bytes: 223.5.5.5 / 114.114.114.114 / 8.8.8.8).
        let setup_script = concat!(
            "sysctl -w net.ipv6.conf.eth0.disable_ipv6=1 >/dev/null 2>&1 || true; ",
            "ip link set eth0 up; ",
            "ip addr replace 10.0.2.15/24 dev eth0; ",
            "ndc network create 100 2>/dev/null || true; ",
            "ndc network interface add 100 eth0 2>/dev/null || true; ",
            "ndc network route add 100 eth0 10.0.2.0/24 2>/dev/null || true; ",
            "ndc network route add 100 eth0 0.0.0.0/0 10.0.2.2 2>/dev/null || true; ",
            "ndc network default set 100 2>/dev/null || true; ",
            "service call dnsresolver 8 i32 100 >/dev/null 2>&1 || true; ",
            "service call dnsresolver 3 i32 1 i32 136 i32 100 i32 1800 i32 25 i32 8 i32 64 i32 5000 i32 2 ",
            "i32 3 s16 223.5.5.5 s16 114.114.114.114 s16 8.8.8.8 ",
            "i32 0 s16 '' i32 0 i32 0 >/dev/null 2>&1 || true"
        );
        let _ = Self::run_cmd(adb_exe, &["-s", serial, "shell", setup_script], 12_000).await;
    }

    /// Rewrites QEMU internal config-center URLs (`10.0.2.15:<port>` / `10.0.2.16:<port>`) to
    /// `127.0.0.1:<port>` and establishes idempotent `adb forward` tunnels for the target port
    /// (plus sibling listening ports opened by the companion/spider process, such as 21087/19988/2525/2626)
    /// so desktop WebView2 can load 4K disk/cloud configuration pages directly from the headless emulator.
    pub async fn prepare_local_config_url(&self, mut parsed: url::Url) -> Result<url::Url, String> {
        let host_str = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let is_emu_nat = host_str == "10.0.2.15" || host_str == "10.0.2.16";
        let is_loopback = host_str == "127.0.0.1" || host_str == "localhost" || host_str == "::1";
        let target_port = parsed.port_or_known_default().unwrap_or(80);
        if !is_emu_nat && !is_loopback {
            return Ok(parsed);
        }

        let cfg = self.companion.read_config();
        let ep_is_local = cfg.endpoint.contains("127.0.0.1") || cfg.endpoint.contains("localhost");
        if !is_emu_nat && !ep_is_local {
            return Ok(parsed);
        }

        let adb_exe = self
            .discover_sdk()
            .map(|s| s.adb_exe.to_string_lossy().into_owned())
            .unwrap_or_else(|| "adb".to_string());

        let managed_serial = {
            let mut guard = self.managed.lock().await;
            if let Some(m) = guard.as_mut() {
                if let Ok(Some(_)) = m.child.try_wait() {
                    *guard = None;
                    None
                } else {
                    Some(m.serial.clone())
                }
            } else {
                None
            }
        };
        let serial = match managed_serial {
            Some(s) => Some(s),
            None => {
                let procs = Self::find_managed_avd_processes().await;
                self.detect_online_local_serial(&adb_exe, &procs.zombie_ports)
                    .await
                    .map(|(s, _)| s)
            }
        };
        let Some(serial) = serial else {
            if is_emu_nat {
                return Err("检测到模拟器内网配置地址（10.0.2.15），但本机无头安卓引擎未在线，请先启动引擎后再打开配置中心。".into());
            }
            return Ok(parsed);
        };

        // Also forward sibling ports currently listening inside the companion process so sub-APIs / QR endpoints work.
        if let Ok((0, ss_out, _)) = Self::run_cmd(
            &adb_exe,
            &[
                "-s",
                &serial,
                "shell",
                "ss -tlnp 2>/dev/null | grep wdesk.companion || netstat -tlnp 2>/dev/null | grep wdesk.companion",
            ],
            4_000,
        )
        .await
        {
            let mut extra_ports: Vec<u16> = Vec::new();
            for line in ss_out.lines() {
                for tok in line.split_whitespace() {
                    if let Some((_, p_str)) = tok.rsplit_once(':') {
                        if let Ok(p) = p_str.parse::<u16>() {
                            if p >= 1024 && p != target_port && !extra_ports.contains(&p) {
                                extra_ports.push(p);
                            }
                        }
                    }
                }
            }
            for p in extra_ports.into_iter().take(8) {
                let spec = format!("tcp:{p}");
                let _ = Self::run_cmd(&adb_exe, &["-s", &serial, "forward", &spec, &spec], 3_000).await;
            }
        }

        // Forward target config port (same-port first so relative/absolute links keep matching; fallback to ephemeral port).
        let target_spec = format!("tcp:{target_port}");
        let mut host_port = target_port;
        let (fwd_code, _, _) =
            Self::run_cmd(&adb_exe, &["-s", &serial, "forward", &target_spec, &target_spec], 5_000).await?;
        if fwd_code != 0 && target_port != 18765 {
            let (dyn_code, dyn_out, dyn_err) =
                Self::run_cmd(&adb_exe, &["-s", &serial, "forward", "tcp:0", &target_spec], 5_000).await?;
            if dyn_code != 0 {
                let msg = if !dyn_err.trim().is_empty() { dyn_err.trim() } else { dyn_out.trim() };
                return Err(format!("配置中心端口 {target_port} ADB 转发失败：{msg}"));
            }
            if let Ok(allocated) = dyn_out.trim().parse::<u16>() {
                host_port = allocated;
            }
        }

        if is_emu_nat {
            let _ = parsed.set_host(Some("127.0.0.1"));
        }
        if host_port != target_port {
            let _ = parsed.set_port(Some(host_port));
        }
        Ok(parsed)
    }

    async fn wait_for_boot_completed(
        &self,
        adb_exe: &str,
        emulator_exe: &Path,
        port: u16,
        serial: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let console_tcp = format!("127.0.0.1:{port}");
        let adb_tcp = format!("127.0.0.1:{}", port + 1);
        let mut tick = 0u32;
        let mut firewall_drop_strikes = 0u32;
        while Instant::now() < deadline {
            tick += 1;
            {
                let mut guard = self.managed.lock().await;
                if let Some(m) = guard.as_mut() {
                    if let Ok(Some(exit)) = m.child.try_wait() {
                        *guard = None;
                        return Err(format!("本机无头安卓引擎提前退出（退出码 {:?}）", exit.code()));
                    }
                }
            }
            // Proactively attach localhost ADB transport only as fallback after 12s if adb didn't auto-scan emulator-5564
            if tick >= 12 && tick % 6 == 0 {
                let _ = Self::run_cmd(adb_exe, &["connect", &adb_tcp], 2_500).await;
            }
            for cand in [serial, adb_tcp.as_str()] {
                if let Ok((code, stdout, _)) =
                    Self::run_cmd(adb_exe, &["-s", cand, "shell", "getprop", "sys.boot_completed"], 4_000).await
                {
                    if code == 0 && stdout.trim() == "1" {
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                        return Ok(cand.to_string());
                    }
                }
            }
            // Fast firewall-drop detection: after 15s, if 127.0.0.1:5564 SYN silently times out 3 times
            // (instead of connecting or returning ConnectionRefused), Windows Firewall is dropping loopback SYN to qemu.
            if tick >= 10 {
                match tokio::time::timeout(
                    Duration::from_millis(1200),
                    tokio::net::TcpStream::connect(&console_tcp),
                )
                .await
                {
                    Err(_) => {
                        firewall_drop_strikes += 1;
                        if firewall_drop_strikes >= 3 {
                            let _ = self.stop_inner().await;
                            let qemu_bin = emulator_exe
                                .parent()
                                .map(|p| p.join("qemu").join("windows-x86_64").join("qemu-system-x86_64-headless.exe"))
                                .filter(|p| p.is_file())
                                .unwrap_or_else(|| emulator_exe.to_path_buf());
                            return Err(format!(
                                "本机无头安卓已启动，但 Windows 防火墙拦截了 {} 的本机 127.0.0.1 回环端口握手。请以管理员身份运行：New-NetFirewallRule -DisplayName 'Android Emulator Localhost' -Direction Inbound -Action Allow -Protocol TCP -RemoteAddress 127.0.0.1 -Program '{}' 后重试。",
                                qemu_bin.display(),
                                qemu_bin.display()
                            ));
                        }
                    }
                    Ok(_) => {
                        firewall_drop_strikes = 0;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        Err("本机无头安卓引擎启动超时（180s），请检查虚拟化加速状态或重试。".into())
    }

    pub async fn stop(&self) -> Result<Value, String> {
        let _op_guard = self.op_lock.lock().await;
        self.stop_inner().await
    }

    async fn stop_inner(&self) -> Result<Value, String> {
        let adb_exe = self
            .discover_sdk()
            .map(|s| s.adb_exe.to_string_lossy().into_owned())
            .unwrap_or_else(|| "adb".to_string());

        let mut child_opt = self.managed.lock().await.take();
        let initial_procs = Self::find_managed_avd_processes().await;
        let mut target_ports: Vec<u16> = initial_procs.live_ports.clone();
        if let Some(ref m) = child_opt {
            if !target_ports.contains(&m.port) {
                target_ports.push(m.port);
            }
        }
        if target_ports.is_empty() && !initial_procs.zombie_ports.contains(&MANAGED_EMU_PORT) {
            target_ports.push(MANAGED_EMU_PORT);
        }

        // 1. Try graceful `emu kill` on every live managed port so healthy emulators save Quick Boot snapshot cleanly.
        for &port in &target_ports {
            let ser = format!("emulator-{port}");
            let _ = Self::run_cmd(&adb_exe, &["-s", &ser, "emu", "kill"], 6_000).await;
        }

        // 2. Wait up to 9s for tracked child handle AND all live FreeNewDesk_Companion processes to exit.
        let mut exited_gracefully = false;
        let deadline = Instant::now() + Duration::from_secs(9);
        while Instant::now() < deadline {
            let child_done = match child_opt.as_mut() {
                Some(m) => matches!(m.child.try_wait(), Ok(Some(_))),
                None => true,
            };
            let cur = Self::find_managed_avd_processes().await;
            if child_done && cur.live_pids.is_empty() {
                exited_gracefully = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
        }

        // 3. If still alive (e.g. frozen after Windows sleep or orphan), force-kill live process trees.
        let mut forced = false;
        let remaining_zombies: usize;
        if !exited_gracefully {
            forced = true;
            if let Some(ref mut m) = child_opt {
                #[cfg(windows)]
                if let Some(pid) = m.child.id() {
                    let pid_str = pid.to_string();
                    let _ = Self::run_cmd("taskkill", &["/F", "/T", "/PID", &pid_str], 5_000).await;
                    let _ = Self::run_cmd("taskkill", &["/F", "/PID", &pid_str], 4_000).await;
                }
                let _ = m.child.kill().await;
                let _ = tokio::time::timeout(Duration::from_secs(3), m.child.wait()).await;
            }
            let after_kill = Self::force_kill_managed_avd_processes().await;
            remaining_zombies = after_kill.zombie_pids.len();
            if !after_kill.live_pids.is_empty() {
                return Err("未能彻底终止本机无头安卓进程，请在任务管理器检查 qemu-system-x86_64-headless.exe 后重试。".into());
            }
            // Clear stale lock files/dirs on slots that are not locked by kernel zombies
            for &(avd_name, port) in &MANAGED_SLOTS {
                if after_kill.zombie_ports.contains(&port) {
                    continue;
                }
                let avd_dir = self.avd_storage_dir_for(avd_name);
                let _ = std::fs::remove_dir_all(avd_dir.join("hardware-qemu.ini.lock"));
                let _ = std::fs::remove_file(avd_dir.join("hardware-qemu.ini.lock"));
                let _ = std::fs::remove_file(avd_dir.join("multiinstance.lock"));
            }
        } else {
            remaining_zombies = Self::find_managed_avd_processes().await.zombie_pids.len();
        }

        // 4. Clean up ADB forwards & localhost transports on stopped ports and wait briefly for ADB daemon.
        for &port in &target_ports {
            let ser = format!("emulator-{port}");
            let adb_tcp = format!("127.0.0.1:{}", port + 1);
            let _ = Self::run_cmd(&adb_exe, &["-s", &ser, "forward", "--remove-all"], 3_000).await;
            let _ = Self::run_cmd(&adb_exe, &["disconnect", &adb_tcp], 3_000).await;
        }
        let procs_now = Self::find_managed_avd_processes().await;
        let adb_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < adb_deadline {
            let still_listed = self
                .detect_online_local_serial(&adb_exe, &procs_now.zombie_ports)
                .await
                .map(|(_, m)| m == "headless-avd")
                .unwrap_or(false);
            if !still_listed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }

        let fresh_status = self.status().await;
        let message = if remaining_zombies > 0 {
            "已关闭本机无头安卓引擎（检测到旧系统休眠留下的内核句柄，下次启动将自动切换空闲端口正常恢复）。"
        } else if forced {
            "已强制终止僵死的本机无头安卓进程并释放全部内存（下次启动将自动干净冷启）。"
        } else {
            "已优雅关闭本机无头安卓伴侣并保存 Quick Boot 快照（内存已释放为 0 MB）。"
        };
        Ok(json!({
            "ok": true,
            "stopped": true,
            "forced": forced,
            "status": fresh_status,
            "message": message
        }))
    }

    pub fn shutdown_sync(&self) {
        let mut child_opt = self.managed.try_lock().ok().and_then(|mut g| g.take());
        let adb_exe = self
            .discover_sdk()
            .map(|s| s.adb_exe.to_string_lossy().into_owned())
            .unwrap_or_else(|| "adb".to_string());

        // Gracefully signal all 4 managed emulator slots (plus tracked serial if distinct) concurrently
        // without blocking UI exit longer than ~2.5s.
        let mut serials: Vec<String> = MANAGED_SLOTS
            .iter()
            .map(|&(_, port)| format!("emulator-{port}"))
            .collect();
        if let Some(ref m) = child_opt {
            if !serials.contains(&m.serial) {
                serials.insert(0, m.serial.clone());
            }
        }
        let mut kill_procs = Vec::new();
        for ser in &serials {
            let mut cmd = std::process::Command::new(&adb_exe);
            cmd.args(["-s", ser, "emu", "kill"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            if let Ok(p) = cmd.spawn() {
                kill_procs.push(p);
            }
        }

        let deadline = Instant::now() + Duration::from_millis(2500);
        if let Some(ref mut m) = child_opt {
            while Instant::now() < deadline {
                if let Ok(Some(_)) = m.child.try_wait() {
                    for mut p in kill_procs {
                        let _ = p.kill();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            let _ = m.child.start_kill();
        } else {
            while Instant::now() < deadline {
                if kill_procs.iter_mut().all(|p| matches!(p.try_wait(), Ok(Some(_)))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(120));
            }
        }
        for mut p in kill_procs {
            let _ = p.kill();
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let ps = format!(
                "Get-CimInstance Win32_Process -Filter \"Name LIKE 'qemu%' OR Name LIKE 'emulator%'\" -EA SilentlyContinue | Where-Object {{ $_.CommandLine -like '*{MANAGED_AVD_NAME}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -EA SilentlyContinue }}"
            );
            let encoded = Self::encode_ps_utf16le_base64(&ps);
            let mut kill_cmd = std::process::Command::new("powershell.exe");
            kill_cmd
                .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000);
            let _ = kill_cmd.spawn();
        }
    }
}

pub fn find_best_x86_64_sys_image(sdk_root: &Path) -> Option<(String, u32)> {
    let sys_dir = sdk_root.join("system-images");
    let entries = std::fs::read_dir(&sys_dir).ok()?;
    let mut best: Option<(u32, u8, String)> = None;
    for api_ent in entries.flatten() {
        let name = api_ent.file_name().to_string_lossy().into_owned();
        let Some(api_num) = name.strip_prefix("android-").and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let api_path = api_ent.path();
        if !api_path.is_dir() {
            continue;
        }
        for (priority, flavor) in [
            (4u8, "default"),
            (3u8, "google_apis"),
            (2u8, "google_apis_playstore"),
            (1u8, "google_apis_playstore_tablet"),
        ] {
            let candidate = api_path.join(flavor).join("x86_64");
            if candidate.join("system.img").is_file() || candidate.join("source.properties").is_file() {
                let rel = format!("system-images/{name}/{flavor}/x86_64/");
                let replace = match &best {
                    None => true,
                    Some((b_api, b_prio, _)) => api_num > *b_api || (api_num == *b_api && priority > *b_prio),
                };
                if replace {
                    best = Some((api_num, priority, rel));
                }
            }
        }
    }
    best.map(|(api, _, rel)| (rel, api))
}

#[cfg(test)]
pub fn build_headless_avd_config(sysdir_rel: &str, api_level: u32, memory_mb: u32) -> String {
    build_headless_avd_config_for(MANAGED_AVD_NAME, sysdir_rel, api_level, memory_mb)
}

pub fn build_headless_avd_config_for(avd_name: &str, sysdir_rel: &str, api_level: u32, memory_mb: u32) -> String {
    format!(
        "AvdId={avd_name}\n\
         PlayStore.enabled=no\n\
         abi.type=x86_64\n\
         avd.ini.displayname=Free New Desk Headless Companion\n\
         avd.ini.encoding=UTF-8\n\
         disk.cachePartition=yes\n\
         disk.cachePartition.size=66MB\n\
         disk.dataPartition.size=2048M\n\
         fastboot.chosenSnapshotFile=\n\
         fastboot.forceChosenSnapshotBoot=no\n\
         fastboot.forceColdBoot=no\n\
         fastboot.forceFastBoot=yes\n\
         hw.accelerometer=no\n\
         hw.audioInput=no\n\
         hw.audioOutput=no\n\
         hw.battery=yes\n\
         hw.camera.back=none\n\
         hw.camera.front=none\n\
         hw.cpu.arch=x86_64\n\
         hw.cpu.ncore=4\n\
         hw.dPad=no\n\
         hw.gps=no\n\
         hw.gpu.enabled=yes\n\
         hw.gpu.mode=auto\n\
         hw.keyboard=yes\n\
         hw.lcd.density=240\n\
         hw.lcd.height=1280\n\
         hw.lcd.width=720\n\
         hw.mainKeys=no\n\
         hw.ramSize={memory_mb}\n\
         hw.sdCard=yes\n\
         hw.sensors.orientation=no\n\
         hw.sensors.proximity=no\n\
         hw.useext4=yes\n\
         image.sysdir.1={sysdir_rel}\n\
         kernel.newDeviceNaming=autodetect\n\
         kernel.supportsYaffs2=autodetect\n\
         runtime.network.latency=none\n\
         runtime.network.speed=full\n\
         sdcard.size=512M\n\
         showDeviceFrame=no\n\
         tag.display=Google APIs\n\
         tag.id=google_apis\n\
         target=android-{api_level}\n\
         vm.heapSize=256\n"
    )
}

pub fn parse_netsh_rule_allows_program(raw: &str, program_path: Option<&Path>) -> bool {
    // `netsh advfirewall firewall show rule ... verbose` wraps long program paths at column 80
    // (e.g. `qemu-system-x86_\r\n64-headless.exe`). Strip line breaks before matching paths, and
    // support both English and Simplified Chinese Windows netsh output.
    let unwrapped = raw.replace("\r\n", "").replace('\n', "").to_ascii_lowercase();
    let enabled = (unwrapped.contains("enabled:") && unwrapped.contains("yes"))
        || (raw.contains("已启用:") && raw.contains("是"));
    let allowed = (unwrapped.contains("action:") && unwrapped.contains("allow"))
        || (raw.contains("操作:") && raw.contains("允许"));
    if !enabled || !allowed {
        return false;
    }
    if let Some(p) = program_path {
        let needle = p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        if !needle.is_empty() && !unwrapped.contains(&needle) {
            let compact_hay = unwrapped.replace(' ', "");
            let compact_needle = needle.replace(' ', "");
            if !compact_hay.contains(&compact_needle) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_netsh_80col_wrapped_program_path_detection() {
        let wrapped_en = "\
Rule Name:                            Android Emulator Headless Localhost In\r\n\
Enabled:                              Yes\r\n\
RemoteIP:                             127.0.0.1/32\r\n\
Program:                              D:\\Program Files\\Android\\AndroidSDK\\emulator\\qemu\\windows-x86_64\\qemu-system-x86_\r\n\
64-headless.exe\r\n\
Action:                               Allow\r\n";
        let target = Path::new(r"D:\Program Files\Android\AndroidSDK\emulator\qemu\windows-x86_64\qemu-system-x86_64-headless.exe");
        assert!(parse_netsh_rule_allows_program(wrapped_en, Some(target)));
        assert!(!parse_netsh_rule_allows_program(
            wrapped_en,
            Some(Path::new(r"D:\Other\qemu-system-x86_64-headless.exe"))
        ));

        let wrapped_zh = "\
规则名称:                             Android Emulator Headless Localhost In\r\n\
已启用:                               是\r\n\
程序:                                 D:\\FreeNewDesk\\android-sdk\\emulator\\qemu\\windows-x86_64\\qemu-system-x86_\r\n\
64-headless.exe\r\n\
操作:                                 允许\r\n";
        assert!(parse_netsh_rule_allows_program(
            wrapped_zh,
            Some(Path::new(r"D:\FreeNewDesk\android-sdk\emulator\qemu\windows-x86_64\qemu-system-x86_64-headless.exe"))
        ));

        let disabled = wrapped_en.replace("Yes", "No");
        assert!(!parse_netsh_rule_allows_program(&disabled, Some(target)));
    }

    #[test]
    fn test_headless_avd_config_generation_and_sys_image_discovery() {
        let cfg = build_headless_avd_config(r"system-images\android-35\google_apis\x86_64\", 35, 2048);
        assert!(cfg.contains("hw.ramSize=2048"));
        assert!(cfg.contains("fastboot.forceFastBoot=yes"));
        assert!(cfg.contains("hw.audioOutput=no"));
        assert!(cfg.contains("PlayStore.enabled=no"));

        let dir = std::env::temp_dir().join(format!("fnd-sdk-test-{}", uuid::Uuid::new_v4().simple()));
        let img35 = dir.join("system-images").join("android-35").join("google_apis").join("x86_64");
        let img34 = dir.join("system-images").join("android-34").join("default").join("x86_64");
        std::fs::create_dir_all(&img35).unwrap();
        std::fs::create_dir_all(&img34).unwrap();
        std::fs::write(img35.join("source.properties"), "Pkg.Revision=1\n").unwrap();
        std::fs::write(img34.join("source.properties"), "Pkg.Revision=1\n").unwrap();

        let (rel, api) = find_best_x86_64_sys_image(&dir).expect("should find latest api");
        assert_eq!(api, 35);
        assert_eq!(rel, "system-images/android-35/google_apis/x86_64/");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "Requires local Android SDK + WHPX; run manually to verify real headless AVD boot & pairing"]
    async fn test_live_local_headless_android_e2e() {
        let dir = std::env::temp_dir().join(format!("fnd-live-android-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let resource_dir = repo_root.join(".packaging");
        let db = Arc::new(AppDatabase::open(&dir.join("app.sqlite")).unwrap());
        let http = reqwest::Client::new();
        let companion = Arc::new(NativeCompanionService::new(Arc::clone(&db), http, resource_dir));
        let local = NativeLocalAndroidService::new(Arc::clone(&db), Arc::clone(&companion), dir.clone());

        let st0 = local.status().await;
        println!("[E2E] initial status = {st0}");
        assert_eq!(st0["sdkReady"], true);
        assert_eq!(st0["accelReady"], true);

        let started_t = Instant::now();
        let start_res = local.start(&json!({})).await.expect("local headless android start should succeed");
        println!("[E2E] started in {:?} -> {start_res}", started_t.elapsed());
        assert_eq!(start_res["ok"], true);
        assert_eq!(start_res["probe"]["ok"], true);

        // Verify companion.status() now shows connected!
        let cst = companion.status().await;
        println!("[E2E] companion status = {cst}");
        assert_eq!(cst["probe"]["ok"], true);

        // Verify real non-root app UID inside emulator resolves external DNS & opens TCP!
        let sdk = local.discover_sdk().expect("sdk");
        let adb_exe = sdk.adb_exe.to_string_lossy().into_owned();
        let serial = start_res["serial"].as_str().unwrap_or(MANAGED_EMU_SERIAL);
        let (dns_code, dns_out, dns_err) = NativeLocalAndroidService::run_cmd(
            &adb_exe,
            &[
                "-s",
                serial,
                "shell",
                "u=$(stat -c %u /data/data/org.freenewdesk.companion); su $u sh -c \"(printf 'HEAD / HTTP/1.0\\r\\nHost: www.baidu.com\\r\\n\\r\\n'; sleep 1) | toybox nc -w 5 www.baidu.com 80 | head -n 1\"",
            ],
            12_000,
        )
        .await
        .expect("app uid dns test");
        println!("[E2E] non-root app UID DNS+HTTP test (code={dns_code}): out={dns_out:?} err={dns_err:?}");
        assert!(dns_out.contains("HTTP/"), "non-root companion UID must resolve DNS & reach internet: {dns_out}");

        // Verify companion runs with primaryCpuAbi=arm64-v8a so arm64-only packed DexNative .so loads!
        let (_, abi_out, _) = NativeLocalAndroidService::run_cmd(
            &adb_exe,
            &["-s", serial, "shell", "dumpsys package org.freenewdesk.companion | grep primaryCpuAbi"],
            6_000,
        )
        .await
        .expect("abi check");
        println!("[E2E] companion primaryCpuAbi = {}", abi_out.trim());
        assert!(abi_out.contains("arm64-v8a"), "companion must use arm64-v8a ABI: {abi_out}");

        // Verify healthy status matches running state
        let st_running = local.status().await;
        println!("[E2E] running status = running={} healthy={} pid={}", st_running["running"], st_running["healthy"], st_running["pid"]);
        assert_eq!(st_running["running"], true);
        assert_eq!(st_running["healthy"], true);

        // Security negative checks against the live hardened Companion HTTP server
        let active_token = db
            .get_setting("androidCompanion.token")
            .ok()
            .flatten()
            .unwrap_or_default();
        assert!(!active_token.is_empty(), "paired companion token must be persisted");
        let stream_ticket = crate::native_companion::derive_stream_ticket(&active_token);
        assert!(!stream_ticket.is_empty() && stream_ticket != active_token);

        let sec_http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let unauth_proxy = sec_http
            .get("http://127.0.0.1:18765/proxy?do=wex")
            .send()
            .await
            .expect("unauth proxy request");
        println!("[E2E-SEC] unauth /proxy?do=wex -> HTTP {}", unauth_proxy.status().as_u16());
        assert_eq!(unauth_proxy.status().as_u16(), 401);

        let ticket_rpc = sec_http
            .post("http://127.0.0.1:18765/rpc")
            .header("Authorization", format!("Bearer {stream_ticket}"))
            .json(&json!({ "method": "dialog/snapshot" }))
            .send()
            .await
            .expect("ticket rpc request");
        println!("[E2E-SEC] streamTicket /rpc -> HTTP {}", ticket_rpc.status().as_u16());
        assert_eq!(ticket_rpc.status().as_u16(), 401);

        let auth_health = sec_http
            .get("http://127.0.0.1:18765/health")
            .header("Authorization", format!("Bearer {active_token}"))
            .send()
            .await
            .expect("auth health request");
        assert_eq!(auth_health.status().as_u16(), 200);
        assert!(
            auth_health.headers().get("access-control-allow-origin").is_none(),
            "wildcard CORS header must be removed"
        );
        println!("[E2E-SEC] auth /health -> HTTP 200 with no Access-Control-Allow-Origin");

        // Optional external live source verification hook (keeps private test sources out of repo)
        if let Ok(script) = std::env::var("FND_LIVE_VERIFY_SCRIPT") {
            if !script.trim().is_empty() {
                let status = tokio::process::Command::new("node")
                    .arg(&script)
                    .env("FND_VERIFY_TOKEN", &active_token)
                    .status()
                    .await
                    .expect("run live verify script");
                assert!(status.success(), "external live verification script failed");
            }
        }

        // Verify restart() cleanly stops and restarts healthy instance
        let restart_t = Instant::now();
        let restart_res = local.restart(&json!({})).await.expect("local headless android restart should succeed");
        println!("[E2E] restarted in {:?} -> ok={} probe={}", restart_t.elapsed(), restart_res["ok"], restart_res["probe"]["ok"]);
        assert_eq!(restart_res["ok"], true);
        assert_eq!(restart_res["probe"]["ok"], true);

        // Gracefully stop & verify process tree is truly gone and status reports running=false!
        let stop_res = local.stop().await.expect("local headless android stop should succeed");
        println!("[E2E] stopped -> {stop_res}");
        assert_eq!(stop_res["ok"], true);
        assert_eq!(stop_res["stopped"], true);
        assert_eq!(stop_res["status"]["running"], false, "status after stop must report running=false");
        assert!(
            NativeLocalAndroidService::find_managed_avd_processes().await.live_pids.is_empty(),
            "zero live managed AVD processes should remain after stop"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
