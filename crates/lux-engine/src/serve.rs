//! `run --serve/--port/--sidecar/--print-token`: the API server, the local owner token and
//! the runtime discovery file (01 §2.3, §18.3).
//!
//! On a successful bind the engine writes `<runtime_dir>/luxgraph/engine-<port>.json` (mode
//! `0600`) holding the local owner token (role `admin`); it is deleted on clean shutdown. In
//! sidecar mode one JSON line ([`SidecarAnnounce`]) is printed on stdout once listening, the
//! process leaves the parent's process group (so a UI crash does not take the engine down),
//! and with `--port 0` the bound port is the one reported.
//!
//! Requests reach Control over C5. The serving `run` path hands the Control ends to the
//! Control service ([`Served::take_control`], [`crate::backend`]); without one,
//! [`Served::poll`] answers every request with `MethodNotFound`, so clients fail fast instead
//! of timing out.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::Receiver;
use lux_api::auth::TokenRegistry;
use lux_api::discovery::{RuntimeFile, SidecarAnnounce, runtime_dir};
use lux_api::pairing::{IssuedCode, LocalPairing, PairingError};
use lux_api::server::{ApiServer, ServerConfig};
use lux_api::studio::StudioSource;
use lux_api::{ControlRequest, LuxError, Outbound};
use lux_core::rt::OutputOverrides;

use crate::engine::EngineError;
use crate::service::EngineLink;
use crate::tokens::{TokenFileSink, TokenStore, default_tokens_path};

/// Where and how to serve.
#[derive(Clone, Debug)]
pub struct ServeOptions {
    /// Bind address (`--serve`, or loopback with `--port`).
    pub bind: SocketAddr,
    /// `--sidecar`: announce on stdout and detach from the parent's process group.
    pub sidecar: bool,
    /// `--print-token`: print the local owner token on stdout.
    pub print_token: bool,
    /// Open project (recorded in the runtime file).
    pub project: Option<PathBuf>,
    /// Token store (`None` = the default `<config_dir>/tokens.json`).
    pub tokens: Option<PathBuf>,
    /// Runtime directory (`None` = the platform default).
    pub runtime_dir: Option<PathBuf>,
    /// Extra allowed `Host` names (`--allow-host`).
    pub allowed_hosts: Vec<String>,
    /// Extra allowed browser origins (`--allow-origin`).
    pub allowed_origins: Vec<String>,
    /// The Studio web build served at `/` (`None` = API only).
    pub studio: Option<StudioSource>,
    /// Local browser sessions without a pairing code.
    pub local_pairing: LocalPairing,
    /// Resume window of dropped sessions, seconds (`--session-keep-s`, 01 §10.9).
    pub session_keep_s: u32,
    /// The engine runs in safe mode (health says so before the first status).
    pub safe_mode: bool,
}

impl ServeOptions {
    /// Loopback on `port`.
    #[must_use]
    pub fn loopback(port: u16) -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], port)),
            sidecar: false,
            print_token: false,
            project: None,
            tokens: None,
            runtime_dir: None,
            allowed_hosts: Vec::new(),
            allowed_origins: Vec::new(),
            studio: None,
            local_pairing: LocalPairing::default(),
            session_keep_s: lux_api::server::DEFAULT_SESSION_KEEP_S,
            safe_mode: false,
        }
    }
}

/// A running API server with its discovery file.
#[derive(Debug)]
pub struct Served {
    server: Option<ApiServer>,
    link: Arc<EngineLink>,
    /// C5 receiver and outbound sender until the Control service takes them.
    control: Option<(
        Receiver<ControlRequest>,
        tokio::sync::mpsc::Sender<Outbound>,
    )>,
    runtime_dir: PathBuf,
    runtime_file: Option<PathBuf>,
    addr: SocketAddr,
    token: String,
}

