use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInvocation {
    pub id: String,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBackendStatus {
    pub active_route: String,
    pub sidecar_running: bool,
    pub supports_native_adapters: bool,
    pub idle_timeout_secs: u64,
}

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

struct SidecarProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    last_used: Instant,
}

/// Route A -> Route B architectural boundary.
/// Full-duplex multiplexed NDJSON router: fast local reads (e.g. `source:list`, `live:listSources`)
/// never block behind slow network operations (`config:importText`, `source:checkImportGroup`, `source:audit`).
pub struct SourceRuntimeRouter {
    node_exe: PathBuf,
    worker_entry: PathBuf,
    user_data_dir: PathBuf,
    resource_dir: PathBuf,
    idle_timeout: Duration,
    proc_state: Arc<Mutex<SidecarProcess>>,
    pending: PendingMap,
}

fn timeout_for_method(method: &str) -> Duration {
    match method {
        "config:importText"
        | "config:importFile"
        | "live:importUrl"
        | "live:importFile"
        | "source:checkImportGroup"
        | "source:audit"
        | "source:exportAudit"
        | "source:aggregateSearch"
        | "source:setEnabledBulk"
        | "music:addLocalSource"
        | "music:addNetworkSource"
        | "music:updateCredentials"
        | "music:resolveSmbConflict"
        | "music:scan"
        | "companion:adbInstall"
        | "companion:adbForward"
        | "diagnostics:export" => Duration::from_secs(120),
        _ => Duration::from_secs(30),
    }
}

impl SourceRuntimeRouter {
    pub fn new(node_exe: PathBuf, worker_entry: PathBuf, user_data_dir: PathBuf, resource_dir: PathBuf) -> Self {
        Self {
            node_exe,
            worker_entry,
            user_data_dir,
            resource_dir,
            idle_timeout: Duration::from_secs(600),
            proc_state: Arc::new(Mutex::new(SidecarProcess {
                child: None,
                stdin: None,
                last_used: Instant::now(),
            })),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn status(&self) -> RuntimeBackendStatus {
        let guard = self.proc_state.lock().await;
        RuntimeBackendStatus {
            active_route: "route-a-hybrid-sidecar".to_string(),
            sidecar_running: guard.child.is_some(),
            supports_native_adapters: false,
            idle_timeout_secs: self.idle_timeout.as_secs(),
        }
    }

    async fn fail_all_pending(pending: &PendingMap, reason: &str) {
        let mut map = pending.lock().await;
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(reason.to_string()));
        }
    }

    fn reset_process(guard: &mut SidecarProcess) {
        guard.stdin = None;
        if let Some(mut child) = guard.child.take() {
            let _ = child.start_kill();
        }
    }

    async fn ensure_running_and_write(&self, payload: &[u8]) -> Result<(), String> {
        let mut guard = self.proc_state.lock().await;
        guard.last_used = Instant::now();

        // Check if existing child already exited unexpectedly.
        if let Some(child) = guard.child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                Self::reset_process(&mut guard);
            }
        }

        if guard.child.is_none() {
            if !self.node_exe.is_file() || !self.worker_entry.is_file() {
                return Err(format!(
                    "Route A Node sidecar binary or entry missing ({:?} / {:?})",
                    self.node_exe, self.worker_entry
                ));
            }
            let mut cmd = Command::new(&self.node_exe);
            cmd.arg(&self.worker_entry)
                .env("FND_USER_DATA_DIR", &self.user_data_dir)
                .env("FND_RESOURCE_DIR", &self.resource_dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Failed to spawn Node sidecar: {e}"))?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| "Sidecar stdin unavailable".to_string())?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| "Sidecar stdout unavailable".to_string())?;

            let pending_ref = Arc::clone(&self.pending);
            let proc_ref = Arc::clone(&self.proc_state);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) => {
                            let mut p = proc_ref.lock().await;
                            Self::reset_process(&mut p);
                            drop(p);
                            Self::fail_all_pending(&pending_ref, "Sidecar terminated unexpectedly")
                                .await;
                            break;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                                continue;
                            };
                            let Some(id) = parsed.get("id").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let tx = {
                                let mut map = pending_ref.lock().await;
                                map.remove(id)
                            };
                            if let Some(tx) = tx {
                                let reply = if let Some(err) = parsed.get("error") {
                                    let msg = err
                                        .get("message")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("Sidecar invocation failed");
                                    Err(msg.to_string())
                                } else {
                                    Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
                                };
                                let _ = tx.send(reply);
                            }
                        }
                        Err(e) => {
                            let mut p = proc_ref.lock().await;
                            Self::reset_process(&mut p);
                            drop(p);
                            Self::fail_all_pending(&pending_ref, &format!("Sidecar read failed: {e}"))
                                .await;
                            break;
                        }
                    }
                }
            });

            guard.stdin = Some(stdin);
            guard.child = Some(child);
        }

        let stdin = guard
            .stdin
            .as_mut()
            .ok_or_else(|| "Sidecar stdin closed".to_string())?;
        if let Err(e) = stdin.write_all(payload).await {
            Self::reset_process(&mut guard);
            return Err(format!("Sidecar write failed: {e}"));
        }
        if let Err(e) = stdin.flush().await {
            Self::reset_process(&mut guard);
            return Err(format!("Sidecar flush failed: {e}"));
        }
        Ok(())
    }

    /// Multiplexed RPC invocation: registers a per-request oneshot channel, writes a single NDJSON line,
    /// releases the write lock immediately, and awaits only its matching response ID.
    pub async fn invoke(&self, request: RuntimeInvocation) -> Result<Value, String> {
        let req_id = request.id.clone();
        let req_timeout = timeout_for_method(&request.method);
        let mut payload = serde_json::to_string(&request).map_err(|e| e.to_string())?;
        payload.push('\n');

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().await;
            map.insert(req_id.clone(), tx);
        }

        if let Err(e) = self.ensure_running_and_write(payload.as_bytes()).await {
            let mut map = self.pending.lock().await;
            map.remove(&req_id);
            return Err(e);
        }

        match tokio::time::timeout(req_timeout, rx).await {
            Ok(Ok(result)) => {
                let mut guard = self.proc_state.lock().await;
                guard.last_used = Instant::now();
                result
            }
            Ok(Err(_)) => Err("Sidecar closed before responding".to_string()),
            Err(_) => {
                let mut map = self.pending.lock().await;
                map.remove(&req_id);
                Err(format!(
                    "Sidecar request '{}' timed out after {}s",
                    request.method,
                    req_timeout.as_secs()
                ))
            }
        }
    }

    pub async fn shutdown(&self) {
        let mut guard = self.proc_state.lock().await;
        guard.stdin = None;
        if let Some(mut child) = guard.child.take() {
            let _ = child.kill().await;
        }
        drop(guard);
        Self::fail_all_pending(&self.pending, "Sidecar shutting down").await;
    }

    pub async fn reap_if_idle(&self) {
        // Never reap while any RPC is still in-flight.
        if !self.pending.lock().await.is_empty() {
            return;
        }
        let mut guard = self.proc_state.lock().await;
        if guard.child.is_some() && guard.last_used.elapsed() >= self.idle_timeout {
            guard.stdin = None;
            if let Some(mut child) = guard.child.take() {
                let _ = child.kill().await;
            }
        }
    }
}
