use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};

pub const FND_PLAYER_SHM_MAGIC: u32 = 0x464E_4453; // "FNDS"
pub const FND_PLAYER_SHM_VERSION: u32 = 1;

/// Byte-identical mirror of `native/player-host/include/player_shm.h` (`PlayerSharedState`).
#[repr(C, align(64))]
pub struct RawPlayerSharedState {
    pub magic: u32,
    pub version: u32,
    pub seq: AtomicU64,
    pub host_pid: u32,
    pub flags: u32,
    pub sample_seq: u64,
    pub updated_tick_ms: u64,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub speed: f64,
    pub cache_duration: f64,
    pub width: f64,
    pub height: f64,
    pub fps: f64,
    pub video_bitrate: f64,
    pub audio_bitrate: f64,
    pub cache_bytes: i64,
    pub cache_total_bytes: i64,
    pub load_id: [u8; 96],
    pub load_status: [u8; 24],
    pub hwdec: [u8; 32],
    pub video_format: [u8; 32],
    pub audio_format: [u8; 32],
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerShmSnapshot {
    pub host_pid: u32,
    pub sample_seq: u64,
    pub updated_tick_ms: u64,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub speed: f64,
    pub cache_duration: f64,
    pub cache_bytes: i64,
    pub cache_total_bytes: i64,
    pub width: f64,
    pub height: f64,
    pub fps: f64,
    pub video_bitrate: f64,
    pub audio_bitrate: f64,
    pub paused: bool,
    pub muted: bool,
    pub paused_for_cache: bool,
    pub fullscreen: bool,
    pub pip: bool,
    pub sample_valid: bool,
    pub sample_position_stable: bool,
    pub load_id: String,
    pub load_status: String,
    pub hwdec: String,
    pub video_format: String,
    pub audio_format: String,
}

fn cstr_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Lock-free SeqLock read from Win32 shared memory (`< 0.01ms` latency).
#[cfg(windows)]
pub fn read_player_shm_snapshot(shm_name: &str) -> Option<PlayerShmSnapshot> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    };

    let wide: Vec<u16> = OsStr::new(shm_name).encode_wide().chain(Some(0)).collect();
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 4096) };
    if view.Value.is_null() {
        unsafe { CloseHandle(handle) };
        return None;
    }

    let state = unsafe { &*(view.Value as *const RawPlayerSharedState) };
    let mut snapshot = None;
    for _ in 0..8 {
        let s1 = state.seq.load(Ordering::Acquire);
        if (s1 & 1) == 1 {
            std::hint::spin_loop();
            continue;
        }
        if state.magic != FND_PLAYER_SHM_MAGIC || state.version != FND_PLAYER_SHM_VERSION {
            break;
        }
        let flags = state.flags;
        let candidate = PlayerShmSnapshot {
            host_pid: state.host_pid,
            sample_seq: state.sample_seq,
            updated_tick_ms: state.updated_tick_ms,
            position: state.position,
            duration: state.duration,
            volume: state.volume,
            speed: state.speed,
            cache_duration: state.cache_duration,
            cache_bytes: state.cache_bytes,
            cache_total_bytes: state.cache_total_bytes,
            width: state.width,
            height: state.height,
            fps: state.fps,
            video_bitrate: state.video_bitrate,
            audio_bitrate: state.audio_bitrate,
            paused: (flags & 1) != 0,
            muted: (flags & 2) != 0,
            paused_for_cache: (flags & 4) != 0,
            fullscreen: (flags & 8) != 0,
            pip: (flags & 16) != 0,
            sample_valid: (flags & 32) != 0,
            sample_position_stable: (flags & 64) != 0,
            load_id: cstr_field(&state.load_id),
            load_status: cstr_field(&state.load_status),
            hwdec: cstr_field(&state.hwdec),
            video_format: cstr_field(&state.video_format),
            audio_format: cstr_field(&state.audio_format),
        };
        std::sync::atomic::fence(Ordering::Acquire);
        let s2 = state.seq.load(Ordering::Acquire);
        if s1 == s2 {
            snapshot = Some(candidate);
            break;
        }
    }

    unsafe {
        UnmapViewOfFile(view);
        CloseHandle(handle);
    }
    snapshot
}

#[cfg(not(windows))]
pub fn read_player_shm_snapshot(_shm_name: &str) -> Option<PlayerShmSnapshot> {
    None
}
