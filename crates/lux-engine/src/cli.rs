//! Command line (01 §18.3): `studio`, `run`, `render-frames`, `validate`, `check`, `ctl`,
//! `pair`, `doctor`, `token`, `project {check|fmt}` and `bench`.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::engine::GpuMode;

/// `lux-engine` command line.
#[derive(Debug, Parser)]
#[command(name = "lux-engine", version, about = "LuxGraph lighting engine")]
pub struct Cli {
    /// Log filter (tracing `EnvFilter` syntax), e.g. `info,lux_output=debug`.
    #[arg(long, global = true, default_value = "info", env = "LUX_LOG")]
    pub log: String,
    /// Subcommand.
    #[command(subcommand)]
    pub command: Command,
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the engine and serve the Studio web app on one port, then open it in a browser:
    /// `lux-engine studio --open`.
    Studio(StudioArgs),
    /// Load a project and run it live.
    Run(RunArgs),
    /// Render frames offline with a virtual clock (no network).
    RenderFrames(RenderFramesArgs),
    /// Load and compile a project, print its diagnostics, and exit (status 1 on errors).
    Validate(ValidateArgs),
    /// Load, migrate (dry), validate and compile a project; print diagnostics (exit 0/1, 5 if
    /// it cannot be loaded).
    Check(CheckArgs),
    /// One JSON-RPC call to a running engine, e.g. `ctl output.blackout '{"on":true}'`.
    Ctl(CtlArgs),
    /// Create a pairing code on a running engine for a new device (tablet, LAN browser).
    Pair(PairArgs),
    /// Check RT privileges, timer jitter, network buffers, state and running engines.
    Doctor(DoctorArgs),
    /// Manage the API token file (offline).
    Token(TokenArgs),
    /// Project file tools.
    Project(ProjectArgs),
    /// Load and compile a project and write every pixel with its position and address as CSV
    /// (03 §20 `csv_points`): `lux-engine export-points show -o points.csv`.
    ExportPoints(ExportPointsArgs),
    /// Measure sustained real-time rendering on the live engine (docs/dev/PERF.md): projects
    /// and generated show-scale rigs at 60 Hz, adapter info, frame-time distributions, missed
    /// deadlines and held GPU frames, judged per adapter class (exit 1 when a budget is
    /// missed): `lux-engine bench --project examples/first-light --rig 1000000`.
    Bench(BenchArgs),
}

/// `bench` options.
#[derive(Debug, Args)]
pub struct BenchArgs {
    /// A project to run (repeatable).
    #[arg(long, value_name = "DIR")]
    pub project: Vec<PathBuf>,
    /// A generated show-scale rig of this many pixels (repeatable), e.g. `--rig 100000 --rig
    /// 1000000`: `--rig-content`'s graphs and mixer on matrices and rooflines, all patched.
    #[arg(long, value_name = "PIXELS", value_parser = clap::value_parser!(u32).range(1..=4_000_000))]
    pub rig: Vec<u32>,
    /// Project whose content (graphs, mixer, shaders) the rigs play.
    #[arg(long, value_name = "DIR", default_value = "examples/neon-garden")]
    pub rig_content: PathBuf,
    /// Measured seconds per scenario (after the warm-up).
    #[arg(long, default_value_t = 20.0)]
    pub seconds: f64,
    /// Warm-up seconds per scenario (reported, not judged).
    #[arg(long, default_value_t = 3.0)]
    pub warmup: f64,
    /// Render rate in Hz.
    #[arg(long, default_value_t = 60.0)]
    pub hz: f32,
    /// Render backend (default `require`: fail without a GPU).
    #[arg(long, value_enum, default_value_t = GpuMode::Require)]
    pub gpu: GpuMode,
    /// Fail unless every scenario ran on an adapter of one of these classes (repeatable):
    /// `hardware`, `virtual`, `software`, `cpu-backend`.
    #[arg(long, value_enum)]
    pub require_adapter: Vec<crate::bench::AdapterClass>,
    /// Measure without per-node CPU timing and GPU timestamp queries (no GPU frame times).
    #[arg(long)]
    pub no_node_timing: bool,
    /// Arm output (DDP to loopback for rigs); by default every frame is encoded but not sent.
    #[arg(long)]
    pub arm: bool,
    /// Render pool worker threads (0 = available parallelism − 2, at least 1).
    #[arg(long, default_value_t = 0)]
    pub threads: usize,
    /// Write the JSON report here.
    #[arg(long, value_name = "FILE")]
    pub json: Option<PathBuf>,
    /// Write the Markdown summary here (it is also printed on stdout).
    #[arg(long, value_name = "FILE")]
    pub markdown: Option<PathBuf>,
    /// Keep the generated rig projects (their paths are logged).
    #[arg(long)]
    pub keep_rigs: bool,
    /// Instead of scenarios, profile the GPU adapter: fixed cost per dispatch, per compute
    /// pass and per submit, and effective copy / kernel bandwidth (diagnostic, never fails on
    /// the numbers; `--json` / `--markdown` take its report).
    #[arg(long, conflicts_with_all = ["project", "rig", "serve"])]
    pub adapter_profile: bool,
    /// Serve the engine (API and Studio build, loopback) while the one scenario runs, and
    /// measure it with the Studio's 3D preview attached, as the app runs (docs/dev/PERF.md
    /// §4). Prints `LUX-BENCH {json}` lines on stdout: `serving` (URL and a viewer token),
    /// `measuring` (the window starts), `done`. The warm-up starts once a client streams the
    /// master `pixels` tap.
    #[arg(long)]
    pub serve: bool,
    /// `--serve`: loopback port (0 = any free port).
    #[arg(long, default_value_t = 0, requires = "serve")]
    pub port: u16,
    /// `--serve`: the Studio build to serve (default: found like `lux-engine studio` does).
    #[arg(long, value_name = "DIR", requires = "serve")]
    pub studio_dir: Option<PathBuf>,
    /// `--serve`: seconds to wait for the preview stream before the scenario fails.
    #[arg(long, default_value_t = 180.0, requires = "serve")]
    pub viewer_timeout: f64,
}

