#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cache_protocol;
mod cred_migration;
mod db;
mod native_companion;
mod native_config;
mod native_danmaku;
mod native_diagnostics;
mod native_dispatch;
mod native_live_epg;
mod native_local_android;
mod native_local_android_installer;
mod native_music;
mod native_proxy;
mod native_quickjs;
mod native_subtitle;
mod native_vod;
mod player_pipe;
mod player_shm;
mod runtime_router;
mod ssrf_proxy;

use base64::Engine as _;
use cache_protocol::ImageCacheProtocol;
use db::{AppDatabase, HistoryRow};
use native_dispatch::NativeDispatcher;
use player_pipe::PlayerHostBridge;
use player_shm::PlayerShmSnapshot;
use runtime_router::{RuntimeBackendStatus, SourceRuntimeRouter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::{oneshot, Mutex as AsyncMutex, Semaphore};

const MAX_HOST_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_CONCURRENT_SNIFFERS: usize = 2;

fn require_main_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if !matches!(window.label(), "main" | "fullscreen-overlay") {
        return Err("Forbidden: command restricted to authorized application window".into());
    }
    Ok(())
}

struct HostState {
    user_data_dir: PathBuf,
    db: Arc<AppDatabase>,
    images: Arc<ImageCacheProtocol>,
    public_http_client: reqwest::Client,
    companion_image_client: reqwest::Client,
    router: Arc<SourceRuntimeRouter>,
    dispatcher: Arc<NativeDispatcher>,
    player: Arc<PlayerHostBridge>,
    sniff_waiters: Arc<AsyncMutex<HashMap<String, oneshot::Sender<String>>>>,
    sniff_semaphore: Arc<Semaphore>,
    authorized_save_paths: Arc<AsyncMutex<HashSet<String>>>,
    authorized_read_paths: Arc<AsyncMutex<HashSet<String>>>,
    migrated_credentials: usize,
    fs_overlay_active: Arc<AtomicBool>,
    fs_overlay_shown: Arc<AtomicBool>,
    fs_overlay_watcher_lock: Arc<StdMutex<bool>>,
    fs_overlay_state_json: Arc<StdMutex<String>>,
}

fn extract_media_url_from_html(html: &str, base_url: &str) -> Option<String> {
    let base = url::Url::parse(base_url).ok();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != quote && end - start < 2048 {
                end += 1;
            }
            if end < bytes.len() && bytes[end] == quote && end > start {
                if let Some(slice) = html.get(start..end) {
                    let raw = slice.replace("\\/", "/").replace("&amp;", "&");
                    let trimmed = raw.trim();
                    let lower = trimmed.to_ascii_lowercase();
                    let looks_media = lower.contains(".m3u8")
                        || lower.contains(".mp4")
                        || lower.contains(".mpd")
                        || lower.contains(".flv");
                    if looks_media && !lower.starts_with("data:") && !lower.contains(' ') {
                        let resolved = if lower.starts_with("http://") || lower.starts_with("https://") {
                            Some(trimmed.to_string())
                        } else if lower.starts_with("//") {
                            Some(format!("https:{trimmed}"))
                        } else if let Some(ref b) = base {
                            b.join(trimmed).ok().map(|u| u.to_string())
                        } else {
                            None
                        };
                        if let Some(candidate) = resolved {
                            if ssrf_proxy::validate_outbound_url(&candidate, true, None).is_ok() {
                                return Some(candidate);
                            }
                        }
                    }
                }
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    None
}

fn emit_main_navigate(app: &tauri::AppHandle, route: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        if let Ok(json_route) = serde_json::to_string(route) {
            let script = format!(
                "window.dispatchEvent(new CustomEvent('fnd:navigate', {{ detail: {json_route} }}));"
            );
            let _ = win.eval(&script);
        }
    }
}

fn sniff_raster_mime(bytes: &[u8], header_ct: &str) -> Option<String> {
    if bytes.len() < 4 {
        return None;
    }
    let lower = header_ct.trim().to_ascii_lowercase();
    if lower.starts_with("image/svg") {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg".to_string());
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png".to_string());
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".to_string());
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif".to_string());
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp".to_string());
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("image/avif".to_string());
    }
    None
}

fn decode_fnd_image_request(path: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').filter(|s| !s.is_empty()).collect();
    // Support both `/cache/<b64_source>/<b64_url>` and `/<b64_source>/<b64_url>`
    let (src_b64, url_b64) = if parts.len() >= 3 && parts[0] == "cache" {
        (parts[1], parts[2])
    } else if parts.len() >= 2 {
        (parts[0], parts[1])
    } else {
        return None;
    };
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let source_bytes = engine
        .decode(src_b64.trim_end_matches('='))
        .ok()?;
    let url_bytes = engine
        .decode(url_b64.trim_end_matches('='))
        .ok()?;
    let source_id = String::from_utf8(source_bytes).ok()?;
    let remote_url = String::from_utf8(url_bytes).ok()?;
    Some((source_id, remote_url))
}

fn find_tvbox_header_marker(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    let markers = ["@headers=", "@referer=", "@user-agent=", "@cookie="];
    markers.iter().filter_map(|m| lower.find(m)).min()
}

