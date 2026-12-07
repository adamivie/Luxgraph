//! Command line (01 §20, M0 subset).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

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
