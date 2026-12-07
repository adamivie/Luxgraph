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
    /// Output directory for per-frame encoded buffers.
    #[arg(long)]
    pub out: PathBuf,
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
        assert_eq!(
            parse_set("/a=word").unwrap().value,
            serde_json::json!("word")
        );
    }
}