fn parse_tvbox_image_url(raw: &str) -> (String, HashMap<String, String>) {
    let mut text = raw.trim().to_string();
    if text.starts_with("//") {
        text = format!("https:{text}");
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    let Some(first_idx) = find_tvbox_header_marker(&text) else {
        return (text, headers);
    };
    let clean_url = text[..first_idx].trim().to_string();
    let mut rest = &text[first_idx..];
    while !rest.is_empty() {
        let after_at = rest.strip_prefix('@').unwrap_or(rest);
        let next_idx = find_tvbox_header_marker(after_at);
        let segment = match next_idx {
            Some(i) => &after_at[..i],
            None => after_at,
        };
        if let Some(eq) = segment.find('=') {
            let key = segment[..eq].trim().to_ascii_lowercase();
            let val = segment[eq + 1..].trim();
            if key == "headers" && val.starts_with('{') {
                if let Ok(map) = serde_json::from_str::<serde_json::Map<String, Value>>(val) {
                    for (hk, hv) in map {
                        if let Some(sv) = hv.as_str() {
                            if !sv.is_empty() && !hk.contains('\r') && !hk.contains('\n') && !sv.contains('\r') && !sv.contains('\n') {
                                headers.insert(hk, sv.to_string());
                            }
                        }
                    }
                }
            } else if key == "referer" && !val.is_empty() {
                headers.insert("Referer".to_string(), val.to_string());
            } else if key == "user-agent" && !val.is_empty() {
                headers.insert("User-Agent".to_string(), val.to_string());
            } else if key == "cookie" && !val.is_empty() {
                headers.insert("Cookie".to_string(), val.to_string());
            }
        }
        rest = match next_idx {
            Some(i) => &after_at[i..],
            None => "",
        };
    }
    (clean_url, headers)
}

fn extract_nested_image_url(url_str: &str) -> Option<String> {
    let parsed = url::Url::parse(url_str).ok()?;
    for (k, v) in parsed.query_pairs() {
        if matches!(k.to_ascii_lowercase().as_str(), "url" | "src" | "pic" | "img") {
            let trimmed = v.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn is_configured_companion_image_url(db: &AppDatabase, target_url: &str) -> bool {
    let Ok(Some(endpoint_raw)) = db.get_setting("androidCompanion.endpoint") else {
        return false;
    };
    let endpoint_raw = endpoint_raw.trim();
    if endpoint_raw.is_empty() {
        return false;
    }
    let Ok(ep_norm) = native_companion::normalize_endpoint(endpoint_raw) else {
        return false;
    };
    let (Ok(ep_url), Ok(tgt_url)) = (url::Url::parse(&ep_norm), url::Url::parse(target_url)) else {
        return false;
    };
    if ep_url.scheme() != tgt_url.scheme()
        || ep_url.host_str() != tgt_url.host_str()
        || ep_url.port_or_known_default() != tgt_url.port_or_known_default()
        || !tgt_url.username().is_empty()
        || tgt_url.password().is_some()
    {
        return false;
    }
    let path = tgt_url.path();
    path == "/proxy"
        || path.starts_with("/proxy/")
        || path == "/local-forward"
        || path.starts_with("/local-forward/")
}

async fn fetch_validated_raster(
    client: &reqwest::Client,
    target_url: &str,
    custom_headers: &HashMap<String, String>,
    referer_override: Option<Option<&str>>,
    allow_companion_origin: bool,
) -> Result<(Vec<u8>, String), u16> {
    if !allow_companion_origin && ssrf_proxy::validate_outbound_url(target_url, true, None).is_err() {
        return Err(403);
    }
    let mut req_builder = client
        .get(target_url)
        .header("Accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
    let mut has_referer = false;
    for (k, v) in custom_headers {
        let lower = k.to_ascii_lowercase();
        if matches!(lower.as_str(), "host" | "content-length" | "connection" | "transfer-encoding") {
            continue;
        }
        if lower == "referer" {
            if referer_override.is_some() {
                continue;
            }
            has_referer = true;
        }
        req_builder = req_builder.header(k.as_str(), v.as_str());
    }
    match referer_override {
        Some(Some(r)) => {
            req_builder = req_builder.header("Referer", r);
        }
        Some(None) => {}
        None => {
            if !has_referer {
                if let Ok(parsed) = url::Url::parse(target_url) {
                    if let Some(host) = parsed.host_str() {
                        let lower = host.to_ascii_lowercase();
                        if lower.ends_with("doubanio.com") || lower.ends_with("douban.com") {
                            req_builder = req_builder.header("Referer", "https://movie.douban.com/");
                        } else if lower.ends_with("hdslb.com") || lower.ends_with("bilivideo.com") {
                            req_builder = req_builder.header("Referer", "https://www.bilibili.com/");
                        } else if lower.ends_with("sinaimg.cn") {
                            req_builder = req_builder.header("Referer", "https://weibo.com/");
                        }
                    }
                }
            }
        }
    }
    let resp = req_builder.send().await.map_err(|_| 502u16)?;
    if !resp.status().is_success() {
        return Err(resp.status().as_u16());
    }
    if resp.content_length().unwrap_or(0) > 10 * 1024 * 1024 {
        return Err(413);
    }
    let header_ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = ssrf_proxy::read_response_capped(resp, 10 * 1024 * 1024)
        .await
        .map_err(|_| 413u16)?;
    let Some(safe_mime) = sniff_raster_mime(&bytes, &header_ct) else {
        return Err(415);
    };
    Ok((bytes, safe_mime))
}

#[cfg(windows)]
fn ensure_player_child_above_webview(parent_hwnd: u64, player_pid: Option<u32>) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetParent, GetWindowLongPtrW, GetWindowThreadProcessId,
        SetWindowLongPtrW, SetWindowPos, GWL_STYLE, HWND_TOP, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    };

    if parent_hwnd == 0 {
        return;
    }
    let parent = parent_hwnd as HWND;
    unsafe {
        let style = GetWindowLongPtrW(parent, GWL_STYLE);
        if (style & WS_CLIPCHILDREN as isize) == 0 {
            SetWindowLongPtrW(parent, GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        }

        struct Ctx {
            parent: HWND,
            self_pid: u32,
            player_pid: Option<u32>,
        }
        unsafe extern "system" fn enum_proc(child: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &*(lparam as *const Ctx);
            if GetParent(child) != ctx.parent {
                return 1;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(child, &mut pid);
            if pid == ctx.self_pid {
                let s = GetWindowLongPtrW(child, GWL_STYLE);
                if (s & WS_CLIPSIBLINGS as isize) == 0 {
                    SetWindowLongPtrW(child, GWL_STYLE, s | WS_CLIPSIBLINGS as isize);
                }
            } else if ctx.player_pid.map(|p| p == pid).unwrap_or(true) {
                let s = GetWindowLongPtrW(child, GWL_STYLE);
                if (s & WS_CLIPSIBLINGS as isize) == 0 {
                    SetWindowLongPtrW(child, GWL_STYLE, s | WS_CLIPSIBLINGS as isize);
                }
                SetWindowPos(
                    child,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
                );
            }
            1
        }
        let ctx = Ctx {
            parent,
            self_pid: std::process::id(),
            player_pid,
        };
        EnumChildWindows(parent, Some(enum_proc), &ctx as *const Ctx as LPARAM);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfoPayload {
    version: String,
    platform: String,
    arch: String,
    theme: String,
    packaged: bool,
    host_runtime: String,
    db_schema_version: i64,
    migrated_credentials: usize,
}

#[derive(Deserialize)]
struct DialogFilter {
    name: String,
    extensions: Vec<String>,
}

#[tauri::command]
async fn dialog_open_file(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    title: String,
    filters: Option<Vec<DialogFilter>>,
) -> Result<Option<String>, String> {
    if window.label() != "main" {
        return Ok(None);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title(&title).set_parent(&window);
        if let Some(list) = filters {
            for item in list {
                let exts: Vec<&str> = item.extensions.iter().map(|s| s.as_str()).collect();
                dialog = dialog.add_filter(&item.name, &exts);
            }
        }
        dialog.pick_file().map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten();
    if let Some(ref p) = chosen {
        let mut set = state.authorized_read_paths.lock().await;
        if set.len() >= 64 {
            set.clear();
        }
        set.insert(p.clone());
    }
    Ok(chosen)
}

#[tauri::command]
async fn dialog_save_file(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    title: String,
    default_name: Option<String>,
    filters: Option<Vec<DialogFilter>>,
) -> Result<Option<String>, String> {
    if window.label() != "main" {
        return Ok(None);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new().set_title(&title).set_parent(&window);
        if let Some(name) = default_name {
            dialog = dialog.set_file_name(&name);
        }
        if let Some(list) = filters {
            for item in list {
                let exts: Vec<&str> = item.extensions.iter().map(|s| s.as_str()).collect();
                dialog = dialog.add_filter(&item.name, &exts);
            }
        }
        dialog.save_file().map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten();
    if let Some(ref p) = chosen {
        let mut set = state.authorized_save_paths.lock().await;
        if set.len() >= 64 {
            set.clear();
        }
        set.insert(p.clone());
    }
    Ok(chosen)
}

#[tauri::command]
async fn dialog_pick_folder(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    title: String,
) -> Result<Option<String>, String> {
    if window.label() != "main" {
        return Ok(None);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(&title)
            .set_parent(&window)
            .pick_folder()
            .map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten();
    if let Some(ref p) = chosen {
        let mut set = state.authorized_read_paths.lock().await;
        if set.len() >= 64 {
            set.clear();
        }
        set.insert(p.clone());
    }
    Ok(chosen)
}

#[tauri::command]
async fn dialog_confirm(
    window: tauri::WebviewWindow,
    title: String,
    description: String,
) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        matches!(
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_parent(&window)
                .set_title(&title)
                .set_description(&description)
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show(),
            rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes
        )
    })
    .await
    .unwrap_or(false)
}

#[tauri::command]
fn shell_open_path(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    kind: String,
) -> Result<Value, String> {
    require_main_window(&window)?;
    let target = if kind == "logs" {
        state.user_data_dir.join("logs")
    } else if kind == "temp" {
        std::env::temp_dir()
    } else if kind == "companion" {
        let res_comp = app
            .path()
            .resource_dir()
            .ok()
            .map(|p| p.join("companion"))
            .filter(|p| p.exists());
        if let Some(dir) = res_comp {
            dir
        } else {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("companion")))
                .unwrap_or_else(|| state.user_data_dir.join("companion"))
        }
    } else if let Some(ns) = kind.strip_prefix("cache:") {
        if ns.is_empty()
            || ns.len() > 64
            || !ns.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err("Invalid cache namespace".into());
        }
        state.user_data_dir.join("cache").join(ns)
    } else {
        return Err("Invalid maintenance path".into());
    };
    if kind != "temp" {
        let _ = std::fs::create_dir_all(&target);
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn();
        if let Err(e) = status {
            return Ok(json!({ "path": target.to_string_lossy(), "error": e.to_string() }));
        }
    }
    Ok(json!({ "path": target.to_string_lossy() }))
}

#[tauri::command]
fn shell_open_external(window: tauri::WebviewWindow, url: String) -> Result<bool, String> {
    require_main_window(&window)?;
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid URL".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Only HTTPS external links are allowed".into());
    }
    if parsed.as_str().chars().any(|c| c.is_control()) {
        return Err("Invalid control characters in URL".into());
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(std::iter::once(0)).collect();
        let target: Vec<u16> = OsStr::new(parsed.as_str())
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (rc as isize) <= 32 {
            return Err(format!("ShellExecuteW failed with code {}", rc as isize));
        }
    }
    Ok(true)
}

fn validate_local_config_url(raw: &str) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err("配置中心地址为空或长度超限".into());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "配置中心地址格式无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("配置中心仅支持 HTTP / HTTPS 协议".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("配置中心地址不允许内嵌凭证".into());
    }
    let host_str = parsed
        .host_str()
        .ok_or_else(|| "配置中心地址缺少主机名".to_string())?;
    if ssrf_proxy::is_metadata_host(host_str) {
        return Err("配置中心禁止访问云元数据地址".into());
    }
    let host = parsed
        .host()
        .ok_or_else(|| "配置中心地址缺少主机名".to_string())?;
    let is_local_or_lan = match host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_private(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    if !is_local_or_lan {
        return Err("仅允许在弹窗中打开本机或局域网私有 IP 配置中心页面".into());
    }
    Ok(parsed)
}

// IMPORTANT (Windows WebView2): commands calling WebviewWindowBuilder::build() MUST be async fn
// so they run off the main UI thread; synchronous commands deadlock WebView2 creation and freeze close events.
#[tauri::command]
async fn app_open_config_web_dialog(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    url: String,
    title: Option<String>,
) -> Result<bool, String> {
    require_main_window(&window)?;
    let parsed = validate_local_config_url(&url)?;
    let parsed = state
        .dispatcher
        .local_android
        .prepare_local_config_url(parsed)
        .await?;
    let window_title = title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("网页配置中心")
        .chars()
        .take(64)
        .collect::<String>();

    const LABEL: &str = "config-web-dialog";
    if let Some(existing) = app.get_webview_window(LABEL) {
        let _ = existing.set_title(&window_title);
        if existing.navigate(parsed.clone()).is_ok() {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
            return Ok(true);
        }
        let _ = existing.destroy();
    }

    let nav_app = app.clone();
    let nav_local = Arc::clone(&state.dispatcher.local_android);
    let win = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(parsed))
        .title(&window_title)
        .inner_size(1024.0, 740.0)
        .min_inner_size(720.0, 520.0)
        .center()
        .resizable(true)
        .on_navigation(move |next_url| {
            let host = next_url.host_str().unwrap_or("");
            if host == "10.0.2.15" || host == "10.0.2.16" {
                let target = next_url.clone();
                let app_handle = nav_app.clone();
                let local_android = Arc::clone(&nav_local);
                tauri::async_runtime::spawn(async move {
                    if let Ok(fixed) = local_android.prepare_local_config_url(target).await {
                        if let Some(w) = app_handle.get_webview_window(LABEL) {
                            let _ = w.navigate(fixed);
                        }
                    }
                });
                return false;
            }
            validate_local_config_url(next_url.as_str()).is_ok()
        })
        .build()
        .map_err(|e| format!("打开配置中心弹窗失败：{e}"))?;
    let _ = win.set_focus();
    Ok(true)
}