/// `export-points` options.
#[derive(Debug, Args)]
pub struct ExportPointsArgs {
    /// Project directory or `.lux` file.
    pub project: PathBuf,
    /// Output file (default: standard output).
    #[arg(short, long)]
    pub out: Option<PathBuf>,
    /// Render rate in Hz used for the compile (overrides `project.json`).
    #[arg(long)]
    pub hz: Option<f32>,
}

/// `check` options.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Project directory or `.lux` file.
    pub project: PathBuf,
    /// Render rate in Hz used for the compile (overrides `project.json`).
    #[arg(long)]
    pub hz: Option<f32>,
    /// Treat warnings as errors.
    #[arg(long)]
    pub strict: bool,
    /// Print the report as JSON.
    #[arg(long)]
    pub json: bool,
}

/// `ctl` options.
#[derive(Debug, Args)]
pub struct CtlArgs {
    /// JSON-RPC method, e.g. `sys.status`.
    pub method: String,
    /// Params as a JSON object (default `{}`).
    pub params: Option<String>,
    /// Engine endpoint, `ws://host:port/ws` (default: the running engine's runtime file).
    #[arg(long)]
    pub url: Option<String>,
    /// Loopback port of the engine.
    #[arg(long)]
    pub port: Option<u16>,
    /// Bearer token (default: `LUX_TOKEN`, then the runtime file's owner token).
    #[arg(long, env = "LUX_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// Timeout in seconds.
    #[arg(long, default_value_t = 10.0)]
    pub timeout: f64,
}

/// `pair` options.
#[derive(Debug, Args)]
pub struct PairArgs {
    /// Role of the device's token: admin, editor, operator or viewer.
    #[arg(long, default_value = "operator", value_parser = parse_pair_role)]
    pub role: lux_api::Role,
    /// Name stored with the device's token (default: the name the device sends).
    #[arg(long, default_value = "")]
    pub name: String,
    /// Code lifetime in seconds (10 … 3600).
    #[arg(long, default_value_t = 120)]
    pub ttl: u32,
    /// Engine endpoint, `ws://host:port/ws` (default: the running engine's runtime file).
    #[arg(long)]
    pub url: Option<String>,
    /// Loopback port of the engine.
    #[arg(long)]
    pub port: Option<u16>,
    /// Admin token (default: `LUX_TOKEN`, then the runtime file's owner token).
    #[arg(long, env = "LUX_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
}

fn parse_pair_role(s: &str) -> Result<lux_api::Role, String> {
    match lux_api::Role::from_name(s) {
        Some(
            r @ (lux_api::Role::Admin
            | lux_api::Role::Editor
            | lux_api::Role::Operator
            | lux_api::Role::Viewer),
        ) => Ok(r),
        _ => Err(format!(
            "unknown role {s:?} (expected admin, editor, operator or viewer)"
        )),
    }
}

