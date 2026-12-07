//! Command line (01 §18.3): `run`, `render-frames`, `validate`, `check`, `ctl`, `doctor`,
//! `token` and `project {check|fmt}`.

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
    /// Check RT privileges, timer jitter, network buffers, state and running engines.
    Doctor(DoctorArgs),
    /// Manage the API token file (offline).
    Token(TokenArgs),
    /// Project file tools.
    Project(ProjectArgs),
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
}

impl RunArgs {
    /// True when the API server is requested (`--serve`, `--port`, `--sidecar`,
    /// `--print-token`).
    #[must_use]
    pub fn serves(&self) -> bool {
        self.serve.is_some() || self.port.is_some() || self.sidecar || self.print_token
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
}
