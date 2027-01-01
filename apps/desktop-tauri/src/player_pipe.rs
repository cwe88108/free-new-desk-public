use crate::player_shm::{PlayerShmReader, PlayerShmSnapshot};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
struct KillOnCloseJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for KillOnCloseJob {}

#[cfg(windows)]
impl KillOnCloseJob {
    fn create_and_assign(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_set == 0 {
                CloseHandle(job);
                return None;
            }
            let proc_handle = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
            if AssignProcessToJobObject(job, proc_handle) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }
}

#[cfg(windows)]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(not(windows))]
struct KillOnCloseJob;

#[cfg(not(windows))]
impl KillOnCloseJob {
    fn create_and_assign(_child: &Child) -> Option<Self> {
        None
    }
}

pub struct PlayerHostBridge {
    exe_path: PathBuf,
    state: Mutex<PlayerProcessState>,
}

struct PlayerProcessState {
    child: Option<Child>,
    job: Option<KillOnCloseJob>,
    shm_reader: Option<PlayerShmReader>,
    pipe_name: String,
    shm_name: String,
    parent_hwnd: Option<u64>,
}

impl PlayerHostBridge {
    pub fn new(exe_path: PathBuf) -> Self {
        Self {
            exe_path,
            state: Mutex::new(PlayerProcessState {
                child: None,
                job: None,
                shm_reader: None,
                pipe_name: String::new(),
                shm_name: String::new(),
                parent_hwnd: None,
            }),
        }
    }

    pub fn set_parent_hwnd(&self, hwnd: u64) {
        if let Ok(mut guard) = self.state.lock() {
            if hwnd != 0 {
                guard.parent_hwnd = Some(hwnd);
            }
        }
    }

    pub fn is_running(&self) -> bool {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(child) = guard.child.as_mut() {
                return matches!(child.try_wait(), Ok(None));
            }
        }
        false
    }

    pub fn child_pid(&self) -> Option<u32> {
        let mut guard = self.state.lock().ok()?;
        let child = guard.child.as_mut()?;
        if matches!(child.try_wait(), Ok(None)) {
            Some(child.id())
        } else {
            None
        }
    }

    pub fn shm_stats(&self) -> Option<PlayerShmSnapshot> {
        let mut guard = self.state.lock().ok()?;
        if guard.shm_name.is_empty() {
            return None;
        }
        let need_open = match &guard.shm_reader {
            Some(reader) => !reader.matches_name(&guard.shm_name),
            None => true,
        };
        if need_open {
            guard.shm_reader = PlayerShmReader::open(&guard.shm_name);
        }
        guard.shm_reader.as_ref()?.read_snapshot()
    }

    fn ensure_started_locked(&self, guard: &mut PlayerProcessState) -> Result<String, String> {
        if let Some(child) = guard.child.as_mut() {
            if let Ok(None) = child.try_wait() {
                return Ok(guard.pipe_name.clone());
            }
        }
        guard.shm_reader = None;
        guard.job = None;
        if !self.exe_path.is_file() {
            return Err(format!("player-host.exe not found at {:?}", self.exe_path));
        }

        let token = uuid::Uuid::new_v4().to_string();
        let leaf = format!("free-new-desk-tauri-{token}");
        let pipe_name = format!(r"\\.\pipe\{leaf}");
        let shm_name = format!(r"Local\fnd-player-shm-{leaf}");

        let mut cmd = Command::new(&self.exe_path);
        cmd.arg("--pipe")
            .arg(&pipe_name)
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(hwnd) = guard.parent_hwnd {
            cmd.arg("--parent-hwnd").arg(hwnd.to_string());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn player-host.exe: {e}"))?;
        let job = KillOnCloseJob::create_and_assign(&child);
        guard.child = Some(child);
        guard.job = job;
        guard.pipe_name = pipe_name.clone();
        guard.shm_name = shm_name;

        // Wait up to 10s for the named pipe to accept a real player.ping handshake.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last_err = String::from("Timed out waiting for player-host named pipe");
        while Instant::now() < deadline {
            if let Some(ch) = guard.child.as_mut() {
                if let Ok(Some(status)) = ch.try_wait() {
                    guard.child = None;
                    guard.job = None;
                    guard.shm_reader = None;
                    guard.pipe_name.clear();
                    guard.shm_name.clear();
                    return Err(format!("player-host.exe exited early with {status}"));
                }
            }
            match Self::raw_rpc_on_pipe(&pipe_name, "player.ping", json!({})) {
                Ok(_) => return Ok(pipe_name),
                Err(e) => {
                    last_err = e;
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        }
        Err(last_err)
    }

    fn raw_rpc_on_pipe(pipe_name: &str, method: &str, params: Value) -> Result<Value, String> {
        let mut pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name)
            .map_err(|e| format!("Failed to open PlayerHost pipe: {e}"))?;

        let req = json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "method": method,
            "params": params
        });
        let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        line.push('\n');
        pipe.write_all(line.as_bytes())
            .map_err(|e| format!("PlayerHost pipe write failed: {e}"))?;
        pipe.flush()
            .map_err(|e| format!("PlayerHost pipe flush failed: {e}"))?;

        let mut reader = BufReader::new(pipe);
        let mut response_line = String::new();
        reader
            .read_line(&mut response_line)
            .map_err(|e| format!("PlayerHost pipe read failed: {e}"))?;
        if response_line.is_empty() {
            return Err("PlayerHost closed pipe without response".into());
        }
        if response_line.len() > 256 * 1024 {
            return Err("PlayerHost response exceeded 256 KiB limit".into());
        }
        let parsed: Value = serde_json::from_str(response_line.trim())
            .map_err(|e| format!("Invalid PlayerHost JSON response: {e}"))?;
        if let Some(err) = parsed.get("error") {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("PlayerHost returned an error");
            return Err(msg.to_string());
        }
        Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn send_rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let pipe_name = {
            let mut guard = self.state.lock().map_err(|_| "Player lock poisoned".to_string())?;
            self.ensure_started_locked(&mut guard)?
        };
        Self::raw_rpc_on_pipe(&pipe_name, method, params)
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.state.lock() {
            let pipe_name = guard.pipe_name.clone();
            if !pipe_name.is_empty() {
                let _ = Self::raw_rpc_on_pipe(&pipe_name, "player.shutdown", json!({}));
            }
            if let Some(mut child) = guard.child.take() {
                let deadline = Instant::now() + Duration::from_millis(400);
                while Instant::now() < deadline {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            guard.shm_reader = None;
            guard.job = None;
            guard.pipe_name.clear();
            guard.shm_name.clear();
        }
    }
}

impl Drop for PlayerHostBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}