/// Network access and web UI options shared by `run` and `studio` (01 §15.1, §11).
#[derive(Clone, Debug, Default, Args)]
pub struct WebArgs {
    /// Also accept this `Host` header name (DNS-rebinding protection; loopback and the bind
    /// address are always accepted), e.g. `--allow-host lux.local`. Repeatable.
    #[arg(long = "allow-host", value_name = "HOST", value_parser = parse_allow_host)]
    pub allow_host: Vec<String>,
    /// Also accept browser pages from this origin (`scheme://host[:port]`, `:*` = any port),
    /// e.g. `--allow-origin https://foh.example:8443`. The engine's own origin is always
    /// accepted. Repeatable.
    #[arg(long = "allow-origin", value_name = "ORIGIN", value_parser = parse_allow_origin)]
    pub allow_origin: Vec<String>,
    /// Serve the Studio web build from this directory (`apps/studio/dist`).
    #[arg(long, value_name = "DIR")]
    pub studio_dir: Option<PathBuf>,
    /// Never grant local browser sessions without a pairing code (01 §15.3).
    #[arg(long)]
    pub no_local_pairing: bool,
    /// How long a dropped WebSocket session can be resumed, in seconds (01 §10.9: 60).
    /// A test hook: end-to-end tests shorten it to prove the expiry path in seconds.
    #[arg(
        long,
        value_name = "SECONDS",
        env = "LUX_SESSION_KEEP_S",
        hide = true,
        default_value_t = lux_api::server::DEFAULT_SESSION_KEEP_S,
        value_parser = clap::value_parser!(u32).range(1..=3600)
    )]
    pub session_keep_s: u32,
}

/// Validates `--allow-host`: a host name or IP literal, no scheme, port or path.
///
/// # Errors
/// A message naming the problem.
pub fn parse_allow_host(s: &str) -> Result<String, String> {
    let h = s.trim();
    let ip = h
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(h);
    if ip.parse::<std::net::IpAddr>().is_ok() {
        return Ok(ip.to_owned());
    }
    let valid = !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if valid {
        Ok(h.to_ascii_lowercase())
    } else {
        Err(format!(
            "{s:?} is not a host name (give the name only, e.g. lux.local, without scheme or port)"
        ))
    }
}

/// Validates `--allow-origin`: `http(s)://host[:port|:*]`, no path.
///
/// # Errors
/// A message naming the problem.
pub fn parse_allow_origin(s: &str) -> Result<String, String> {
    let o = s.trim().trim_end_matches('/');
    let bad =
        || format!("{s:?} is not an origin (expected http(s)://host[:port], `:*` for any port)");
    let rest = o
        .strip_prefix("http://")
        .or_else(|| o.strip_prefix("https://"))
        .ok_or_else(bad)?;
    if rest.contains(['/', '?', '#', '@']) || rest.is_empty() {
        return Err(bad());
    }
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (h, tail) = v6.split_once(']').ok_or_else(bad)?;
        (format!("[{h}]"), tail.strip_prefix(':'))
    } else {
        match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_owned(), Some(p)),
            None => (rest.to_owned(), None),
        }
    };
    let host_ok = host.starts_with('[') || parse_allow_host(&host).is_ok();
    let port_ok = port.is_none_or(|p| p == "*" || p.parse::<u16>().is_ok_and(|n| n > 0));
    if host_ok && port_ok {
        Ok(o.to_ascii_lowercase())
    } else {
        Err(bad())
    }
}

