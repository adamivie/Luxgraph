//! The Control thread entry points of the CLI: `run`, `render-frames`, `validate`, `check`,
//! `ctl`, `doctor`, `token` and `project {check|fmt}`.
//!
//! `run` takes the project lock (through the project service when serving, see
//! [`crate::backend`]), consults the boot journal (crash loop → safe mode, 01 §16.5),
//! loads the project, runs the synchronous full compile, publishes the first epoch, resolves
//! `--set` values to `ControlEvent::SetSlot { source: SourceTag::Script }`, optionally serves
//! the API (runtime discovery file, `--sidecar`), drops retired parts after the epoch ack and
//! logs telemetry every 5 s (see [`crate::engine`]). When the engine asks for a restart
//! (Render unstable, Output hung) the boot is recorded unclean and the engine is started
//! again in-process — in safe mode when requested.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lux_api::SafeModeReason;
use lux_core::SystemClock;
use lux_persist::{LockOutcome, ProjectLock};

use crate::backend::{Backend, BackendOptions};
use crate::cli::{
    CheckArgs, CommonArgs, CtlArgs, DoctorArgs, PairArgs, ProjectAction, ProjectArgs,
    RenderFramesArgs, RunArgs, StallPolicyArg, StudioArgs, TokenAction, TokenArgs, ValidateArgs,
};
use crate::engine::{
    Engine, EngineOptions, GpuMode, Prepared, log_diagnostics, prepare, write_layout,
};
use crate::offline::Offline;
use crate::params::list_params;
use crate::preview;
use crate::serve::ServeOptions;
use crate::studio::ProjectOrigin;
use crate::tokens::{TokenStore, default_tokens_path};
use crate::watchdog::{
    BootGuard, CRASH_SIGNATURE, StallPolicy, boot_journal_path, state_dir, unix_ms_now,
};
use lux_api::pairing::LocalPairing;

pub use crate::engine::EngineError;

/// How long `run` waits for Render to acknowledge the first epoch before warning.
const FIRST_EPOCH_TIMEOUT: Duration = Duration::from_secs(5);
/// In-process restarts `run` performs before giving up (exit code 70).
const MAX_INPROCESS_RESTARTS: u32 = 3;
/// Project-lock heartbeat period.
const LOCK_HEARTBEAT: Duration = lux_persist::lock::HEARTBEAT_EVERY;