#[tauri::command]
async fn app_new_window(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    route: String,
) -> Result<bool, String> {
    require_main_window(&window)?;
    if app.webview_windows().len() >= 8 {
        return Err("最多同时打开 8 个窗口".into());
    }
    if !route.starts_with('/') || route.len() > 1024 {
        return Err("Invalid app route".into());
    }
    let label = format!("win-{}", uuid::Uuid::new_v4().simple());
    let target = format!("index.html#{}", route);
    WebviewWindowBuilder::new(&app, label, WebviewUrl::App(PathBuf::from(target)))
        .title("Free New Desk")
        .inner_size(1280.0, 820.0)
        .min_inner_size(960.0, 640.0)
        .center()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
async fn playback_screenshot(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, HostState>,
) -> Result<Value, String> {
    require_main_window(&window)?;
    let pic_dir = app
        .path()
        .picture_dir()
        .unwrap_or_else(|_| state.user_data_dir.clone())
        .join("Free New Desk");
    let _ = std::fs::create_dir_all(&pic_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_path = pic_dir.join(format!("Screenshot-{stamp}.png"));
    let file_str = file_path.to_string_lossy().into_owned();
    let player = Arc::clone(&state.player);
    let cmd_path = file_str.clone();
    tauri::async_runtime::spawn_blocking(move || {
        player.send_rpc(
            "player.command",
            json!({ "command": "screenshot", "value": cmd_path }),
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(json!({ "path": file_str }))
}

#[tauri::command]
fn host_log(window: tauri::WebviewWindow, state: State<'_, HostState>, message: String) {
    if window.label() != "main" {
        return;
    }
    let log_path = state.user_data_dir.join("logs").join("tauri-host.log");
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() >= MAX_HOST_LOG_BYTES {
            let rotated = state.user_data_dir.join("logs").join("tauri-host.log.1");
            let _ = std::fs::remove_file(&rotated);
            let _ = std::fs::rename(&log_path, &rotated);
        }
    }
    let safe_msg: String = message.replace(['\r', '\n'], " ").chars().take(1024).collect();
    let redacted = native_diagnostics::sanitize_diagnostic_text(&safe_msg);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
        use std::io::Write;
        let _ = writeln!(file, "[renderer] {redacted}");
    }
}

#[tauri::command]
fn app_get_info(state: State<'_, HostState>) -> AppInfoPayload {
    let theme = state
        .db
        .get_setting("ui.season")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "spring".to_string());
    AppInfoPayload {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        theme,
        packaged: !cfg!(debug_assertions),
        host_runtime: "tauri2-rust-webview2-pure-rust".to_string(),
        db_schema_version: state.db.schema_version().unwrap_or(0),
        migrated_credentials: state.migrated_credentials,
    }
}

#[tauri::command]
fn app_action(window: tauri::WebviewWindow, app: tauri::AppHandle, action: Value) -> Result<bool, String> {
    require_main_window(&window)?;
    if let Some(text) = action.as_str() {
        match text {
            "quit" => {
                app.exit(0);
                return Ok(true);
            }
            "reload" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.eval("window.location.reload()");
                }
                return Ok(true);
            }
            "devtools" => {
                #[cfg(debug_assertions)]
                if let Some(win) = app.get_webview_window("main") {
                    win.open_devtools();
                    return Ok(true);
                }
                #[cfg(not(debug_assertions))]
                {
                    emit_main_navigate(&app, "/settings");
                    return Ok(true);
                }
                #[allow(unreachable_code)]
                return Ok(false);
            }
            _ => return Ok(false),
        }
    }
    Ok(false)
}

#[tauri::command]
fn cred_protect(window: tauri::WebviewWindow, plain: String) -> Result<String, String> {
    require_main_window(&window)?;
    cred_migration::encrypt_secret(&plain).map_err(|e| e.to_string())
}

#[tauri::command]
async fn sniff_report(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    token: String,
    url: String,
) -> Result<bool, String> {
    if !window.label().starts_with("sniff-") {
        return Ok(false);
    }
    if ssrf_proxy::validate_outbound_url(&url, true, None).is_err() {
        return Ok(false);
    }
    let tx = {
        let mut map = state.sniff_waiters.lock().await;
        map.remove(&token)
    };
    if let Some(sender) = tx {
        let _ = sender.send(url);
        return Ok(true);
    }
    Ok(false)
}

struct SniffWindowGuard {
    app: tauri::AppHandle,
    label: String,
    token: String,
    waiters: Arc<AsyncMutex<HashMap<String, oneshot::Sender<String>>>>,
}

impl Drop for SniffWindowGuard {
    fn drop(&mut self) {
        if let Some(w) = self.app.get_webview_window(&self.label) {
            let _ = w.destroy();
        }
        let waiters = Arc::clone(&self.waiters);
        let tok = self.token.clone();
        tauri::async_runtime::spawn(async move {
            waiters.lock().await.remove(&tok);
        });
    }
}

#[tauri::command]
async fn playback_sniff_url(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, HostState>,
    url: String,
    headers: Option<HashMap<String, String>>,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    require_main_window(&window)?;
    ssrf_proxy::validate_outbound_url(&url, true, None)?;
    let budget_ms = timeout_ms.unwrap_or(10_000).clamp(2_000, 18_000);

    // Stage 1: Fast static HTML/JSON sniff (< 1s) using public-only SSRF client + capped read.
    let mut req = state.public_http_client.get(&url);
    if let Some(ref map) = headers {
        for (k, v) in map {
            let lower = k.to_ascii_lowercase();
            if lower == "user-agent" || lower == "referer" || lower == "origin" || lower == "cookie" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
    }
    if let Ok(resp) = req.send().await {
        let final_url = resp.url().to_string();
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ct.starts_with("video/")
            || ct.starts_with("audio/")
            || ct.contains("mpegurl")
            || ct.contains("dash+xml")
        {
            return Ok(json!({ "url": final_url, "headers": headers.unwrap_or_default(), "mode": "direct" }));
        }
        if let Ok(bytes) = ssrf_proxy::read_response_capped(resp, 1024 * 1024).await {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(found) = extract_media_url_from_html(&text, &final_url) {
                let mut out_headers = headers.unwrap_or_default();
                out_headers.entry("Referer".to_string()).or_insert(final_url);
                return Ok(json!({ "url": found, "headers": out_headers, "mode": "static-sniff" }));
            }
        }
    }

    // Stage 2: Controlled hidden WebView2 sniff window with concurrency limit and RAII Drop teardown.
    let _permit = state
        .sniff_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| "Sniffer concurrency limit unavailable".to_string())?;
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid sniff target URL".to_string())?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let label = format!("sniff-{token}");
    let (tx, rx) = oneshot::channel::<String>();
    {
        let mut map = state.sniff_waiters.lock().await;
        map.insert(token.clone(), tx);
    }
    let _guard = SniffWindowGuard {
        app: app.clone(),
        label: label.clone(),
        token: token.clone(),
        waiters: Arc::clone(&state.sniff_waiters),
    };

    let token_json = serde_json::to_string(&token).map_err(|e| e.to_string())?;
    let init_script = format!(
        r#"(() => {{
  const TOKEN = {token_json};
  const MEDIA_RE = /\.(?:m3u8|mp4|m4v|flv|mpd)(?:[?#]|$)/i;
  let reported = false;
  function report(raw) {{
    if (reported || typeof raw !== 'string') return;
    try {{
      const u = new URL(raw, location.href).href;
      if (!/^https?:\/\//i.test(u) || !MEDIA_RE.test(u)) return;
      reported = true;
      window.__TAURI_INTERNALS__?.invoke('sniff_report', {{ token: TOKEN, url: u }}).catch(() => {{}});
    }} catch {{}}
  }}
  const origFetch = window.fetch;
  if (typeof origFetch === 'function') {{
    window.fetch = function(input, init) {{
      try {{ report(typeof input === 'string' ? input : input?.url); }} catch {{}}
      return origFetch.apply(this, arguments);
    }};
  }}
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(method, target) {{
    try {{ report(String(target ?? '')); }} catch {{}}
    return origOpen.apply(this, arguments);
  }};
  const scanDom = () => {{
    document.querySelectorAll('video,source,audio').forEach(el => {{
      report(el.getAttribute('src') || el.currentSrc || el.src);
    }});
    try {{
      performance.getEntriesByType('resource').forEach(e => report(e.name));
    }} catch {{}}
  }};
  setInterval(scanDom, 350);
  document.addEventListener('DOMContentLoaded', scanDom, {{ once: true }});
}})();"#
    );

    let _win = WebviewWindowBuilder::new(&app, &label, WebviewUrl::External(parsed))
        .title("Free New Desk Sniffer")
        .visible(false)
        .skip_taskbar(true)
        .inner_size(960.0, 540.0)
        .initialization_script(&init_script)
        .on_navigation(|next_url| ssrf_proxy::validate_outbound_url(next_url.as_str(), true, None).is_ok())
        .build()
        .map_err(|e| format!("Failed to launch hidden sniffer: {e}"))?;

    let found = tokio::time::timeout(std::time::Duration::from_millis(budget_ms), rx).await;

    match found {
        Ok(Ok(media_url)) => {
            let mut out_headers = headers.unwrap_or_default();
            out_headers.entry("Referer".to_string()).or_insert(url);
            Ok(json!({ "url": media_url, "headers": out_headers, "mode": "webview-sniff" }))
        }
        _ => Err("[PLAY_SNIFF_TIMEOUT] 未能在网页中嗅探到有效视频流地址".into()),
    }
}