/// `studio` options.
#[derive(Debug, Args)]
pub struct StudioArgs {
    /// Project directory or `.lux` file; created as a new blank project if it does not exist.
    /// Default: `<data_dir>/projects/first-light`, seeded from the bundled example.
    #[arg(long)]
    pub project: Option<PathBuf>,
    /// Loopback port (0 = any free port).
    #[arg(long, default_value_t = lux_api::server::DEFAULT_PORT)]
    pub port: u16,
    /// Serve on this address instead of loopback (e.g. `0.0.0.0:7700` for tablets on the
    /// LAN; they pair with `lux-engine pair`).
    #[arg(long, value_name = "ADDR:PORT")]
    pub bind: Option<SocketAddr>,
    /// Open the Studio in the default browser.
    #[arg(long)]
    pub open: bool,
    /// Network access and web UI options.
    #[command(flatten)]
    pub web: WebArgs,
    /// Arm output at start.
    #[arg(long)]
    pub arm: bool,
    /// Start the transport playing.
    #[arg(long)]
    pub play: bool,
    /// Render rate in Hz (overrides `project.json`).
    #[arg(long)]
    pub hz: Option<f32>,
    /// Transport tempo (overrides `project.json`).
    #[arg(long)]
    pub bpm: Option<f64>,
    /// Boot in safe mode (outputs disarmed; show loaded).
    #[arg(long)]
    pub safe_mode: bool,
    /// Take over a project lock held by another engine.
    #[arg(long)]
    pub force_unlock: bool,
    /// Render pool worker threads (0 = available parallelism − 2, at least 1).
    #[arg(long, default_value_t = 0)]
    pub threads: usize,
    /// Render backend: `auto` (default: GPU when an adapter initialises, else CPU), `off`
    /// (CPU only) or `require` (fail without a GPU), as for `run`.
    #[arg(long, value_enum)]
    pub gpu: Option<GpuMode>,
    /// Desktop shell mode (07 §2.2): as `run --sidecar` (runtime file, one JSON line on
    /// stdout, own process group) with the project resolved as above, and without serving
    /// or announcing the web app (the shell bundles the Studio). `--studio-dir` still serves
    /// one.
    #[arg(long)]
    pub sidecar: bool,
}

/// What `run` does once the engine serves (set by `studio`, not a command-line flag).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// Print the Studio URL (and a pairing link where local sessions are unavailable).
    pub announce: bool,
    /// Open the URL in the default browser.
    pub open: bool,
    /// The Studio build must be found (error otherwise).
    pub require_studio: bool,
}

impl StudioArgs {
    /// The equivalent `run` options for `project` (resolved by the caller).
    #[must_use]
    pub fn to_run(&self, project: PathBuf) -> RunArgs {
        RunArgs {
            common: CommonArgs {
                project,
                hz: self.hz,
                set: Vec::new(),
                bpm: self.bpm,
                play: self.play,
                threads: self.threads,
                gpu: self.gpu,
            },
            arm: self.arm,
            export_layout: None,
            duration: 0.0,
            serve: self.bind,
            port: if self.bind.is_some() {
                None
            } else {
                Some(self.port)
            },
            sidecar: self.sidecar,
            print_token: false,
            safe_mode: self.safe_mode,
            force_unlock: self.force_unlock,
            stall_policy: StallPolicyArg::Hold,
            stall_after_ms: 500,
            stall_fade_ms: 2000,
            web: self.web.clone(),
            web_ui: !self.sidecar,
            launch: Launch {
                announce: !self.sidecar,
                open: self.open && !self.sidecar,
                require_studio: !self.sidecar,
            },
        }
    }
}

/// `doctor` options.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Print the report as JSON.
    #[arg(long)]
    pub json: bool,
    /// Sleep-jitter sample length in milliseconds (0 skips it).
    #[arg(long, default_value_t = 1000)]
    pub jitter_ms: u64,
}

/// `token` options.
#[derive(Debug, Args)]
pub struct TokenArgs {
    /// Token file (default `<config_dir>/tokens.json`).
    #[arg(long, global = true)]
    pub file: Option<PathBuf>,
    /// Action.
    #[command(subcommand)]
    pub action: TokenAction,
}

/// `token` actions.
#[derive(Debug, Subcommand)]
pub enum TokenAction {
    /// List tokens (names and roles; secrets are never stored).
    List,
    /// Create a token and print it once.
    Create {
        /// Display name, e.g. "iPad FOH".
        name: String,
        /// Role: admin, editor, operator, viewer, agent or copilot.
        #[arg(long, default_value = "operator")]
        role: String,
        /// Expire after this many days.
        #[arg(long)]
        expires_days: Option<u32>,
    },
    /// Revoke a token by name.
    Revoke {
        /// Name.
        name: String,
    },
}

/// `project` options.
#[derive(Debug, Args)]
pub struct ProjectArgs {
    /// Action.
    #[command(subcommand)]
    pub action: ProjectAction,
}