/// Engine options of a command; `gpu` is the command's default backend mode when `--gpu` is
/// not given.
fn options(common: &CommonArgs, gpu: GpuMode) -> EngineOptions {
    EngineOptions {
        hz: common.hz,
        bpm: common.bpm,
        play: common.play,
        sets: common.set.clone(),
        threads: common.threads,
        gpu: common.gpu.unwrap_or(gpu),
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

/// `lux-engine run`: takes the project lock, decides safe mode from the boot journal, boots
/// all threads and runs until SIGINT/SIGTERM (or `--duration`); restarts in-process when the
/// engine asks for it.
///
/// # Errors
/// [`EngineError`] on fatal startup problems ([`EngineError::exit_code`] maps them to the
/// documented exit codes), or when the engine keeps failing.
pub fn run(args: &RunArgs) -> Result<(), EngineError> {
    // The serving engine takes the lock through the persistence layer (it also owns
    // autosave and recovery); the plain run path locks here.
    let mut lock = if args.serves() {
        None
    } else {
        acquire_lock(&args.common.project, args.force_unlock)?
    };
    let journal = boot_journal_path(&state_dir());
    let warn = |m: String| tracing::warn!("{m}");
    let mut guard = BootGuard::begin(journal.clone(), unix_ms_now(), args.safe_mode, warn);
    let mut restarts = 0;
    // The browser is opened once, not again after an in-process restart.
    let mut opened = false;
    loop {
        let safe_mode = guard.safe_mode.clone();
        let result = if args.serves() {
            run_served(args, safe_mode, &mut opened)
        } else {
            run_once(args, safe_mode, &mut lock)
        };
        match result {
            Ok(()) => {
                if let Err(e) = guard.finish(true, None) {
                    tracing::warn!(error = %e, "boot journal not updated");
                }
                if let Some(l) = lock
                    && let Err(e) = l.release()
                {
                    tracing::warn!(error = %e, "project lock not released");
                }
                return Ok(());
            }
            Err(EngineError::RestartRequested(req)) if restarts < MAX_INPROCESS_RESTARTS => {
                restarts += 1;
                let signature = CRASH_SIGNATURE.get().or_else(|| Some(req.reason.clone()));
                if let Err(e) = guard.finish(false, signature) {
                    tracing::warn!(error = %e, "boot journal not updated");
                }
                tracing::error!(%req, restarts, "restarting the engine");
                guard = BootGuard::begin(journal.clone(), unix_ms_now(), args.safe_mode, warn);
                // The engine's own verdict wins over a plain (non crash-loop) boot.
                if guard.safe_mode.is_none() || req.safe_mode.is_some() {
                    guard.safe_mode = req.safe_mode.or(guard.safe_mode.take());
                }
            }
            Err(e) => {
                let signature = CRASH_SIGNATURE.get().or_else(|| Some(e.to_string()));
                if let Err(je) = guard.finish(false, signature) {
                    tracing::warn!(error = %je, "boot journal not updated");
                }
                return Err(e);
            }
        }
    }
}

/// Takes the project lock (01 §2.4). Projects that cannot hold a lock (read-only media) run
/// without one, with a warning.
fn acquire_lock(project: &Path, force: bool) -> Result<Option<ProjectLock>, EngineError> {
    let root = if project.is_dir() {
        project.to_owned()
    } else {
        // Zipped projects are locked by the persistence layer on their working copy when
        // opened through the project service; the M1 engine run path does not open zips.
        tracing::debug!(project = %project.display(), "not a project directory; no lock");
        return Ok(None);
    };
    match ProjectLock::acquire(&root, force) {
        Ok((Some(lock), LockOutcome::Acquired { took_over })) => {
            if let Some(prev) = took_over {
                tracing::warn!(previous = %prev, "took over the project lock");
            }
            Ok(Some(lock))
        }
        Ok((_, LockOutcome::HeldBy(holder))) => Err(EngineError::ProjectLocked {
            holder: holder.to_string(),
        }),
        Ok((None, LockOutcome::Acquired { .. })) => Ok(None),
        Err(e) => {
            tracing::warn!(error = %e, "project lock not taken (read-only location?)");
            Ok(None)
        }
    }
}

fn stall_policy(args: &RunArgs) -> StallPolicy {
    match args.stall_policy {
        StallPolicyArg::Hold => StallPolicy::Hold,
        StallPolicyArg::FadeToBlack => StallPolicy::FadeToBlack {
            after_ms: args.stall_after_ms,
            fade_ms: args.stall_fade_ms,
        },
        StallPolicyArg::Blackout => StallPolicy::Blackout,
    }
}

fn serve_options(args: &RunArgs) -> Option<ServeOptions> {
    if !args.serves() {
        return None;
    }
    let mut opts = match (args.serve, args.port) {
        (Some(addr), _) => ServeOptions {
            bind: addr,
            ..ServeOptions::loopback(0)
        },
        (None, Some(port)) => ServeOptions::loopback(port),
        (None, None) => ServeOptions::loopback(lux_api::server::DEFAULT_PORT),
    };
    opts.sidecar = args.sidecar;
    opts.print_token = args.print_token;
    opts.project = std::path::absolute(&args.common.project).ok();
    opts.allowed_hosts.clone_from(&args.web.allow_host);
    opts.allowed_origins.clone_from(&args.web.allow_origin);
    opts.session_keep_s = args.web.session_keep_s;
    opts.local_pairing = if args.web.no_local_pairing {
        LocalPairing::Off
    } else {
        LocalPairing::SameUser
    };
    Some(opts)
}

/// The Studio build `run` serves: `--studio-dir`, else (with `--web-ui` / `studio`) the
/// discovered one (see [`crate::studio`]).
fn studio_source(args: &RunArgs) -> Result<Option<lux_api::studio::StudioSource>, EngineError> {
    if !args.web_ui && args.web.studio_dir.is_none() {
        return Ok(None);
    }
    match crate::studio::discover_studio(args.web.studio_dir.as_deref())? {
        Some((source, origin)) => {
            tracing::info!(studio = %source.describe(), ?origin, "serving the Studio web app");
            Ok(Some(source))
        }
        None if args.launch.require_studio => {
            Err(EngineError::Usage(crate::studio::NO_STUDIO_HINT.to_owned()))
        }
        None => {
            tracing::warn!("{}", crate::studio::NO_STUDIO_HINT);
            Ok(None)
        }
    }
}

/// How long the launch link's pairing code of `lux-engine studio` stays valid.
const LAUNCH_CODE_TTL: Duration = Duration::from_secs(600);

/// Prints where the Studio is (stdout) and opens the browser once (`studio`).
fn announce(args: &RunArgs, backend: &Backend, opened: &mut bool) {
    let Some(addr) = backend.addr() else {
        return;
    };
    let mut url = crate::studio::studio_url(addr);
    let mut note = None;
    let local = !args.web.no_local_pairing && LocalPairing::SameUser.available();
    if !local {
        // Without local sessions the browser pairs with a single-use code; carry it in the
        // fragment (never sent to a server, never in an HTTP log).
        match backend.start_pairing(lux_api::Role::Admin, "launch link", LAUNCH_CODE_TTL) {
            Ok(code) => {
                url.push_str("#pair=");
                url.push_str(&code.code);
                note = Some(format!(
                    "  (the link pairs one browser; it is valid for {} minutes; later run \
                     `lux-engine pair --role admin` for another code)",
                    LAUNCH_CODE_TTL.as_secs() / 60
                ));
            }
            Err(e) => tracing::warn!(error = %e, "no launch pairing code"),
        }
    }
    let mut text = format!(
        "\nLuxGraph Studio is running.\n  Open:    {url}\n  Project: {}\n",
        args.common.project.display()
    );
    if let Some(n) = note {
        text.push_str(&n);
        text.push('\n');
    }
    if !addr.ip().is_loopback() {
        text.push_str(
            "  Other devices on the network: open this machine's address on the same port and \
             enter a code from `lux-engine pair`.\n",
        );
    }
    text.push_str("  Stop:    Ctrl+C\n\n");
    crate::serve::print_stdout(&text);
    if args.launch.open && !*opened {
        *opened = true;
        if let Err(e) = crate::studio::open_browser(&url) {
            tracing::warn!(error = %e, "could not open a browser; open the URL yourself");
        }
    }
}

/// `lux-engine studio`: resolves the project (default: the bundled First Light example),
/// then runs the serving engine with the Studio web app (see [`crate::studio`]).
///
/// # Errors
/// As [`run`], plus [`EngineError::Usage`] when no Studio build is found.
pub fn studio(args: &StudioArgs) -> Result<(), EngineError> {
    let (project, origin) = crate::studio::prepare_project(
        args.project.as_deref(),
        &crate::studio::default_project_dir(),
    )?;
    match origin {
        ProjectOrigin::Seeded => tracing::info!(
            project = %project.display(),
            "created the default project from the First Light example"
        ),
        ProjectOrigin::Created => {
            tracing::info!(project = %project.display(), "created a new project");
        }
        ProjectOrigin::Existing => {}
    }
    run(&args.to_run(project))
}

/// `lux-engine pair`: asks the running engine for a pairing code and prints it with the
/// address to open on the new device.
///
/// # Errors
/// The engine cannot be reached or refuses (the token must be an admin token).
pub fn pair(args: &PairArgs) -> Result<(), EngineError> {
    use crate::ctl::{CtlTarget, call, resolve};
    let endpoint = resolve(&CtlTarget {
        url: args.url.clone(),
        port: args.port,
        token: args.token.clone(),
        runtime_dir: None,
    })
    .map_err(|e| EngineError::io("finding the engine", std::io::Error::other(e)))?;
    let params = serde_json::json!({
        "role": args.role.name(),
        "name": args.name,
        "ttl_s": args.ttl,
    });
    let v = call(
        &endpoint,
        "auth.pairing.start",
        params,
        crate::ctl::CTL_TIMEOUT,
    )
    .map_err(|e| EngineError::io("auth.pairing.start", std::io::Error::other(e)))?;
    let code = v
        .get("code")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let ttl = v
        .get("expires_in_s")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let page = endpoint
        .url
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1);
    let page = page.strip_suffix("/ws").unwrap_or(&page);
    crate::serve::print_stdout(&format!(
        "Pairing code: {code}  (role {}, valid {ttl} s, single use)\n\
         On the new device open {page}/ and enter the code, or open {page}/#pair={code}\n\
         (use this machine's network address instead of 127.0.0.1 from another device)\n",
        args.role.name()
    ));
    Ok(())
}

fn engine_options(args: &RunArgs, safe_mode: Option<SafeModeReason>) -> EngineOptions {
    let mut opts = options(&args.common, GpuMode::Auto);
    opts.arm = args.arm;
    opts.safe_mode = safe_mode;
    opts.watchdog.render_stall = stall_policy(args);
    opts
}

/// One lifetime of the serving engine ([`Backend`]): project service (lock, autosave,
/// journal, recovery), Compiler / Graveyard / Preview threads and the API.
fn run_served(
    args: &RunArgs,
    safe_mode: Option<SafeModeReason>,
    opened: &mut bool,
) -> Result<(), EngineError> {
    let opts = engine_options(args, safe_mode);
    let mut serve = serve_options(args).unwrap_or_else(|| ServeOptions::loopback(0));
    serve.studio = studio_source(args)?;
    let mut bopts = BackendOptions::new(opts, serve);
    bopts.force_unlock = args.force_unlock;
    bopts.recent = Some(crate::recent::default_recent_path());
    bopts.shader_guard = Some(state_dir().join(crate::shader_guard::FILE_NAME));
    let drainer = lux_core::rt::log::spawn_drainer(Duration::from_millis(20))
        .map_err(|e| EngineError::io("spawning the rt-log drainer", e))?;
    let mut backend = match Backend::start(&bopts) {
        Ok(b) => b,
        Err(e) => {
            drainer.stop();
            return Err(e);
        }
    };
    if let (Some(path), Some(show)) = (&args.export_layout, backend.show()) {
        write_layout(&show, path)?;
        tracing::info!(path = %path.display(), "layout_json written");
    }
    let _signals = crate::signals::install(backend.stop_flag(), backend.overrides())
        .map_err(|e| EngineError::io("installing signal handlers", e))?;
    if args.launch.announce {
        announce(args, &backend, opened);
    }
    tracing::info!(
        addr = ?backend.addr(),
        "running; SIGINT/SIGTERM stops gracefully{}",
        if cfg!(unix) {
            ", SIGUSR1 toggles blackout"
        } else {
            ""
        }
    );
    let duration = (args.duration > 0.0 && args.duration.is_finite())
        .then(|| Duration::from_secs_f64(args.duration));
    backend.run(duration);
    tracing::info!("stopping");
    let report = backend.shutdown();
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

/// One lifetime of the plain (non-serving) engine.
fn run_once(
    args: &RunArgs,
    safe_mode: Option<SafeModeReason>,
    lock: &mut Option<ProjectLock>,
) -> Result<(), EngineError> {
    let opts = engine_options(args, safe_mode);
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
            safe_mode = ?engine.safe_mode(),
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
    let mut last_beat = std::time::Instant::now();
    engine.run_until_stopped_with(duration, |_| {
        if last_beat.elapsed() >= LOCK_HEARTBEAT {
            last_beat = std::time::Instant::now();
            if let Some(l) = lock.as_mut()
                && let Err(e) = l.heartbeat()
            {
                tracing::warn!(error = %e, "project lock heartbeat failed");
            }
        }
    });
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
    let opts = options(&args.common, GpuMode::Off);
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

/// `lux-engine check <PROJECT>`: the persistence check (read-only open, canonical form,
/// pending migrations) followed by the full engine load and compile. Prints every diagnostic;
/// fails on errors (or warnings with `--strict`).
///
/// # Errors
/// [`EngineError::Tool`] / [`EngineError::Load`] when the project cannot be loaded (exit 5),
/// [`EngineError::Invalid`] when it does not validate (exit 1).
pub fn check(args: &CheckArgs) -> Result<(), EngineError> {
    let store = lux_persist::ProjectStore::new(lux_persist::MigrationRegistry::builtin());
    let persist = lux_persist::tools::check_project(&store, &args.project)?;
    let opts = EngineOptions {
        hz: args.hz,
        ..EngineOptions::new(&args.project)
    };
    let prepared = prepare(&opts)?;
    let mut diagnostics: Vec<lux_core::Diagnostic> = persist.diagnostics.clone();
    diagnostics.extend(prepared.diagnostics().cloned());
    let count = |sev: lux_core::Severity| diagnostics.iter().filter(|d| d.severity == sev).count();
    let errors = count(lux_core::Severity::Error);
    let warnings = count(lux_core::Severity::Warning);
    if args.json {
        let v = serde_json::json!({
            "project": args.project.display().to_string(),
            "diagnostics": diagnostics,
            "non_canonical": persist.non_canonical,
            "missing": persist.missing,
            "migrations": persist.migrations,
            "errors": errors,
            "warnings": warnings,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        for d in &diagnostics {
            print_diagnostic(d);
        }
        for f in &persist.non_canonical {
            println!("note: {f} is not in canonical form (`project fmt` rewrites it)");
        }
        for m in &persist.migrations {
            println!("note: pending migration {m}");
        }
        println!(
            "{}: {} pixel(s), {} device(s); {errors} error(s), {warnings} warning(s)",
            prepared.document.project.name,
            prepared.show().pixel_count(),
            prepared.show().output_plan.devices.len(),
        );
    }
    if errors > 0 || (args.strict && warnings > 0) {
        return Err(EngineError::Invalid { errors, warnings });
    }
    Ok(())
}

/// `lux-engine export-points` (03 §20 `csv_points`): compiles the project offline and writes
/// every pixel's emitter, wire node, world position, strand and address (universe/channel, or
/// the stream byte for DDP) as CSV.
///
/// # Errors
/// Load / compile failures, or [`EngineError::Io`] writing the output.
pub fn export_points(args: &crate::cli::ExportPointsArgs) -> Result<(), EngineError> {
    let opts = EngineOptions {
        hz: args.hz,
        ..EngineOptions::new(&args.project)
    };
    let prepared = prepare(&opts)?;
    log_diagnostics(prepared.diagnostics());
    let show = prepared.show();
    let map = lux_output::address::AddressMap::build(
        &show.output_plan,
        &show.stage.patch,
        show.stage.table().len,
    );
    let csv = crate::stage_service::export_points(show, &prepared.document, &map).csv;
    match &args.out {
        Some(path) => std::fs::write(path, csv).map_err(|source| EngineError::Io {
            context: format!("writing {}", path.display()),
            source,
        }),
        None => {
            use std::io::Write as _;
            std::io::stdout()
                .write_all(csv.as_bytes())
                .map_err(|source| EngineError::Io {
                    context: "writing standard output".to_owned(),
                    source,
                })
        }
    }
}

fn print_diagnostic(d: &lux_core::Diagnostic) {
    let target = d
        .target
        .as_deref()
        .map(|t| format!(" [{t}]"))
        .unwrap_or_default();
    println!("{:?} {}{}: {}", d.severity, d.code, target, d.message);
}

/// `lux-engine project check|fmt` (06 §16.6, §18): the persistence tools alone.
///
/// # Errors
/// [`EngineError::Tool`] (exit 5 when the project cannot be opened); `check` fails with
/// [`EngineError::Invalid`] when the project is not clean.
pub fn project(args: &ProjectArgs) -> Result<(), EngineError> {
    let store = lux_persist::ProjectStore::new(lux_persist::MigrationRegistry::builtin());
    match &args.action {
        ProjectAction::Check { project, json } => {
            let r = lux_persist::tools::check_project(&store, project)?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            } else {
                for d in &r.diagnostics {
                    print_diagnostic(d);
                }
                for f in &r.non_canonical {
                    println!("non-canonical: {f}");
                }
                for f in &r.missing {
                    println!("missing: {f}");
                }
                for m in &r.migrations {
                    println!("migration: {m}");
                }
                println!(
                    "{}: {}",
                    project.display(),
                    if r.is_clean() {
                        "clean"
                    } else {
                        "needs attention"
                    }
                );
            }
            if r.is_clean() {
                Ok(())
            } else {
                let errors = r
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == lux_core::Severity::Error)
                    .count();
                Err(EngineError::Invalid {
                    errors,
                    warnings: r.diagnostics.len() - errors
                        + r.non_canonical.len()
                        + r.missing.len()
                        + r.migrations.len(),
                })
            }
        }
        ProjectAction::Fmt { project } => {
            let r = lux_persist::tools::fmt_project(&store, project)?;
            for d in &r.diagnostics {
                print_diagnostic(d);
            }
            println!(
                "{}: {} file(s) written, {} deleted",
                project.display(),
                r.files_written,
                r.files_deleted
            );
            Ok(())
        }
    }
}

/// `lux-engine ctl <METHOD> [JSON]`: prints the result as pretty JSON.
///
/// # Errors
/// [`EngineError::Usage`] for bad params; [`EngineError::Io`] for connection / RPC failures.
pub fn ctl(args: &CtlArgs) -> Result<(), EngineError> {
    use crate::ctl::{CtlError, CtlTarget, call, parse_params, resolve};
    let params =
        parse_params(args.params.as_deref()).map_err(|e| EngineError::Usage(e.to_string()))?;
    let endpoint = resolve(&CtlTarget {
        url: args.url.clone(),
        port: args.port,
        token: args.token.clone(),
        runtime_dir: None,
    })
    .map_err(|e| EngineError::io("finding the engine", std::io::Error::other(e)))?;
    let timeout = Duration::try_from_secs_f64(args.timeout).unwrap_or(crate::ctl::CTL_TIMEOUT);
    match call(&endpoint, &args.method, params, timeout) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            Ok(())
        }
        Err(CtlError::Rpc { error, .. }) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&error).unwrap_or_default()
            );
            Err(EngineError::io(
                format!("{} failed", args.method),
                std::io::Error::other(
                    error
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("error")
                        .to_owned(),
                ),
            ))
        }
        Err(e) => Err(EngineError::io(
            format!("calling {}", args.method),
            std::io::Error::other(e),
        )),
    }
}