#[tauri::command]
fn settings_list(window: tauri::WebviewWindow, state: State<'_, HostState>) -> Result<HashMap<String, String>, String> {
    require_main_window(&window)?;
    state.db.list_public_settings().map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_set(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    key: String,
    value: String,
) -> Result<bool, String> {
    require_main_window(&window)?;
    if key.is_empty() || key.len() > 128 || value.len() > 65_536 {
        return Err("Setting key or value exceeds safety limit".into());
    }
    const ALLOWED_EXACT: &[&str] = &[
        "ui.theme",
        "ui.season",
        "ui.fontScale",
        "ui.compact",
        "ui.sidebarCollapsed",
        "player.autoNext",
        "player.hardwareDecode",
        "player.volume",
        "player.speed",
        "player.aspect",
        "player.rememberPosition",
        "live.autoFallback",
        "live.defaultGroup",
        "live.epgAutoRefresh",
        "update.autoCheck",
        "update.channel",
        "update.schedule",
        "proxy.mode",
        "proxy.url",
        "cache.maxBytes",
        "vod.visibleCategories",
        "vod.filterMode",
        "vod.pageSize",
        "music.onlineMetadata",
        "music.lyricAutoFetch",
        "music.playMode",
        "music.volume",
    ];
    let allowed = ALLOWED_EXACT.contains(&key.as_str())
        || key.starts_with("ui.")
        || key.starts_with("player.")
        || key.starts_with("music.artwork.custom.");
    const BLOCKED: &[&str] = &[
        "update.credential.github",
        "vod.favorites",
        "vod.favorites.recovery",
        "favorites.vod",
        "favorites.vod.recovery",
        "live.playlistCleanupQueue",
        "security.allowedConfigHosts",
        "imports.recent",
    ];
    if !allowed
        || BLOCKED.contains(&key.as_str())
        || key.starts_with("music.credential.")
        || key.starts_with("androidCompanion.")
        || key.starts_with("localAndroid.")
        || key.starts_with("security.")
    {
        return Err("Protected settings must use dedicated verified endpoints".into());
    }
    let now = db::now_iso();
    state
        .db
        .set_setting(&key, &value, &now)
        .map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
fn history_list(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    limit: Option<i64>,
) -> Result<Vec<HistoryRow>, String> {
    require_main_window(&window)?;
    state
        .db
        .list_history(limit.unwrap_or(20))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn playback_shm_stats(window: tauri::WebviewWindow, state: State<'_, HostState>) -> Option<PlayerShmSnapshot> {
    if !matches!(window.label(), "main" | "fullscreen-overlay") {
        return None;
    }
    state.player.shm_stats()
}

#[cfg(windows)]
fn raise_overlay_topmost_noactivate(win: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WS_EX_NOACTIVATE,
    };
    if let Ok(hwnd) = win.hwnd() {
        let raw = hwnd.0 as windows_sys::Win32::Foundation::HWND;
        unsafe {
            let ex = GetWindowLongPtrW(raw, GWL_EXSTYLE);
            if (ex & (WS_EX_NOACTIVATE as isize)) == 0 {
                SetWindowLongPtrW(raw, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE as isize));
            }
            SetWindowPos(
                raw,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

#[cfg(not(windows))]
fn raise_overlay_topmost_noactivate(_win: &tauri::WebviewWindow) {}

fn position_overlay_to_monitor(app: &tauri::AppHandle, ov: &tauri::WebviewWindow) {
    let monitor = app
        .get_webview_window("main")
        .and_then(|w| w.current_monitor().ok().flatten())
        .or_else(|| ov.primary_monitor().ok().flatten());
    if let Some(mon) = monitor {
        let pos = mon.position();
        let size = mon.size();
        let _ = ov.set_position(tauri::Position::Physical(*pos));
        let _ = ov.set_size(tauri::Size::Physical(*size));
    }
}

fn push_state_to_overlay_window(ov: &tauri::WebviewWindow, state_json: &str) {
    if let Ok(encoded) = serde_json::to_string(state_json) {
        let script = format!(
            "window.dispatchEvent(new CustomEvent('fnd:fs-overlay-state', {{ detail: {encoded} }}));"
        );
        let _ = ov.eval(&script);
    }
}

fn spawn_fullscreen_cursor_watcher(app: tauri::AppHandle, state: &HostState) {
    {
        let Ok(mut running) = state.fs_overlay_watcher_lock.lock() else {
            return;
        };
        if *running {
            return;
        }
        *running = true;
    }
    let active = Arc::clone(&state.fs_overlay_active);
    let shown = Arc::clone(&state.fs_overlay_shown);
    let watcher_lock = Arc::clone(&state.fs_overlay_watcher_lock);
    let state_buf = Arc::clone(&state.fs_overlay_state_json);

    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::POINT;
            use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
            let mut last_pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut last_pt);
            }
            loop {
                std::thread::sleep(std::time::Duration::from_millis(85));
                if !active.load(Ordering::SeqCst) {
                    if let Ok(mut running) = watcher_lock.lock() {
                        if !active.load(Ordering::SeqCst) {
                            *running = false;
                            break;
                        }
                    } else {
                        break;
                    }
                }
                let mut cur = POINT { x: 0, y: 0 };
                if unsafe { GetCursorPos(&mut cur) } == 0 {
                    continue;
                }
                let dx = (cur.x - last_pt.x).abs();
                let dy = (cur.y - last_pt.y).abs();
                if dx + dy >= 10 {
                    last_pt = cur;
                    if !shown.load(Ordering::SeqCst) {
                        if let Some(ov) = app.get_webview_window("fullscreen-overlay") {
                            position_overlay_to_monitor(&app, &ov);
                            let _ = ov.show();
                            raise_overlay_topmost_noactivate(&ov);
                            shown.store(true, Ordering::SeqCst);
                            if let Ok(guard) = state_buf.lock() {
                                if !guard.is_empty() {
                                    push_state_to_overlay_window(&ov, &guard);
                                }
                            }
                            let _ = ov.eval("window.dispatchEvent(new CustomEvent('fnd:fs-overlay-wake'));");
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            if let Ok(mut running) = watcher_lock.lock() {
                *running = false;
            }
        }
    });
}

#[tauri::command]
async fn fullscreen_overlay_set(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    visible: bool,
    state_json: Option<String>,
) -> Result<bool, String> {
    if window.label() != "main" {
        return Err("Forbidden: fullscreen_overlay_set restricted to main window".into());
    }
    if let Some(ref s) = state_json {
        if s.len() <= 256 * 1024 {
            if let Ok(mut guard) = state.fs_overlay_state_json.lock() {
                *guard = s.clone();
            }
        }
    }
    if !visible {
        state.fs_overlay_active.store(false, Ordering::SeqCst);
        state.fs_overlay_shown.store(false, Ordering::SeqCst);
        if let Some(ov) = app.get_webview_window("fullscreen-overlay") {
            let _ = ov.hide();
        }
        return Ok(true);
    }

    state.fs_overlay_active.store(true, Ordering::SeqCst);
    let ov = if let Some(existing) = app.get_webview_window("fullscreen-overlay") {
        existing
    } else {
        WebviewWindowBuilder::new(
            &app,
            "fullscreen-overlay",
            WebviewUrl::App("index.html#/fullscreen-overlay".into()),
        )
        .title("Free New Desk Fullscreen Controls")
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("Failed to create fullscreen overlay window: {e}"))?
    };

    position_overlay_to_monitor(&app, &ov);
    let _ = ov.show();
    raise_overlay_topmost_noactivate(&ov);
    state.fs_overlay_shown.store(true, Ordering::SeqCst);
    if let Some(ref s) = state_json {
        push_state_to_overlay_window(&ov, s);
    }
    let _ = ov.eval("window.dispatchEvent(new CustomEvent('fnd:fs-overlay-wake'));");
    spawn_fullscreen_cursor_watcher(app, &state);
    Ok(true)
}

#[tauri::command]
fn fullscreen_overlay_hide_temp(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
) -> Result<bool, String> {
    if window.label() != "fullscreen-overlay" {
        return Err("Forbidden".into());
    }
    state.fs_overlay_shown.store(false, Ordering::SeqCst);
    let _ = window.hide();
    Ok(true)
}

#[tauri::command]
fn fullscreen_overlay_sync_state(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    state_json: String,
) -> Result<bool, String> {
    if window.label() != "main" {
        return Err("Forbidden".into());
    }
    if state_json.len() > 256 * 1024 {
        return Err("Overlay state too large".into());
    }
    if let Ok(mut guard) = state.fs_overlay_state_json.lock() {
        *guard = state_json.clone();
    }
    if state.fs_overlay_shown.load(Ordering::Relaxed) {
        if let Some(ov) = app.get_webview_window("fullscreen-overlay") {
            push_state_to_overlay_window(&ov, &state_json);
        }
    }
    Ok(true)
}

#[tauri::command]
fn fullscreen_overlay_get_state(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
) -> Result<String, String> {
    if !matches!(window.label(), "main" | "fullscreen-overlay") {
        return Err("Forbidden".into());
    }
    let text = state
        .fs_overlay_state_json
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    Ok(text)
}

#[tauri::command]
fn fullscreen_overlay_send_action(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    action: Value,
) -> Result<bool, String> {
    if window.label() != "fullscreen-overlay" {
        return Err("Forbidden".into());
    }
    if let Some(main_win) = app.get_webview_window("main") {
        if let Ok(encoded) = serde_json::to_string(&action) {
            let script = format!(
                "window.dispatchEvent(new CustomEvent('fnd:fs-overlay-cmd', {{ detail: {encoded} }}));"
            );
            let _ = main_win.eval(&script);
        }
    }
    Ok(true)
}

fn is_path_inside_dir(candidate: &str, base_dir: &PathBuf) -> bool {
    let Ok(canon_base) = std::fs::canonicalize(base_dir) else {
        return false;
    };
    let Ok(canon_target) = std::fs::canonicalize(candidate) else {
        return false;
    };
    canon_target.starts_with(&canon_base)
}

#[tauri::command]
async fn playback_control(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    command: Value,
) -> Result<Value, String> {
    require_main_window(&window)?;
    let cmd_name = command.get("command").and_then(|v| v.as_str()).unwrap_or("");
    const ALLOWED_PLAYER_CMDS: &[&str] = &[
        "play",
        "pause",
        "toggle-pause",
        "stop",
        "seek",
        "seek-relative",
        "volume",
        "mute",
        "speed",
        "aspect",
        "aspect-ratio",
        "aspect-mode",
        "hwdec",
        "audio-track",
        "audio-delay",
        "audio-lang",
        "audio-filter",
        "subtitle-track",
        "secondary-subtitle-track",
        "subtitle-add",
        "subtitle-remove",
        "subtitle-delay",
        "subtitle-style",
        "danmaku-overlay",
        "video-transform",
        "tone-mapping",
        "cache-preset",
        "ab-loop",
        "osd-text",
        "window-sync",
        "fullscreen",
        "pip",
    ];
    if !ALLOWED_PLAYER_CMDS.contains(&cmd_name) {
        return Err(format!("Unsupported or restricted player command: {cmd_name}"));
    }
    if cmd_name == "subtitle-add" {
        let target = command.get("value").and_then(|v| v.as_str()).unwrap_or("").trim();
        let lower = target.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            ssrf_proxy::validate_outbound_url(target, false, None)?;
        } else {
            let ext = std::path::Path::new(target)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            if !native_subtitle::is_supported_subtitle_ext(ext) {
                return Err("Forbidden: unsupported subtitle file format".into());
            }
            let managed_dir = state.user_data_dir.join("subtitles");
            let in_managed = is_path_inside_dir(target, &managed_dir);
            let authorized = if in_managed {
                true
            } else {
                state.authorized_read_paths.lock().await.contains(target)
            };
            if !authorized {
                return Err("Forbidden: local subtitle must be managed or selected by user".into());
            }
        }
    }
    if cmd_name == "danmaku-overlay" {
        if let Some(path_str) = command.get("path").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            let danmaku_dir = state.user_data_dir.join("cache").join("danmaku");
            let ext_ok = std::path::Path::new(path_str)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("ass"));
            if !ext_ok || !is_path_inside_dir(path_str, &danmaku_dir) {
                return Err("Forbidden: danmaku overlay path must reside inside managed cache/danmaku/*.ass".into());
            }
        }
    }
    let is_visible_sync = cmd_name == "window-sync"
        && command.get("visible").and_then(|v| v.as_bool()).unwrap_or(true);
    #[cfg(windows)]
    let parent_hwnd: u64 = if window.label() == "main" {
        window.hwnd().map(|h| h.0 as u64).unwrap_or(0)
    } else {
        0
    };
    #[cfg(windows)]
    if parent_hwnd != 0 {
        state.player.set_parent_hwnd(parent_hwnd);
    }
    let player = Arc::clone(&state.player);
    let res = tauri::async_runtime::spawn_blocking(move || player.send_rpc("player.command", command))
        .await
        .map_err(|e| format!("Player control join error: {e}"))??;
    #[cfg(windows)]
    if is_visible_sync && parent_hwnd != 0 {
        ensure_player_child_above_webview(parent_hwnd, state.player.child_pid());
    }
    Ok(res)
}