/// `project` actions.
#[derive(Debug, Subcommand)]
pub enum ProjectAction {
    /// Validate a project read-only: diagnostics, non-canonical files, pending migrations.
    Check {
        /// Project directory or `.lux` file.
        project: PathBuf,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rewrite a project in canonical form (applies repairs and migrations).
    Fmt {
        /// Project directory or `.lux` file.
        project: PathBuf,
    },
}

/// Render stall policies (`--stall-policy`, 01 §16.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum StallPolicyArg {
    /// Keep sending the last frame.
    Hold,
    /// Hold, then fade to black.
    FadeToBlack,
    /// Send black immediately.
    Blackout,
}

/// `validate` options.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// Project directory.
    #[arg(long)]
    pub project: PathBuf,
    /// Render rate in Hz used for the compile (overrides `project.json`).
    #[arg(long)]
    pub hz: Option<f32>,
    /// Print every live parameter path (usable with `--set`).
    #[arg(long)]
    pub list_params: bool,
    /// Write the receiver `layout_json` (for `lux-recv --layout`) to this file.
    #[arg(long, value_name = "FILE")]
    pub export_layout: Option<PathBuf>,
    /// Treat warnings as errors.
    #[arg(long)]
    pub strict: bool,
}

/// Output files written by `render-frames`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum FrameFormat {
    /// Spatial PNG preview of the master frame (`frame_NNNNNN.png`).
    Png,
    /// Encoded wire bytes of every device (`frame_NNNNNN.bin`, layout in `devices.json`).
    Raw,
    /// Both.
    Both,
}

impl FrameFormat {
    /// True if PNGs are written.
    #[must_use]
    pub fn png(self) -> bool {
        matches!(self, Self::Png | Self::Both)
    }

    /// True if raw wire bytes are written.
    #[must_use]
    pub fn raw(self) -> bool {
        matches!(self, Self::Raw | Self::Both)
    }
}

/// Options shared by `run` and `render-frames`.
#[derive(Debug, Args)]
pub struct CommonArgs {
    /// Project directory.
    #[arg(long)]
    pub project: PathBuf,
    /// Render rate in Hz (overrides `project.json`).
    #[arg(long)]
    pub hz: Option<f32>,
    /// Set a live parameter at boot, `PATH=VALUE` (JSON value); repeatable.
    #[arg(long = "set", value_name = "PATH=VALUE", value_parser = parse_set)]
    pub set: Vec<SetArg>,
    /// Transport tempo (overrides `project.json`).
    #[arg(long)]
    pub bpm: Option<f64>,
    /// Start the transport playing.
    #[arg(long)]
    pub play: bool,
    /// Render pool worker threads (0 = available parallelism − 2, at least 1).
    #[arg(long, default_value_t = 0)]
    pub threads: usize,
    /// Render backend: `auto` (GPU when an adapter initialises, else CPU), `off` (CPU only)
    /// or `require` (fail without a GPU). Default: `auto` for `run`, `off` for
    /// `render-frames` (the CPU backend is the bit-exact reference). `LUX_GPU=0` disables the
    /// GPU; `LUX_GPU_BACKENDS` (e.g. `vulkan,gl`) restricts the wgpu backends.
    #[arg(long, value_enum)]
    pub gpu: Option<GpuMode>,
}

/// `run` options.
#[derive(Debug, Args)]
pub struct RunArgs {
    /// Common options.
    #[command(flatten)]
    pub common: CommonArgs,
    /// Arm output at start (otherwise nothing is sent until armed).
    #[arg(long)]
    pub arm: bool,
    /// Write the receiver `layout_json` (for `lux-recv --layout`) to this file at start.
    #[arg(long, value_name = "FILE")]
    pub export_layout: Option<PathBuf>,
    /// Stop by itself after this many seconds (0 = run until SIGINT/SIGTERM).
    #[arg(long, default_value_t = 0.0)]
    pub duration: f64,
    /// Serve the API on this address (e.g. `127.0.0.1:7700`, `0.0.0.0:7700`).
    #[arg(long, value_name = "ADDR:PORT")]
    pub serve: Option<SocketAddr>,
    /// Serve the API on loopback at this port (0 = ephemeral, written to the runtime file).
    #[arg(long, conflicts_with = "serve")]
    pub port: Option<u16>,
    /// Desktop mode: serve, write the runtime file, detach from the parent's process group
    /// and report the port on stdout as one JSON line.
    #[arg(long)]
    pub sidecar: bool,
    /// Print the local owner token on stdout (implies serving).
    #[arg(long)]
    pub print_token: bool,
    /// Boot in safe mode (outputs disarmed; show loaded).
    #[arg(long)]
    pub safe_mode: bool,
    /// Take over a project lock held by another engine.
    #[arg(long)]
    pub force_unlock: bool,
    /// What Output sends while Render is stalled.
    #[arg(long, value_enum, default_value_t = StallPolicyArg::Hold)]
    pub stall_policy: StallPolicyArg,
    /// `fade-to-black`: hold this long before fading, ms.
    #[arg(long, default_value_t = 500)]
    pub stall_after_ms: u32,
    /// `fade-to-black`: fade duration, ms.
    #[arg(long, default_value_t = 2000)]
    pub stall_fade_ms: u32,
    /// Network access and web UI options.
    #[command(flatten)]
    pub web: WebArgs,
    /// Serve the Studio web app at `/` (found like `lux-engine studio` does; implies
    /// serving).
    #[arg(long)]
    pub web_ui: bool,
    /// Set by `studio`.
    #[arg(skip)]
    pub launch: Launch,
}