/// `lux-engine doctor`: prints the report; fails when a check failed.
///
/// # Errors
/// [`EngineError::Invalid`] when a check is `FAIL`.
pub fn doctor(args: &DoctorArgs) -> Result<(), EngineError> {
    let report = crate::doctor::run(&crate::doctor::DoctorOptions {
        jitter_sample: Duration::from_millis(args.jitter_ms),
        ..crate::doctor::DoctorOptions::default()
    });
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        print!("{}", report.render_text());
    }
    if report.worst() == crate::doctor::Status::Fail {
        let failures = report
            .checks
            .iter()
            .filter(|c| c.status == crate::doctor::Status::Fail)
            .count();
        return Err(EngineError::Invalid {
            errors: failures,
            warnings: 0,
        });
    }
    Ok(())
}

/// `lux-engine token {list|create|revoke}` on the token file (offline).
///
/// # Errors
/// [`EngineError::Usage`] for invalid names/roles; [`EngineError::Io`] for file problems.
pub fn token(args: &TokenArgs) -> Result<(), EngineError> {
    let path = args.file.clone().unwrap_or_else(default_tokens_path);
    let io = |e: crate::tokens::TokenError| match e {
        crate::tokens::TokenError::UnknownRole(_)
        | crate::tokens::TokenError::Duplicate(_)
        | crate::tokens::TokenError::EmptyName => EngineError::Usage(e.to_string()),
        other => EngineError::io("token store", std::io::Error::other(other)),
    };
    let mut store = TokenStore::load(&path).map_err(io)?;
    match &args.action {
        TokenAction::List => {
            if store.tokens.is_empty() {
                println!("no tokens in {}", path.display());
            }
            for t in store.list() {
                let expires = t
                    .expires_s
                    .map(|e| {
                        format!(
                            ", expires {}",
                            lux_api::discovery::rfc3339_utc(
                                std::time::UNIX_EPOCH + Duration::from_secs(e)
                            )
                        )
                    })
                    .unwrap_or_default();
                println!(
                    "{}\t{}\tcreated {}{expires}",
                    t.name,
                    t.role,
                    lux_api::discovery::rfc3339_utc(
                        std::time::UNIX_EPOCH + Duration::from_secs(t.created_s)
                    )
                );
            }
        }
        TokenAction::Create {
            name,
            role,
            expires_days,
        } => {
            let secret = store.create(name, role, *expires_days).map_err(io)?;
            store.store(&path).map_err(io)?;
            eprintln!("token {name:?} ({role}) created; it is shown only once:");
            println!("{secret}");
        }
        TokenAction::Revoke { name } => {
            if !store.revoke(name) {
                return Err(EngineError::Usage(format!("no token named {name:?}")));
            }
            store.store(&path).map_err(io)?;
            eprintln!("token {name:?} revoked (connected clients keep their session)");
        }
    }
    Ok(())
}