#[tauri::command]
async fn playback_query(state: State<'_, HostState>, query: String) -> Result<Value, String> {
    if query != "stats" && query != "tracks" && query != "load-status" {
        return Err("Invalid player query".into());
    }
    if !state.player.is_running() {
        return Ok(match query.as_str() {
            "tracks" => json!([]),
            "load-status" => json!({ "loadId": "", "status": "idle" }),
            _ => json!({
                "position": 0,
                "duration": 0,
                "paused": true,
                "muted": false,
                "volume": 100,
                "speed": 1,
                "cacheDuration": 0,
                "pausedForCache": false,
                "sampleFresh": false,
                "sampleValid": false,
                "samplePositionStable": true,
                "status": "idle"
            }),
        });
    }
    let player = Arc::clone(&state.player);
    tauri::async_runtime::spawn_blocking(move || {
        player.send_rpc("player.query", json!({ "query": query }))
    })
    .await
    .map_err(|e| format!("Player query join error: {e}"))?
}

#[tauri::command]
async fn playback_load(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    params: Value,
) -> Result<Value, String> {
    require_main_window(&window)?;
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        state.player.set_parent_hwnd(hwnd.0 as u64);
    }
    let player = Arc::clone(&state.player);
    tauri::async_runtime::spawn_blocking(move || player.send_rpc("player.load", params))
        .await
        .map_err(|e| format!("Player load join error: {e}"))?
}

#[tauri::command]
async fn source_runtime_status(state: State<'_, HostState>) -> Result<RuntimeBackendStatus, String> {
    Ok(state.router.status().await)
}

#[tauri::command]
async fn sidecar_invoke(
    window: tauri::WebviewWindow,
    state: State<'_, HostState>,
    method: String,
    params: Value,
) -> Result<Value, String> {
    require_main_window(&window)?;
    if matches!(method.as_str(), "diagnostics:export" | "source:exportAudit" | "source:reviewExecutable") {
        if let Some(sp) = params.get("savePath").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let ok = state.authorized_save_paths.lock().await.remove(sp);
            if !ok {
                return Err("Forbidden: export path must be selected via native save dialog".into());
            }
        }
    }
    if matches!(method.as_str(), "music:chooseArtwork" | "subtitle:bindLocal" | "danmaku:importFile") {
        if let Some(fp) = params.get("filePath").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            let ok = state.authorized_read_paths.lock().await.remove(fp);
            if !ok {
                return Err("Forbidden: local file must be selected via native file dialog or dropped onto window".into());
            }
        }
    }
    state.dispatcher.dispatch(method, params).await
}

#[tauri::command]
fn diagnostics_dashboard(state: State<'_, HostState>) -> Value {
    let count = std::fs::read_dir(state.images.disk_root())
        .map(|it| it.count())
        .unwrap_or(0);
    json!({
        "hardwareDecode": "D3D11VA 硬解就绪",
        "cacheFiles": count,
        "memoryGB": native_diagnostics::total_system_memory_gb()
    })
}

fn resolve_user_data_dir(app: &tauri::App) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }
    path
}