impl RunArgs {
    /// True when the API server is requested (`--serve`, `--port`, `--sidecar`,
    /// `--print-token`, `--web-ui`, `--studio-dir`).
    #[must_use]
    pub fn serves(&self) -> bool {
        self.serve.is_some()
            || self.port.is_some()
            || self.sidecar
            || self.print_token
            || self.web_ui
            || self.web.studio_dir.is_some()
    }
}

/// `render-frames` options.
#[derive(Debug, Args)]
pub struct RenderFramesArgs {
    /// Common options.
    #[command(flatten)]
    pub common: CommonArgs,
    /// Number of frames.
    #[arg(long, default_value_t = 1)]
    pub frames: u64,
    /// Output directory (created if missing). Also receives `layout.json`.
    #[arg(long)]
    pub out: PathBuf,
    /// Files written per frame.
    #[arg(long, value_enum, default_value_t = FrameFormat::Both)]
    pub format: FrameFormat,
    /// PNG size in pixels (square).
    #[arg(long, default_value_t = 512)]
    pub size: u32,
}

/// A parsed `--set PATH=VALUE`.
#[derive(Clone, Debug, PartialEq)]
pub struct SetArg {
    /// Parameter path text (validated by Control against the `ParamTable`).
    pub path: String,
    /// JSON value; bare words that are not JSON are taken as strings.
    pub value: serde_json::Value,
}

