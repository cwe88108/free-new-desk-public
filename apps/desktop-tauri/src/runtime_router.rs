use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBackendStatus {
    pub active_route: String,
    pub sidecar_running: bool,
    pub supports_native_adapters: bool,
    pub idle_timeout_secs: u64,
}

/// Route B Zero-Node Pure Rust + QuickJS-NG runtime status descriptor.
/// All 93 RPCs execute natively in Rust without spawning any `node.exe` sidecar.
pub struct SourceRuntimeRouter;

impl SourceRuntimeRouter {
    pub fn new() -> Self {
        Self
    }

    pub async fn status(&self) -> RuntimeBackendStatus {
        RuntimeBackendStatus {
            active_route: "route-b-pure-rust-quickjs".to_string(),
            sidecar_running: false,
            supports_native_adapters: true,
            idle_timeout_secs: 0,
        }
    }
}
