//! The Control thread entry points of the CLI (M0): `run`, `render-frames` and `validate`.
//!
//! Control loads the project, runs the synchronous full compile, publishes the first epoch,
//! resolves `--set` values to `ControlEvent::SetSlot { source: SourceTag::Script }`, drops
//! retired parts after the epoch ack and logs telemetry every 5 s (see [`crate::engine`]).

use std::sync::Arc;
use std::time::Duration;

use lux_core::SystemClock;

use crate::cli::{CommonArgs, RenderFramesArgs, RunArgs, ValidateArgs};
use crate::engine::{Engine, EngineOptions, Prepared, log_diagnostics, prepare, write_layout};
use crate::offline::Offline;
use crate::params::list_params;
use crate::preview;

pub use crate::engine::EngineError;

/// How long `run` waits for Render to acknowledge the first epoch before warning.
const FIRST_EPOCH_TIMEOUT: Duration = Duration::from_secs(5);

fn options(common: &CommonArgs) -> EngineOptions {
    EngineOptions {
        hz: common.hz,
        bpm: common.bpm,
        play: common.play,
        sets: common.set.clone(),
        threads: common.threads,
        ..EngineOptions::new(&common.project)
    }
}

fn summarize(prepared: &Prepared) {
    let show = prepared.show();
    let (errors, warnings) = prepared.counts();
    tracing::info!(
        project = %prepared.document.project.name,
        epoch = show.epoch.0,
        pixels = show.pixel_count(),
        graphs = show.graphs.len(),
        devices = show.output_plan.devices.len(),
        universes = show.output_plan.stats.universes,
        packets_per_frame = show.output_plan.stats.packets_per_frame,
        params = show.params.len(),
        hz = prepared.render_hz,
        bpm = prepared.bpm,
        errors,
        warnings,
        "show compiled"
    );
}

/// `lux-engine run`: boots all threads and runs until SIGINT/SIGTERM (or `--duration`).
///
/// # Errors
/// [`EngineError`] on fatal startup problems or if Render died.
pub fn run(args: &RunArgs) -> Result<(), EngineError> {
    let mut opts = options(&args.common);
    opts.arm = args.arm;
    let prepared = prepare(&opts)?;
    log_diagnostics(prepared.diagnostics());
    summarize(&prepared);
    if let Some(path) = &args.export_layout {
        write_layout(prepared.show(), path)?;
        tracing::info!(path = %path.display(), "layout_json written");
    }
    let epoch = prepared.show().epoch;
    let drainer = lux_core::rt::log::spawn_drainer(Duration::from_millis(20))
        .map_err(|e| EngineError::io("spawning the rt-log drainer", e))?;

    let clock = Arc::new(SystemClock::new());
    let mut engine = Engine::start(prepared, &opts, clock)?;
    let _signals = crate::signals::install(engine.stop_flag(), Arc::clone(engine.overrides()))
        .map_err(|e| EngineError::io("installing signal handlers", e))?;
    if engine.wait_for_epoch(epoch, FIRST_EPOCH_TIMEOUT) {
        tracing::info!(
            armed = engine.overrides().armed(),
            "running; SIGINT/SIGTERM stops gracefully{}",
            if cfg!(unix) {
                ", SIGUSR1 toggles blackout"
            } else {
                ""
            }
        );
    } else {
        tracing::warn!("render has not acknowledged the first show yet");
    }
    let duration = (args.duration > 0.0 && args.duration.is_finite())
        .then(|| Duration::from_secs_f64(args.duration));
    engine.run_until_stopped(duration);
    tracing::info!("stopping");
    let report = engine.shutdown();
    lux_core::rt::log::drain_to_tracing();
    drainer.stop();
    let report = report?;
    tracing::info!(
        frames = report.totals.frames,
        late = report.totals.late,
        node_faults = report.totals.node_faults,
        packets = report.output.packets,
        errors = report.output.errors,
        rt_violations = report.render_rt_violations + report.output_rt_violations,
        "stopped"
    );
    Ok(())
}

/// `lux-engine render-frames`: offline rendering with a `VirtualClock`. Writes
/// `layout.json`, and per frame a spatial PNG preview and/or the encoded wire bytes
/// (`devices.json` describes the raw layout).
///
/// # Errors
/// [`EngineError`] on load/IO problems.
pub fn render_frames(args: &RenderFramesArgs) -> Result<(), EngineError> {
    let opts = options(&args.common);
    let prepared = prepare(&opts)?;
    log_diagnostics(prepared.diagnostics());
    summarize(&prepared);
    std::fs::create_dir_all(&args.out)
        .map_err(|e| EngineError::io(format!("creating {}", args.out.display()), e))?;
    let show = Arc::clone(prepared.show());
    write_layout(&show, &args.out.join("layout.json"))?;
    if args.format.raw() {
        preview::write_device_index(&args.out.join("devices.json"), &show)?;
    }
    let (mut offline, mut reader) = Offline::new(prepared, opts.threads)?;
    let arena = show.output_plan.arena_bytes as usize;
    for _ in 0..args.frames {
        let k = offline.step();
        if args.format.png()
            && let Some(master) = offline.master()
        {
            preview::write_png(
                &args.out.join(format!("frame_{:06}.png", k.0)),
                &show.layout,
                &master,
                args.size,
            )?;
        }
        if args.format.raw() {
            let fo = reader.latest();
            let bytes = fo.encoded.arena.get(..arena).unwrap_or(&[]);
            preview::write_raw(&args.out.join(format!("frame_{:06}.bin", k.0)), bytes)?;
        }
    }
    lux_core::rt::log::drain_to_tracing();
    tracing::info!(
        frames = args.frames,
        out = %args.out.display(),
        node_faults = offline.node_faults(),
        "frames written"
    );
    Ok(())
}

/// `lux-engine validate`: loads and compiles, prints every diagnostic to stdout (and the
/// parameter list on request), and fails if there are errors (or warnings with `--strict`).
///
/// # Errors
/// [`EngineError::Invalid`] when the project does not validate; load errors as usual.
pub fn validate(args: &ValidateArgs) -> Result<(), EngineError> {
    let opts = EngineOptions {
        hz: args.hz,
        ..EngineOptions::new(&args.project)
    };
    let prepared = prepare(&opts)?;
    let show = prepared.show();
    for d in prepared.diagnostics() {
        let target = d
            .target
            .as_deref()
            .map(|t| format!(" [{t}]"))
            .unwrap_or_default();
        println!("{:?} {}{}: {}", d.severity, d.code, target, d.message);
    }
    if args.list_params {
        for line in list_params(show) {
            println!("{line}");
        }
    }
    if let Some(path) = &args.export_layout {
        write_layout(show, path)?;
    }
    let (errors, warnings) = prepared.counts();
    println!(
        "{}: {} pixels, {} graph(s), {} device(s), {} universe(s), {} param(s) at {} Hz; {} error(s), {} warning(s)",
        prepared.document.project.name,
        show.pixel_count(),
        show.graphs.len(),
        show.output_plan.devices.len(),
        show.output_plan.stats.universes,
        show.params.len(),
        prepared.render_hz,
        errors,
        warnings
    );
    if errors > 0 || (args.strict && warnings > 0) {
        return Err(EngineError::Invalid { errors, warnings });
    }
    Ok(())
}