/// Parses `PATH=VALUE`.
///
/// # Errors
/// A message if `=` is missing or the path is empty.
pub fn parse_set(s: &str) -> Result<SetArg, String> {
    let (path, value) = s
        .split_once('=')
        .ok_or_else(|| format!("expected PATH=VALUE, got {s:?}"))?;
    if path.is_empty() {
        return Err("empty parameter path".to_owned());
    }
    let value =
        serde_json::from_str(value).unwrap_or_else(|_| serde_json::Value::String(value.to_owned()));
    Ok(SetArg {
        path: path.to_owned(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_run() {
        let cli = Cli::try_parse_from([
            "lux-engine",
            "run",
            "--project",
            "demo",
            "--hz",
            "40",
            "--arm",
            "--play",
            "--set",
            "/master/intensity=0.5",
            "--set",
            "/x/blend=\"Add\"",
        ])
        .unwrap();
        let Command::Run(r) = cli.command else {
            panic!("run")
        };
        assert!(r.arm && r.common.play);
        assert_eq!(r.common.hz, Some(40.0));
        assert_eq!(r.common.set[0].value, serde_json::json!(0.5));
        assert_eq!(r.common.set[1].value, serde_json::json!("Add"));
        assert!(parse_set("noequals").is_err());
        assert!(parse_set("=1").is_err());
        assert_eq!(
            parse_set("/a=word").unwrap().value,
            serde_json::json!("word")
        );
    }

    #[test]
    fn parses_run_m1_flags() {
        let cli = Cli::try_parse_from([
            "lux-engine",
            "run",
            "--project",
            "p",
            "--port",
            "0",
            "--sidecar",
            "--print-token",
            "--safe-mode",
            "--force-unlock",
            "--stall-policy",
            "fade-to-black",
            "--stall-after-ms",
            "100",
        ])
        .unwrap();
        let Command::Run(r) = cli.command else {
            panic!("run")
        };
        assert_eq!(r.port, Some(0));
        assert!(r.sidecar && r.print_token && r.safe_mode && r.force_unlock && r.serves());
        assert_eq!(r.stall_policy, StallPolicyArg::FadeToBlack);
        assert_eq!((r.stall_after_ms, r.stall_fade_ms), (100, 2000));
        assert!(
            Cli::try_parse_from([
                "lux-engine",
                "run",
                "--project",
                "p",
                "--port",
                "1",
                "--serve",
                "127.0.0.1:2"
            ])
            .is_err(),
            "--serve and --port conflict"
        );
        let plain = Cli::try_parse_from(["lux-engine", "run", "--project", "p"]).unwrap();
        let Command::Run(r) = plain.command else {
            panic!("run")
        };
        assert!(!r.serves());
    }

    #[test]
    fn parses_tool_subcommands() {
        let parse = |args: &[&str]| {
            let mut v = vec!["lux-engine"];
            v.extend_from_slice(args);
            Cli::try_parse_from(v).unwrap().command
        };
        assert!(matches!(parse(&["check", "show"]), Command::Check(ref c) if !c.json));
        assert!(matches!(
            parse(&["export-points", "show", "-o", "p.csv"]),
            Command::ExportPoints(ref e) if e.out.as_deref() == Some(std::path::Path::new("p.csv"))
        ));
        match parse(&["ctl", "output.blackout", r#"{"on":true}"#, "--port", "7701"]) {
            Command::Ctl(c) => {
                assert_eq!(c.method, "output.blackout");
                assert_eq!(c.params.as_deref(), Some(r#"{"on":true}"#));
                assert_eq!(c.port, Some(7701));
            }
            other => panic!("{other:?}"),
        }
        assert!(
            matches!(parse(&["doctor", "--jitter-ms", "0"]), Command::Doctor(ref d) if d.jitter_ms == 0)
        );
        match parse(&[
            "token", "create", "iPad", "--role", "viewer", "--file", "/t.json",
        ]) {
            Command::Token(t) => {
                assert_eq!(t.file.as_deref(), Some(std::path::Path::new("/t.json")));
                assert!(
                    matches!(t.action, TokenAction::Create { ref role, .. } if role == "viewer")
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(parse(&["token", "list"]), Command::Token(_)));
        assert!(matches!(
            parse(&["project", "fmt", "show"]),
            Command::Project(ProjectArgs {
                action: ProjectAction::Fmt { .. }
            })
        ));
        assert!(matches!(
            parse(&["project", "check", "show", "--json"]),
            Command::Project(ProjectArgs {
                action: ProjectAction::Check { json: true, .. }
            })
        ));
    }

    #[test]
    fn parses_render_frames_and_validate() {
        let cli = Cli::try_parse_from([
            "lux-engine",
            "render-frames",
            "--project",
            "p",
            "--frames",
            "5",
            "--out",
            "o",
            "--format",
            "raw",
        ])
        .unwrap();
        let Command::RenderFrames(r) = cli.command else {
            panic!("render-frames")
        };
        assert_eq!(r.frames, 5);
        assert!(r.format.raw() && !r.format.png());
        let cli =
            Cli::try_parse_from(["lux-engine", "validate", "--project", "p", "--list-params"])
                .unwrap();
        assert!(matches!(cli.command, Command::Validate(ref v) if v.list_params));
    }

    #[test]
    fn parses_studio() {
        let cli = Cli::try_parse_from(["lux-engine", "studio"]).unwrap();
        let Command::Studio(a) = cli.command else {
            panic!("studio")
        };
        assert!(a.project.is_none() && !a.open && !a.arm);
        assert_eq!(a.port, lux_api::server::DEFAULT_PORT);
        let run = a.to_run(PathBuf::from("p"));
        assert!(run.serves() && run.web_ui);
        assert_eq!(run.port, Some(lux_api::server::DEFAULT_PORT));
        assert!(run.launch.announce && run.launch.require_studio && !run.launch.open);
        assert!(!run.sidecar);

        // Desktop shell mode: default project, runtime file and announce line, no web app.
        let cli =
            Cli::try_parse_from(["lux-engine", "studio", "--sidecar", "--port", "0"]).unwrap();
        let Command::Studio(a) = cli.command else {
            panic!("studio")
        };
        assert!(a.sidecar && a.project.is_none());
        let run = a.to_run(PathBuf::from("p"));
        assert!(run.sidecar && run.serves() && !run.web_ui);
        assert_eq!(run.port, Some(0));
        assert_eq!(run.launch, Launch::default());

        let cli = Cli::try_parse_from([
            "lux-engine",
            "studio",
            "--project",
            "show",
            "--port",
            "0",
            "--open",
            "--allow-host",
            "Lux.Local",
            "--allow-origin",
            "https://foh.example:8443/",
            "--allow-origin",
            "http://[::1]:*",
            "--studio-dir",
            "dist",
            "--no-local-pairing",
        ])
        .unwrap();
        let Command::Studio(a) = cli.command else {
            panic!("studio")
        };
        assert_eq!(a.project.as_deref(), Some(std::path::Path::new("show")));
        assert_eq!(a.port, 0);
        assert!(a.open && a.web.no_local_pairing);
        assert_eq!(a.web.allow_host, ["lux.local"]);
        assert_eq!(
            a.web.allow_origin,
            ["https://foh.example:8443", "http://[::1]:*"]
        );
        assert_eq!(
            a.web.studio_dir.as_deref(),
            Some(std::path::Path::new("dist"))
        );
        let run = a.to_run(PathBuf::from("show"));
        assert_eq!(run.port, Some(0));
        assert!(run.launch.open);

        // --bind replaces --port.
        let cli = Cli::try_parse_from(["lux-engine", "studio", "--bind", "0.0.0.0:7800"]).unwrap();
        let Command::Studio(a) = cli.command else {
            panic!("studio")
        };
        let run = a.to_run(PathBuf::from("p"));
        assert_eq!(run.serve, Some("0.0.0.0:7800".parse().unwrap()));
        assert_eq!(run.port, None);
    }

    #[test]
    fn run_keeps_its_flags_and_gains_the_web_ones() {
        let cli = Cli::try_parse_from(["lux-engine", "run", "--project", "p"]).unwrap();
        let Command::Run(r) = cli.command else {
            panic!("run")
        };
        assert!(!r.serves() && !r.web_ui && !r.launch.announce);
        let cli = Cli::try_parse_from([
            "lux-engine",
            "run",
            "--project",
            "p",
            "--web-ui",
            "--allow-host",
            "10.0.0.5",
        ])
        .unwrap();
        let Command::Run(r) = cli.command else {
            panic!("run")
        };
        assert!(r.serves() && r.web_ui);
        assert_eq!(r.web.allow_host, ["10.0.0.5"]);
    }

    #[test]
    fn host_and_origin_flags_are_validated() {
        for bad in [
            "http://lux.local",
            "lux.local:7700",
            "lux local",
            "-x.lan",
            "",
        ] {
            assert!(parse_allow_host(bad).is_err(), "{bad:?}");
        }
        assert_eq!(parse_allow_host("[::1]").unwrap(), "::1");
        assert_eq!(parse_allow_host("192.168.1.20").unwrap(), "192.168.1.20");
        for bad in [
            "lux.local",
            "ftp://lux.local",
            "http://lux.local/studio",
            "http://user@lux.local",
            "http://lux.local:0",
            "http://lux.local:99999",
            "http://",
        ] {
            assert!(parse_allow_origin(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_allow_origin("http://Lux.Local:*").unwrap(),
            "http://lux.local:*"
        );
        assert!(Cli::try_parse_from(["lux-engine", "studio", "--allow-origin", "nope"]).is_err());
    }

    #[test]
    fn parses_pair() {
        let cli = Cli::try_parse_from(["lux-engine", "pair"]).unwrap();
        let Command::Pair(p) = cli.command else {
            panic!("pair")
        };
        assert_eq!(p.role, lux_api::Role::Operator);
        assert_eq!(p.ttl, 120);
        let cli = Cli::try_parse_from([
            "lux-engine",
            "pair",
            "--role",
            "viewer",
            "--name",
            "FOH iPad",
            "--ttl",
            "600",
            "--port",
            "7701",
        ])
        .unwrap();
        let Command::Pair(p) = cli.command else {
            panic!("pair")
        };
        assert_eq!(p.role, lux_api::Role::Viewer);
        assert_eq!(
            (p.name.as_str(), p.ttl, p.port),
            ("FOH iPad", 600, Some(7701))
        );
        assert!(Cli::try_parse_from(["lux-engine", "pair", "--role", "root"]).is_err());
    }
}
