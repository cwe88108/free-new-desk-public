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

#[inline]
fn finite_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

unsafe fn read_snapshot_from_ptr(ptr: *const RawPlayerSharedState) -> Option<PlayerShmSnapshot> {
    let seq_ptr = std::ptr::addr_of!((*ptr).seq);
    for _ in 0..8 {
        let s1 = (*seq_ptr).load(Ordering::Acquire);
        if (s1 & 1) == 1 {
            std::hint::spin_loop();
            continue;
        }
        let magic = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).magic));
        let version = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).version));
        if magic != FND_PLAYER_SHM_MAGIC || version != FND_PLAYER_SHM_VERSION {
            return None;
        }
        let host_pid = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).host_pid));
        let flags = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).flags));
        let sample_seq = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).sample_seq));
        let updated_tick_ms = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).updated_tick_ms));
        let position = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).position)));
        let duration = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).duration)));
        let volume = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).volume)));
        let speed = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).speed)));
        let cache_duration = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).cache_duration)));
        let width = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).width)));
        let height = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).height)));
        let fps = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).fps)));
        let video_bitrate = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).video_bitrate)));
        let audio_bitrate = finite_f64(std::ptr::read_volatile(std::ptr::addr_of!((*ptr).audio_bitrate)));
        let cache_bytes = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).cache_bytes));
        let cache_total_bytes = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).cache_total_bytes));
        let load_id = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).load_id));
        let load_status = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).load_status));
        let hwdec = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).hwdec));
        let video_format = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).video_format));
        let audio_format = std::ptr::read_volatile(std::ptr::addr_of!((*ptr).audio_format));

        std::sync::atomic::fence(Ordering::Acquire);
        let s2 = (*seq_ptr).load(Ordering::Acquire);
        if s1 == s2 {
            return Some(PlayerShmSnapshot {
                host_pid,
                sample_seq,
                updated_tick_ms,
                position,
                duration,
                volume,
                speed,
                cache_duration,
                cache_bytes,
                cache_total_bytes,
                width,
                height,
                fps,
                video_bitrate,
                audio_bitrate,
                paused: (flags & 1) != 0,
                muted: (flags & 2) != 0,
                paused_for_cache: (flags & 4) != 0,
                fullscreen: (flags & 8) != 0,
                pip: (flags & 16) != 0,
                sample_valid: (flags & 32) != 0,
                sample_position_stable: (flags & 64) != 0,
                load_id: cstr_field(&load_id),
                load_status: cstr_field(&load_status),
                hwdec: cstr_field(&hwdec),
                video_format: cstr_field(&video_format),
                audio_format: cstr_field(&audio_format),
            });
        }
    }
    None
}

/// Persistent read-only shared memory mapping to avoid repeated kernel Open/Map/Unmap syscalls.
#[cfg(windows)]
pub struct PlayerShmReader {
    name: String,
    handle: windows_sys::Win32::Foundation::HANDLE,
    view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
}

#[cfg(windows)]
unsafe impl Send for PlayerShmReader {}

#[cfg(windows)]
impl PlayerShmReader {
    pub fn open(shm_name: &str) -> Option<Self> {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, FILE_MAP_READ};

        if shm_name.is_empty() {
            return None;
        }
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
        Some(Self {
            name: shm_name.to_string(),
            handle,
            view,
        })
    }

    pub fn matches_name(&self, shm_name: &str) -> bool {
        self.name == shm_name
    }

    pub fn read_snapshot(&self) -> Option<PlayerShmSnapshot> {
        if self.view.Value.is_null() {
            return None;
        }
        unsafe { read_snapshot_from_ptr(self.view.Value as *const RawPlayerSharedState) }
    }
}

#[cfg(windows)]
impl Drop for PlayerShmReader {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
                self.view.Value = std::ptr::null_mut();
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
                self.handle = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(not(windows))]
pub struct PlayerShmReader;

#[cfg(not(windows))]
impl PlayerShmReader {
    pub fn open(_shm_name: &str) -> Option<Self> {
        None
    }
    pub fn matches_name(&self, _shm_name: &str) -> bool {
        false
    }
    pub fn read_snapshot(&self) -> Option<PlayerShmSnapshot> {
        None
    }
}

/// Lock-free SeqLock read from Win32 shared memory (`< 0.01ms` latency).
#[allow(dead_code)]
pub fn read_player_shm_snapshot(shm_name: &str) -> Option<PlayerShmSnapshot> {
    PlayerShmReader::open(shm_name)?.read_snapshot()
}