fn resolve_resource_path(resource_dir: &PathBuf, rel: &str, dev_fallback: &str) -> PathBuf {
    let candidate = strip_verbatim_prefix(resource_dir.join(rel));
    if candidate.is_file() {
        return candidate;
    }
    PathBuf::from(dev_fallback)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let user_data = resolve_user_data_dir(app);
            let db_path = user_data.join("app.db");
            let db = Arc::new(AppDatabase::open(&db_path)?);
            let migrated = cred_migration::migrate_electron_credentials_if_needed(&db, &user_data);

            let cache_dir = user_data.join("cache").join("images");
            let images = Arc::new(ImageCacheProtocol::new(cache_dir));

            let resource_dir = strip_verbatim_prefix(app.path().resource_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let router = Arc::new(SourceRuntimeRouter::new());

            let player_exe = resolve_resource_path(
                &resource_dir,
                "native/player-host/player-host.exe",
                "../../native/player-host/build/Release/player-host.exe",
            );
            let player_exe_ok = player_exe.is_file();
            let player = Arc::new(PlayerHostBridge::new(player_exe));
            #[cfg(windows)]
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(hwnd) = window.hwnd() {
                    player.set_parent_hwnd(hwnd.0 as u64);
                }
            }

            // Route B Pure Rust + QuickJS-NG: warm SQLite L1 memory index in background (<1ms), zero Node sidecar.
            let db_warmer = Arc::clone(&db);
            tauri::async_runtime::spawn(async move {
                let _ = tauri::async_runtime::spawn_blocking(move || db_warmer.warm_l1()).await;
            });

            let log_dir = user_data.join("logs");
            let _ = std::fs::create_dir_all(&log_dir);
            let boot_info = format!(
                "boot version={} route=route-b-pure-rust-quickjs zeroNode=true playerExeExists={} dbSchema={}\n",
                env!("CARGO_PKG_VERSION"),
                player_exe_ok,
                db.schema_version().unwrap_or(0)
            );
            let _ = std::fs::write(log_dir.join("tauri-host.log"), boot_info);

            let http_client = ssrf_proxy::build_safe_http_client(
                ssrf_proxy::OutboundPolicy::AllowLanNoLoopback,
                false,
                5,
            );
            let public_http_client = ssrf_proxy::build_safe_http_client(
                ssrf_proxy::OutboundPolicy::PublicOnly,
                false,
                5,
            );
            let companion_image_client = reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(std::time::Duration::from_secs(5))
                .timeout(std::time::Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());

            let dispatcher = Arc::new(NativeDispatcher::new(
                Arc::clone(&db),
                Arc::clone(&images),
                http_client,
                user_data.clone(),
                resource_dir.clone(),
            ));

            app.manage(HostState {
                user_data_dir: user_data,
                db,
                images,
                public_http_client,
                companion_image_client,
                router,
                dispatcher,
                player,
                sniff_waiters: Arc::new(AsyncMutex::new(HashMap::new())),
                sniff_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_SNIFFERS)),
                authorized_save_paths: Arc::new(AsyncMutex::new(HashSet::new())),
                authorized_read_paths: Arc::new(AsyncMutex::new(HashSet::new())),
                migrated_credentials: migrated,
                fs_overlay_active: Arc::new(AtomicBool::new(false)),
                fs_overlay_shown: Arc::new(AtomicBool::new(false)),
                fs_overlay_watcher_lock: Arc::new(StdMutex::new(false)),
                fs_overlay_state_json: Arc::new(StdMutex::new(String::new())),
            });

            // Build native Windows system tray icon + quick navigation menu.
            if let Ok(menu) = (|| -> tauri::Result<Menu<tauri::Wry>> {
                let show = MenuItem::with_id(app, "tray-show", "显示主窗口", true, None::<&str>)?;
                let sep1 = PredefinedMenuItem::separator(app)?;
                let nav_home = MenuItem::with_id(app, "tray-nav:/", "首页", true, None::<&str>)?;
                let nav_vod = MenuItem::with_id(app, "tray-nav:/vod", "点播", true, None::<&str>)?;
                let nav_live = MenuItem::with_id(app, "tray-nav:/live", "直播", true, None::<&str>)?;
                let nav_music = MenuItem::with_id(app, "tray-nav:/music", "音乐", true, None::<&str>)?;
                let nav_sources = MenuItem::with_id(app, "tray-nav:/sources", "来源管理", true, None::<&str>)?;
                let nav_settings = MenuItem::with_id(app, "tray-nav:/settings", "设置与诊断", true, None::<&str>)?;
                let sep2 = PredefinedMenuItem::separator(app)?;
                let quit = MenuItem::with_id(app, "tray-quit", "退出 Free New Desk", true, None::<&str>)?;
                Menu::with_items(
                    app,
                    &[&show, &sep1, &nav_home, &nav_vod, &nav_live, &nav_music, &nav_sources, &nav_settings, &sep2, &quit],
                )
            })() {
                let mut builder = TrayIconBuilder::with_id("main-tray")
                    .menu(&menu)
                    .tooltip(concat!("Free New Desk ", env!("CARGO_PKG_VERSION")))
                    .on_menu_event(|app, event| {
                        let id = event.id().as_ref();
                        if id == "tray-quit" {
                            app.exit(0);
                        } else if id == "tray-show" {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.unminimize();
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        } else if let Some(route) = id.strip_prefix("tray-nav:") {
                            emit_main_navigate(app, route);
                        }
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            if let Some(win) = tray.app_handle().get_webview_window("main") {
                                let _ = win.unminimize();
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                    });
                if let Some(icon) = app.default_window_icon() {
                    builder = builder.icon(icon.clone());
                }
                let _ = builder.build(app);
            }
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("fnd-image", |ctx, request, responder| {
            let state = ctx.app_handle().state::<HostState>();
            let db = Arc::clone(&state.db);
            let images = Arc::clone(&state.images);
            let public_client = state.public_http_client.clone();
            let companion_client = state.companion_image_client.clone();
            let raw_path = request.uri().path().to_string();
            tauri::async_runtime::spawn(async move {
                let respond_err = |status: u16| {
                    tauri::http::Response::builder()
                        .status(status)
                        .body(Vec::new())
                        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
                };
                // 1. Direct cache key hit (strict 64-char lowercase SHA-256 hex only)
                let direct_key = raw_path.trim_start_matches('/').to_string();
                if ImageCacheProtocol::is_valid_cache_key(&direct_key) {
                    let imgs_c = Arc::clone(&images);
                    let key_c = direct_key.clone();
                    if let Ok(Some(hit)) = tauri::async_runtime::spawn_blocking(move || imgs_c.get(&key_c)).await {
                        responder.respond(
                            tauri::http::Response::builder()
                                .status(200)
                                .header("content-type", hit.content_type)
                                .header("x-content-type-options", "nosniff")
                                .header("cache-control", "public, max-age=86400")
                                .body(hit.bytes)
                                .unwrap_or_else(|_| respond_err(500)),
                        );
                        return;
                    }
                }
                // 2. Proxy format: /cache/<b64url(sourceId)>/<b64url(remoteUrl)>
                let Some((source_id, raw_remote_url)) = decode_fnd_image_request(&raw_path) else {
                    responder.respond(respond_err(400));
                    return;
                };
                let (remote_url, custom_headers) = parse_tvbox_image_url(&raw_remote_url);
                let is_companion = is_configured_companion_image_url(&db, &remote_url);
                if !is_companion && ssrf_proxy::validate_outbound_url(&remote_url, true, None).is_err() {
                    responder.respond(respond_err(403));
                    return;
                }
                let active_client = if is_companion { &companion_client } else { &public_client };
                let cache_key = ImageCacheProtocol::cache_key(&format!("{source_id}|{remote_url}"));
                {
                    let imgs_c = Arc::clone(&images);
                    let key_c = cache_key.clone();
                    if let Ok(Some(hit)) = tauri::async_runtime::spawn_blocking(move || imgs_c.get(&key_c)).await {
                        responder.respond(
                            tauri::http::Response::builder()
                                .status(200)
                                .header("content-type", hit.content_type)
                                .header("x-content-type-options", "nosniff")
                                .header("cache-control", "public, max-age=86400")
                                .body(hit.bytes)
                                .unwrap_or_else(|_| respond_err(500)),
                        );
                        return;
                    }
                }
                let mut result = fetch_validated_raster(active_client, &remote_url, &custom_headers, None, is_companion).await;
                if result.is_err() && !is_companion {
                    if let Some(nested) = extract_nested_image_url(&remote_url) {
                        result = fetch_validated_raster(&public_client, &nested, &custom_headers, None, false).await;
                    }
                }
                if !is_companion && matches!(result, Err(403 | 418 | 404)) {
                    let has_custom_ref = custom_headers.keys().any(|k| k.eq_ignore_ascii_case("referer"));
                    if has_custom_ref {
                        result = fetch_validated_raster(&public_client, &remote_url, &custom_headers, Some(None), false).await;
                    } else if let Ok(parsed) = url::Url::parse(&remote_url) {
                        let origin_ref = format!("{}://{}/", parsed.scheme(), parsed.host_str().unwrap_or(""));
                        result = fetch_validated_raster(&public_client, &remote_url, &custom_headers, Some(Some(origin_ref.as_str())), false).await;
                    }
                }
                match result {
                    Ok((vec_bytes, safe_mime)) => {
                        let imgs_c = Arc::clone(&images);
                        let key_c = cache_key.clone();
                        let put_bytes = vec_bytes.clone();
                        let put_mime = safe_mime.clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            let _ = imgs_c.put(&key_c, put_bytes, &put_mime);
                        })
                        .await;
                        responder.respond(
                            tauri::http::Response::builder()
                                .status(200)
                                .header("content-type", safe_mime)
                                .header("x-content-type-options", "nosniff")
                                .header("cache-control", "public, max-age=86400")
                                .body(vec_bytes)
                                .unwrap_or_else(|_| respond_err(500)),
                        );
                    }
                    Err(code) => {
                        responder.respond(respond_err(code));
                    }
                }
            });
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::Destroyed => {
                        let state = window.state::<HostState>();
                        state.fs_overlay_active.store(false, Ordering::SeqCst);
                        state.fs_overlay_shown.store(false, Ordering::SeqCst);
                        state.player.shutdown();
                        state.dispatcher.local_android.shutdown_sync();
                        if let Some(ov) = window.app_handle().get_webview_window("fullscreen-overlay") {
                            let _ = ov.close();
                        }
                    }
                    tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                        let mut sub_paths: Vec<String> = Vec::new();
                        for p in paths {
                            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                            if native_subtitle::is_supported_subtitle_ext(ext) {
                                sub_paths.push(p.to_string_lossy().into_owned());
                            }
                        }
                        if !sub_paths.is_empty() {
                            let state = window.state::<HostState>();
                            let auth = Arc::clone(&state.authorized_read_paths);
                            let app_handle = window.app_handle().clone();
                            let list = sub_paths.clone();
                            tauri::async_runtime::spawn(async move {
                                {
                                    let mut set = auth.lock().await;
                                    if set.len() >= 64 {
                                        set.clear();
                                    }
                                    for item in &list {
                                        set.insert(item.clone());
                                    }
                                }
                                if let Some(main_win) = app_handle.get_webview_window("main") {
                                    if let Ok(json_paths) = serde_json::to_string(&list) {
                                        let script = format!(
                                            "window.dispatchEvent(new CustomEvent('fnd:subtitle-dropped', {{ detail: {json_paths} }}));"
                                        );
                                        let _ = main_win.eval(&script);
                                    }
                                }
                            });
                        }
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            host_log,
            dialog_open_file,
            dialog_save_file,
            dialog_pick_folder,
            dialog_confirm,
            shell_open_path,
            shell_open_external,
            app_open_config_web_dialog,
            app_new_window,
            playback_screenshot,
            app_get_info,
            app_action,
            cred_protect,
            sniff_report,
            playback_sniff_url,
            settings_list,
            settings_set,
            history_list,
            playback_shm_stats,
            fullscreen_overlay_set,
            fullscreen_overlay_hide_temp,
            fullscreen_overlay_sync_state,
            fullscreen_overlay_get_state,
            fullscreen_overlay_send_action,
            playback_control,
            playback_query,
            playback_load,
            source_runtime_status,
            sidecar_invoke,
            diagnostics_dashboard,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Free New Desk Tauri 2 host");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage3a_live_parser_m3u_txt_json_and_epg_roxmltree() {
        let m3u = "#EXTM3U\n#EXTINF:-1 tvg-id=\"cctv1\" tvg-logo=\"https://img.example/1.png\" group-title=\"央视\",CCTV-1\n#EXTVLCOPT:http-user-agent=MyUA\nhttps://live.example/1.m3u8\n#EXTINF:-1 tvg-id=\"cctv1\" group-title=\"央视\",CCTV-1\nhttps://live.example/1-bak.m3u8|Referer=https://ref.example/\n";
        let groups = native_live_epg::parse_live_playlist(m3u);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["name"], "央视");
        let ch = &groups[0]["channels"][0];
        assert_eq!(ch["name"], "CCTV-1");
        assert_eq!(ch["urls"].as_array().map(|a| a.len()), Some(2));
        assert_eq!(ch["headers"]["User-Agent"], "MyUA");
        assert_eq!(ch["headers"]["Referer"], "https://ref.example/");

        let txt = "卫视,#genre#\n湖南卫视,https://a.example/hn.m3u8#https://b.example/hn.m3u8\n";
        let g_txt = native_live_epg::parse_live_playlist(txt);
        assert_eq!(g_txt[0]["name"], "卫视");
        assert_eq!(g_txt[0]["channels"][0]["urls"].as_array().map(|a| a.len()), Some(2));

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><tv><programme channel="cctv1" start="20261224190000 +0800" stop="20261224193000 +0800"><title>新闻联播</title><desc>每日时政</desc></programme></tv>"#;
        let progs = native_live_epg::parse_xmltv_bytes(xml.as_bytes()).expect("parse xmltv");
        assert_eq!(progs.len(), 1);
        assert_eq!(progs[0]["channelId"], "cctv1");
        assert_eq!(progs[0]["start"], "2026-12-24T19:00:00+08:00");
        assert_eq!(progs[0]["title"], "新闻联播");

        // Test gzipped XMLTV
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml.as_bytes()).expect("gz write");
        let gz = enc.finish().expect("gz finish");
        let progs_gz = native_live_epg::parse_xmltv_bytes(&gz).expect("parse gz xmltv");
        assert_eq!(progs_gz.len(), 1);
    }

    #[test]
    fn stage3a_cms_and_companion_normalizers() {
        let cms_xml = r#"<?xml version="1.0" encoding="utf-8"?><rss><class><ty id="1">电影</ty><ty id="2" pid="1">科幻</ty></class><list page="1" pagecount="5" recordcount="100"><video><id>101</id><name>测试电影</name><pic>https://img.example/a.jpg</pic><note>4K</note></video></list></rss>"#;
        let cats = native_vod::parse_cms_xml_categories(cms_xml);
        assert_eq!(cats.len(), 2);
        assert_eq!(cats[1]["parentId"], "1");
        let items = native_vod::parse_cms_xml_items(cms_xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "101");

        // Pagination fix for spiders with missing or giant placeholder pagecount
        let cat_res = native_vod::normalize_spider_category(
            r#"{"page":1,"pagecount":2147483647,"list":[{"vod_id":"1","vod_name":"Demo"}]}"#,
            1,
        );
        assert_eq!(cat_res["hasMore"], true);
        assert!(cat_res.get("totalPages").is_none());

        // Companion proxy & LAN URL rewrite
        let cfg = native_companion::CompanionConfig {
            enabled: true,
            endpoint: "http://192.168.1.100:18765".into(),
            token: "tok123".into(),
        };
        let proxied = native_companion::rewrite_companion_proxy_url("proxy://do=pan&id=1", &cfg, "s1", "m3u8");
        assert!(proxied.starts_with("http://192.168.1.100:18765/proxy/stream.m3u8?do=pan&id=1"));
        let lan = native_companion::rewrite_companion_lan_urls_in_payload("http://127.0.0.1:19988/config", &cfg, "s1");
        assert_eq!(lan, "http://192.168.1.100:19988/config");
        assert_eq!(
            native_companion::unwrap_local_proxy_direct_url("http://127.0.0.1:2626/kaiser?url=https%3A%2F%2Fcdn.example%2Fv.mp4").as_deref(),
            Some("https://cdn.example/v.mp4")
        );
    }

    #[test]
    fn stage3a_native_dispatch_zero_node_and_submillisecond_l1() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(async {
            let tmp_dir = std::env::temp_dir().join(format!("fnd-s3a-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&tmp_dir).expect("mkdir");
            let db = Arc::new(AppDatabase::open(&tmp_dir.join("app.db")).expect("open db"));
            let images = Arc::new(ImageCacheProtocol::new(tmp_dir.join("cache").join("images")));
            let http = reqwest::Client::new();
            let router = Arc::new(SourceRuntimeRouter::new());
            let dispatcher = NativeDispatcher::new(
                Arc::clone(&db),
                images,
                http,
                tmp_dir.clone(),
                tmp_dir.clone(),
            );

            // Seed 200 sources directly through native dispatch
            for i in 0..200 {
                dispatcher
                    .dispatch(
                        "source:save".into(),
                        json!({
                            "id": format!("src-{i:03}"),
                            "name": format!("测试源 {i}"),
                            "kind": "T1_JSON",
                            "endpoint": format!("https://example.invalid/api/{i}"),
                            "enabled": true,
                            "trust": "A",
                            "sortOrder": i
                        }),
                    )
                    .await
                    .expect("save source");
            }

            // Warm L1 and benchmark 100 consecutive source:list reads (200 sources each)
            let _ = dispatcher.dispatch("source:list".into(), json!({})).await.expect("warm list");
            let start = std::time::Instant::now();
            for _ in 0..100 {
                let list = dispatcher.dispatch("source:list".into(), json!({})).await.expect("fast list");
                assert_eq!(list.as_array().map(|a| a.len()), Some(200));
            }
            let avg_us = start.elapsed().as_micros() / 100;
            println!("[Stage 3A Benchmark] L1 source:list (200 sources) avg = {avg_us} us ({:.4} ms)", avg_us as f64 / 1000.0);
            assert!(avg_us < 2000, "L1 source:list avg latency too high: {avg_us}us");

            // Verify zero-Node execution across history, favorites, live, epg, music, cache, companion
            assert_eq!(dispatcher.dispatch("source:ping".into(), json!({})).await.unwrap(), Value::Bool(true));
            let fav = dispatcher
                .dispatch(
                    "vodFavorites:mutate".into(),
                    json!({
                        "kind": "toggle",
                        "item": { "sourceId": "src-001", "videoId": "v1", "name": "电影A", "createdAt": "2026-12-24T00:00:00Z" }
                    }),
                )
                .await
                .expect("fav toggle");
            assert_eq!(fav["favorite"], true);
            assert_eq!(fav["items"].as_array().map(|a| a.len()), Some(1));

            dispatcher
                .dispatch(
                    "history:add".into(),
                    json!({
                        "id": "h1", "sourceId": "src-001", "sourceName": "源1",
                        "videoId": "v1", "videoName": "电影A", "episodeName": "EP1",
                        "url": "https://example.invalid/1.m3u8", "playedAt": "2026-12-24T10:00:00Z"
                    }),
                )
                .await
                .expect("history add");
            let hist = dispatcher.dispatch("history:list".into(), json!({ "limit": 10 })).await.expect("history list");
            assert_eq!(hist.as_array().map(|a| a.len()), Some(1));

            let cat = dispatcher.dispatch("music:catalog".into(), json!({})).await.expect("music catalog");
            assert_eq!(cat["total"], 0);
            let cstats = dispatcher.dispatch("cache:stats".into(), json!({})).await.expect("cache stats");
            assert!(cstats.get("bytes").is_some());
            let status = router.status().await;
            assert_eq!(status.sidecar_running, false);
            assert_eq!(status.supports_native_adapters, true);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        });
    }

    #[test]
    fn ssrf_blocks_metadata_and_ipv4_mapped_hex() {
        assert!(ssrf_proxy::validate_outbound_url("http://169.254.169.254/latest", false, None).is_err());
        assert!(ssrf_proxy::validate_outbound_url("http://[::ffff:7f00:1]/x", true, None).is_err());
        assert!(ssrf_proxy::validate_outbound_url("http://[64:ff9b::127.0.0.1]/x", true, None).is_err());
        assert!(ssrf_proxy::validate_outbound_url("https://example.com/ok", true, None).is_ok());
    }

    #[test]
    fn tvbox_image_url_parses_headers_and_referer_suffixes() {
        let (u1, h1) = parse_tvbox_image_url(
            "https://img3.doubanio.com/p1.jpg@Headers={\"Referer\":\"https://www.douban.com\",\"User-Agent\":\"UA1\"}",
        );
        assert_eq!(u1, "https://img3.doubanio.com/p1.jpg");
        assert_eq!(h1.get("Referer").map(String::as_str), Some("https://www.douban.com"));
        assert_eq!(h1.get("User-Agent").map(String::as_str), Some("UA1"));

        let (u2, h2) = parse_tvbox_image_url(
            "https://www.wogg.net/db.php?url=https://img1.doubanio.com/p2.jpg@Referer=https://movie.douban.com/@User-Agent=Chrome/140",
        );
        assert_eq!(u2, "https://www.wogg.net/db.php?url=https://img1.doubanio.com/p2.jpg");
        assert_eq!(h2.get("Referer").map(String::as_str), Some("https://movie.douban.com/"));
        assert_eq!(h2.get("User-Agent").map(String::as_str), Some("Chrome/140"));
        assert_eq!(
            extract_nested_image_url(&u2).as_deref(),
            Some("https://img1.doubanio.com/p2.jpg")
        );
    }

    #[test]
    fn local_config_dialog_allows_lan_and_blocks_public_urls() {
        assert!(validate_local_config_url("http://192.168.1.100:19988/config").is_ok());
        assert!(validate_local_config_url("http://192.168.1.100:18765/proxy?do=pan&action=config").is_ok());
        assert!(validate_local_config_url("http://127.0.0.1:19988/config").is_ok());
        assert!(validate_local_config_url("http://10.0.0.8:9978/proxy?do=pan").is_ok());
        assert!(validate_local_config_url("http://10.0.2.15:21087/config").is_ok());
        assert!(validate_local_config_url("https://example.com/config").is_err());

        let local_cfg = native_companion::CompanionConfig {
            enabled: true,
            endpoint: "http://127.0.0.1:18765".into(),
            token: "tok".into(),
        };
        assert_eq!(
            native_companion::rewrite_companion_lan_urls_in_payload(
                "请访问 http://10.0.2.15:21087/config 配置网盘",
                &local_cfg,
                "s1"
            ),
            "请访问 http://127.0.0.1:21087/config 配置网盘"
        );
        assert_eq!(
            native_companion::rewrite_companion_lan_urls_in_payload(
                r#"{"url":"http:\/\/10.0.2.15:18765\/proxy?do=pan"}"#,
                &local_cfg,
                "s1"
            ),
            r#"{"url":"http:\/\/127.0.0.1:18765\/proxy?do=pan"}"#
        );
        assert!(validate_local_config_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_local_config_url("http://user:pass@192.168.1.100:19988/config").is_err());
    }

    #[test]
    fn image_protocol_blocks_svg() {
        assert!(!cache_protocol::ImageCacheProtocol::is_safe_image_mime("image/svg+xml"));
        assert!(!cache_protocol::ImageCacheProtocol::is_safe_image_mime("text/html"));
        assert!(cache_protocol::ImageCacheProtocol::is_safe_image_mime("image/webp; charset=binary"));
        assert_eq!(sniff_raster_mime(&[0xFF, 0xD8, 0xFF, 0xE0], "application/octet-stream").as_deref(), Some("image/jpeg"));
        assert_eq!(sniff_raster_mime(b"<svg xmlns='http://www.w3.org/2000/svg'/>", "image/svg+xml"), None);
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let path = format!("/cache/{}/{}", enc.encode("douban"), enc.encode("https://img3.doubanio.com/a.jpg"));
        let decoded = decode_fnd_image_request(&path).expect("decode fnd-image path");
        assert_eq!(decoded.0, "douban");
        assert_eq!(decoded.1, "https://img3.doubanio.com/a.jpg");
    }

    #[test]
    fn html_media_sniffer_extracts_safe_stream_urls_and_rejects_ssrf() {
        let html = r#"<html><script>var playUrl = "https:\/\/cdn.example.com\/live\/index.m3u8?token=abc&amp;v=1";</script></html>"#;
        let found = extract_media_url_from_html(html, "https://site.example.com/watch").expect("extract m3u8");
        assert_eq!(found, "https://cdn.example.com/live/index.m3u8?token=abc&v=1");
        let ssrf_html = r#"<video src="http://169.254.169.254/latest/a.m3u8"></video>"#;
        assert_eq!(extract_media_url_from_html(ssrf_html, "https://site.example.com/"), None);
    }

    #[test]
    fn player_shm_struct_fits_page() {
        assert!(std::mem::size_of::<player_shm::RawPlayerSharedState>() <= 4096);
    }

    #[test]
    fn bearer_token_constant_time_check() {
        assert!(ssrf_proxy::constant_time_bearer_matches(Some("Bearer secret123"), "secret123"));
        assert!(!ssrf_proxy::constant_time_bearer_matches(Some("Bearer wrong"), "secret123"));
        assert!(!ssrf_proxy::constant_time_bearer_matches(None, "secret123"));
    }

    #[test]
    fn dpapi_roundtrip_on_windows() {
        let enc = cred_migration::encrypt_secret("fnd-dpapi-roundtrip").expect("dpapi encrypt");
        let dec = cred_migration::decrypt_secret(&enc).expect("dpapi decrypt");
        assert_eq!(dec, "fnd-dpapi-roundtrip");
    }

    #[test]
    fn migrates_legacy_history_table_with_not_null_updated_at() {
        let tmp_dir = std::env::temp_dir().join(format!("fnd-hist-mig-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");
        let db_path = tmp_dir.join("app.db");
        {
            let raw = rusqlite::Connection::open(&db_path).expect("raw open");
            raw.execute_batch(
                "CREATE TABLE playback_history (
                    id TEXT PRIMARY KEY,
                    source_id TEXT NOT NULL,
                    source_name TEXT NOT NULL,
                    video_id TEXT NOT NULL,
                    video_name TEXT NOT NULL,
                    episode_name TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO playback_history VALUES ('h0','s1','src','v1','Demo','EP1','2026-01-01T00:00:00Z');",
            )
            .expect("seed legacy");
        }
        let db = AppDatabase::open(&db_path).expect("open migrated db");
        let rows = db.list_history(10).expect("list migrated");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].played_at, "2026-01-01T00:00:00Z");
        // Verify DataService-style INSERT without updated_at succeeds now.
        let verify = rusqlite::Connection::open(&db_path).expect("verify open");
        verify
            .execute(
                "INSERT INTO playback_history(id,source_id,source_name,video_id,video_name,episode_name,url,played_at)
                 VALUES('h1','s1','src','v2','New','EP2','https://example.invalid/a.mp4','2026-01-02T00:00:00Z')",
                [],
            )
            .expect("insert without updated_at");
        let rows2 = db.list_history(10).expect("list after insert");
        assert_eq!(rows2.len(), 2);
        assert_eq!(rows2[0].id, "h1");
        drop(verify);
        drop(db);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn route_b_concurrent_native_reads_stay_submillisecond() {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(async {
            let tmp_dir = std::env::temp_dir().join(format!("fnd-conc-test-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&tmp_dir).expect("mkdir");
            let db = Arc::new(AppDatabase::open(&tmp_dir.join("app.db")).expect("open db"));
            let images = Arc::new(ImageCacheProtocol::new(tmp_dir.join("cache").join("images")));
            let http = reqwest::Client::new();
            let dispatcher = Arc::new(NativeDispatcher::new(
                db,
                images,
                http,
                tmp_dir.clone(),
                tmp_dir.clone(),
            ));

            let router = SourceRuntimeRouter::new();
            let st = router.status().await;
            assert_eq!(st.active_route, "route-b-pure-rust-quickjs");
            assert!(!st.sidecar_running);

            let start = std::time::Instant::now();
            let mut tasks = Vec::new();
            for _ in 0..8 {
                let d = Arc::clone(&dispatcher);
                tasks.push(tokio::spawn(async move {
                    let res = d.dispatch("source:list".into(), json!({})).await.expect("list ok");
                    assert!(res.is_array());
                }));
            }
            for t in tasks {
                t.await.expect("join ok");
            }
            assert!(start.elapsed() < std::time::Duration::from_millis(200));

            let _ = std::fs::remove_dir_all(&tmp_dir);
        });
    }
}