impl Served {
    /// Starts the API server on `opts.bind` with a fresh local owner token plus the stored
    /// tokens, writes the runtime file and, in sidecar mode, announces on stdout.
    ///
    /// # Errors
    /// [`EngineError::Serve`] (bind failures exit with code 3), [`EngineError::Io`].
    pub fn start(
        opts: &ServeOptions,
        overrides: Arc<OutputOverrides>,
    ) -> Result<Self, EngineError> {
        let dir = opts.runtime_dir.clone().unwrap_or_else(runtime_dir);
        if opts.bind.port() != 0 && RuntimeFile::taken_by_other(&dir, opts.bind.port()) {
            tracing::warn!(
                port = opts.bind.port(),
                "a live engine's runtime file names this port; the bind will tell"
            );
        }
        let token = lux_api::auth::generate_token()
            .map_err(|e| EngineError::io("generating the owner token", std::io::Error::other(e)))?;
        let tokens_path = opts.tokens.clone().unwrap_or_else(default_tokens_path);
        let store = TokenStore::load(&tokens_path).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "token store ignored; only the owner token is valid");
            TokenStore::default()
        });
        let verifier = store.verifier(&token).map_err(|e| {
            EngineError::io("building the token verifier", std::io::Error::other(e))
        })?;

        let (link, requests, outbound) = EngineLink::new(overrides);
        let config = ServerConfig {
            bind: opts.bind,
            allowed_hosts: opts.allowed_hosts.clone(),
            allowed_origins: opts.allowed_origins.clone(),
            studio: opts.studio.clone(),
            local_pairing: opts.local_pairing,
            session_keep_s: opts.session_keep_s.max(1),
            boot_safe_mode: opts.safe_mode,
            ..ServerConfig::default()
        };
        // Paired devices are added to the token file; local browser sessions stay in memory.
        let registry = TokenRegistry::new(
            verifier,
            Some(Box::new(TokenFileSink::new(tokens_path.clone()))),
        );
        let server = ApiServer::start(
            config,
            Arc::clone(&link) as Arc<dyn lux_api::EngineHandle>,
            Arc::new(registry),
        )?;
        let addr = server.local_addr();
        let file = RuntimeFile::new(addr, &token, opts.project.as_deref());
        let runtime_file = match file.write(&dir) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(dir = %dir.display(), error = %e, "runtime file not written");
                None
            }
        };
        tracing::info!(
            %addr,
            runtime_file = ?runtime_file,
            stored_tokens = store.tokens.len(),
            "API listening"
        );
        if opts.sidecar {
            detach_from_parent();
            let line = SidecarAnnounce::new(addr, runtime_file.as_deref()).line();
            print_stdout(&line);
        }
        if opts.print_token {
            print_stdout(&format!("{token}\n"));
        }
        Ok(Self {
            server: Some(server),
            link,
            control: Some((requests, outbound)),
            runtime_dir: dir,
            runtime_file,
            addr,
            token,
        })
    }

    /// Bound address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Creates a pairing code (01 §15.3) on the running server.
    ///
    /// # Errors
    /// [`PairingError`]; `Rejected` once the server is stopped.
    pub fn start_pairing(
        &self,
        role: lux_api::Role,
        name: &str,
        ttl: std::time::Duration,
    ) -> Result<IssuedCode, PairingError> {
        self.server
            .as_ref()
            .ok_or(PairingError::Rejected)?
            .start_pairing(role, name, ttl)
    }

    /// The local owner token (role `admin`).
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The runtime file, if it was written.
    #[must_use]
    pub fn runtime_file(&self) -> Option<&Path> {
        self.runtime_file.as_deref()
    }

    /// The engine side of the API (publish show facts, readback, doc rev).
    #[must_use]
    pub fn link(&self) -> &Arc<EngineLink> {
        &self.link
    }

    /// Hands the Control ends of the link (C5 receiver, outbound sender) to the Control
    /// service ([`crate::service::ControlService`]); `None` once taken. Afterwards
    /// [`Served::poll`] does nothing.
    pub fn take_control(
        &mut self,
    ) -> Option<(
        Receiver<ControlRequest>,
        tokio::sync::mpsc::Sender<Outbound>,
    )> {
        self.control.take()
    }

    /// Drains C5 while no Control service runs (Control thread): every request is answered
    /// `MethodNotFound`. See the module docs.
    pub fn poll(&mut self) {
        let Some((requests, _)) = &self.control else {
            return;
        };
        while let Ok(req) = requests.try_recv() {
            let method = request_name(&req);
            req.respond(Err(LuxError::MethodNotFound { method }));
        }
    }

    /// Stops the server and deletes the runtime file (clean shutdown).
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop();
        }
        if self.runtime_file.take().is_some()
            && let Err(e) = RuntimeFile::remove(&self.runtime_dir, self.addr.port())
        {
            tracing::warn!(error = %e, "runtime file not removed");
        }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// The variant name of a request body (its `Debug` text up to the first delimiter).
fn request_name(req: &ControlRequest) -> String {
    let text = format!("{:?}", req.body);
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    text.get(..end).unwrap_or_default().to_owned()
}

/// Writes `s` to stdout and flushes (announce lines, tokens, URLs).
pub(crate) fn print_stdout(s: &str) {
    let mut out = std::io::stdout().lock();
    if out
        .write_all(s.as_bytes())
        .and_then(|()| out.flush())
        .is_err()
    {
        tracing::warn!("stdout is closed; announce not delivered");
    }
}

/// Leaves the parent's process group so a terminal / UI crash (SIGHUP, SIGINT to the group)
/// does not reach the engine (01 §1). No-op where unsupported.
fn detach_from_parent() {
    #[cfg(unix)]
    {
        // SAFETY: `setsid` has no memory-safety preconditions; it fails harmlessly when the
        // process already leads a group.
        let r = unsafe { libc::setsid() };
        if r < 0 {
            tracing::debug!(
                error = %std::io::Error::last_os_error(),
                "setsid failed (already a group leader)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn serves_writes_and_removes_the_runtime_file() {
        let dir = tempfile::tempdir().unwrap();
        let opts = ServeOptions {
            runtime_dir: Some(dir.path().join("run")),
            tokens: Some(dir.path().join("tokens.json")),
            project: Some(PathBuf::from("/shows/demo")),
            ..ServeOptions::loopback(0)
        };
        let served = Served::start(&opts, Arc::new(OutputOverrides::new(false))).unwrap();
        let port = served.addr().port();
        assert_ne!(port, 0);
        let path = served.runtime_file().unwrap().to_owned();
        let file = RuntimeFile::read(&path).unwrap();
        assert_eq!(file.port, port);
        assert_eq!(file.token, served.token());
        assert_eq!(file.project.as_deref(), Some("/shows/demo"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        // A second engine on the same port fails to bind (exit code 3).
        let again = ServeOptions {
            bind: served.addr(),
            ..opts.clone()
        };
        let err = Served::start(&again, Arc::new(OutputOverrides::new(false))).unwrap_err();
        assert_eq!(err.exit_code(), crate::engine::exit::BIND_FAILED);
        served.stop();
        assert!(!path.exists(), "runtime file removed on clean shutdown");
    }
}
