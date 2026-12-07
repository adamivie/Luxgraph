//! Server configuration and entry point (01 §10.1, §11, §15). The tokio runtime, axum router,
//! WebSocket sessions, outbound scheduler and REST handlers are built by the api owner.

use std::net::SocketAddr;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::control::EngineHandle;

/// `auth.mode`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// Bearer tokens (default).
    #[default]
    Token,
    /// No auth — loopback binds only.
    None,
}

/// Server configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Bind address (default `127.0.0.1:7340`).
    pub bind: SocketAddr,
    /// Auth mode.
    pub auth: AuthMode,
    /// Allowed browser origins (Origin / Host checks).
    pub allowed_origins: Vec<String>,
    /// Max text frame (default 16 MiB).
    pub max_text: u32,
    /// Max subscriptions per client.
    pub max_subs: u32,
    /// Hello timeout, ms (default 5000).
    pub hello_timeout_ms: u32,
    /// Reliable queue bound per client, bytes (default 8 MiB).
    pub reliable_queue_bytes: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 7340)),
            auth: AuthMode::Token,
            allowed_origins: Vec::new(),
            max_text: 16 << 20,
            max_subs: 64,
            hello_timeout_ms: 5000,
            reliable_queue_bytes: 8 << 20,
        }
    }
}

/// Server startup failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// Bind failed.
    #[error("cannot bind {addr}: {source}")]
    Bind {
        /// Address.
        addr: SocketAddr,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// `auth.mode = none` on a non-loopback bind.
    #[error("auth mode 'none' is only allowed on loopback binds")]
    InsecureBind,
}

/// A running server (owns its tokio runtime thread).
#[derive(Debug)]
pub struct ApiServer {
    local_addr: SocketAddr,
}

impl ApiServer {
    /// Start the server on its own runtime thread.
    ///
    /// # Errors
    /// [`ServerError`].
    pub fn start(config: ServerConfig, engine: Arc<dyn EngineHandle>) -> Result<Self, ServerError> {
        let _ = (config, engine);
        unimplemented!("owner: api agent")
    }

    /// Bound address (port 0 resolved).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Graceful stop: close sessions (1001), drain, join.
    pub fn stop(self) {
        unimplemented!("owner: api agent")
    }
}
