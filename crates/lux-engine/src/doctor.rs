//! `lux-engine doctor`: the support checklist (01 §18.3) — RT promotion results per class,
//! process RT measures, measured sleep jitter (p50/p99), clock source, network interfaces and
//! UDP send buffers, state/boot journal, running engines, tokens and firewall hints.
//!
//! Every probe is read-only apart from promoting short-lived scratch threads. Problems are
//! reported, never fatal: the exit status is 1 only when a check is [`Status::Fail`].

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lux_core::rt::{PromotionResult, ThreadClass, process_rt_setup, promote_current_thread};
use lux_core::time::MonoNs;
use lux_core::{Clock, SystemClock};
use serde::Serialize;

use crate::tokens::{TokenStore, default_tokens_path};
use crate::watchdog::{BootJournal, boot_journal_path, state_dir, unix_ms_now};

/// Default jitter sample length (01 §18.3: "1 s sample").
pub const DEFAULT_JITTER_SAMPLE: Duration = Duration::from_secs(1);
/// Jitter sample tick.
const JITTER_TICK: Duration = Duration::from_millis(1);
/// p99 lateness above which jitter is a warning.
const JITTER_WARN_NS: u64 = 1_000_000;
/// A recommended minimum UDP send buffer for a full universe burst.
const SNDBUF_RECOMMENDED: usize = 1 << 20;

/// Check outcome.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Informational.
    Info,
    /// Fine.
    Ok,
    /// Works, but degraded.
    Warn,
    /// Broken.
    Fail,
}

impl Status {
    const fn tag(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "FAIL",
        }
    }
}

/// One check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Section (`rt`, `timing`, `network`, `state`, `api`, `gpu`).
    pub section: &'static str,
    /// What was checked.
    pub name: String,
    /// Outcome.
    pub status: Status,
    /// Details / remedy.
    pub detail: String,
}

/// The doctor report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    /// Checks, in output order.
    pub checks: Vec<Check>,
}

/// What `doctor` probes.
#[derive(Clone, Debug)]
pub struct DoctorOptions {
    /// Jitter sample length (0 skips the measurement).
    pub jitter_sample: Duration,
    /// Promote scratch threads to report per-class RT results.
    pub probe_threads: bool,
    /// State directory (`None` = default).
    pub state_dir: Option<PathBuf>,
    /// Token file (`None` = default).
    pub tokens: Option<PathBuf>,
    /// Runtime directory (`None` = default).
    pub runtime_dir: Option<PathBuf>,
}

impl Default for DoctorOptions {
    fn default() -> Self {
        Self {
            jitter_sample: DEFAULT_JITTER_SAMPLE,
            probe_threads: true,
            state_dir: None,
            tokens: None,
            runtime_dir: None,
        }
    }
}

impl DoctorReport {
    fn push(
        &mut self,
        section: &'static str,
        name: impl Into<String>,
        status: Status,
        detail: impl Into<String>,
    ) {
        self.checks.push(Check {
            section,
            name: name.into(),
            status,
            detail: detail.into(),
        });
    }

    /// The worst status.
    #[must_use]
    pub fn worst(&self) -> Status {
        self.checks
            .iter()
            .map(|c| c.status)
            .max()
            .unwrap_or(Status::Ok)
    }

    /// Human-readable text, grouped by section.
    #[must_use]
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        let mut section = "";
        for c in &self.checks {
            if c.section != section {
                section = c.section;
                let _ = writeln!(out, "{section}:");
            }
            let _ = write!(out, "  [{:<4}] {}", c.status.tag(), c.name);
            if !c.detail.is_empty() {
                let _ = write!(out, ": {}", c.detail);
            }
            out.push('\n');
        }
        let (warn, fail) = self.checks.iter().fold((0, 0), |(w, f), c| match c.status {
            Status::Warn => (w + 1, f),
            Status::Fail => (w, f + 1),
            _ => (w, f),
        });
        let _ = writeln!(
            out,
            "{} check(s): {warn} warning(s), {fail} failure(s)",
            self.checks.len()
        );
        out
    }
}

fn promotion_status(r: &PromotionResult) -> Status {
    match r {
        PromotionResult::Full => Status::Ok,
        PromotionResult::Degraded { .. } | PromotionResult::None { .. } => Status::Warn,
    }
}

/// Runs every probe.
#[must_use]
pub fn run(opts: &DoctorOptions) -> DoctorReport {
    let mut r = DoctorReport::default();
    r.push(
        "system",
        "platform",
        Status::Info,
        format!(
            "{} {}, {} CPU(s), lux-engine {}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
            env!("CARGO_PKG_VERSION")
        ),
    );
    rt_checks(&mut r, opts);
    timing_checks(&mut r, opts);
    network_checks(&mut r);
    state_checks(&mut r, opts);
    api_checks(&mut r, opts);
    gpu_checks(&mut r);
    r
}

/// `gpu` section (owner: gpu agent): the adapter the engine would pick, its limits, or why the
/// CPU backend is used.
fn gpu_checks(r: &mut DoctorReport) {
    for line in crate::gpu_backend::doctor_probe() {
        let status = if line.warn {
            Status::Warn
        } else {
            Status::Info
        };
        r.push("gpu", line.name, status, line.detail);
    }
}

fn rt_checks(r: &mut DoctorReport, opts: &DoctorOptions) {
    for (what, res) in &process_rt_setup().items {
        r.push("rt", *what, promotion_status(res), res.to_string());
    }
    if !opts.probe_threads {
        return;
    }
    let classes = [
        ("Output/Supervisor (RtHighest)", ThreadClass::RtHighest),
        ("Render (Rt)", ThreadClass::Rt),
        ("Render pool (RtPool)", ThreadClass::RtPool),
        ("IO (NormalHigh)", ThreadClass::NormalHigh),
        ("Control/API (Normal)", ThreadClass::Normal),
        ("Workers (Low)", ThreadClass::Low),
    ];
    for (name, class) in classes {
        let res = std::thread::Builder::new()
            .name("lux-doctor-probe".into())
            .spawn(move || promote_current_thread(class, None))
            .ok()
            .and_then(|h| h.join().ok())
            .unwrap_or(PromotionResult::None {
                why: "probe thread failed".to_owned(),
            });
        let mut detail = res.to_string();
        if class.is_rt() && !res.is_full() && cfg!(target_os = "linux") {
            detail.push_str(
                "; hint: run under systemd with LimitRTPRIO=90 / LimitRTTIME=infinity, add \
                 an rtprio entry in /etc/security/limits.d, or install rtkit",
            );
        }
        r.push("rt", name, promotion_status(&res), detail);
    }
}

/// Lateness statistics of `ticks` sleeps of `JITTER_TICK` on `clock`: (p50, p99, max) ns.
fn measure_jitter(clock: &dyn Clock, sample: Duration) -> (u64, u64, u64) {
    let tick_ns = u64::try_from(JITTER_TICK.as_nanos()).unwrap_or(1_000_000);
    let n = usize::try_from(sample.as_nanos() / JITTER_TICK.as_nanos())
        .unwrap_or(1000)
        .max(1);
    let mut late = Vec::with_capacity(n);
    let mut next = clock.now();
    for _ in 0..n {
        next = MonoNs(next.0 + tick_ns);
        // Pure OS sleep (no spin) to measure the timer itself.
        clock.wait_until(next, Duration::ZERO);
        late.push(clock.now().0.saturating_sub(next.0));
    }
    late.sort_unstable();
    let pct = |p: usize| {
        late.get((late.len() * p / 100).min(late.len() - 1))
            .copied()
            .unwrap_or(0)
    };
    (pct(50), pct(99), late.last().copied().unwrap_or(0))
}

fn timing_checks(r: &mut DoctorReport, opts: &DoctorOptions) {
    #[cfg(target_os = "linux")]
    {
        let src = std::fs::read_to_string(
            "/sys/devices/system/clocksource/clocksource0/current_clocksource",
        )
        .map(|s| s.trim().to_owned());
        match src {
            Ok(s) if s == "tsc" || s == "arch_sys_counter" => {
                r.push("timing", "clock source", Status::Ok, s);
            }
            Ok(s) => r.push(
                "timing",
                "clock source",
                Status::Warn,
                format!("{s} (tsc is preferred; slower clock sources add read overhead)"),
            ),
            Err(e) => r.push(
                "timing",
                "clock source",
                Status::Info,
                format!("unknown ({e})"),
            ),
        }
    }
    #[cfg(not(target_os = "linux"))]
    r.push("timing", "clock source", Status::Info, "OS monotonic clock");

    if opts.jitter_sample.is_zero() {
        return;
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let sample = opts.jitter_sample;
    let (p50, p99, max) = std::thread::Builder::new()
        .name("lux-doctor-jitter".into())
        .spawn(move || {
            let _ = promote_current_thread(ThreadClass::Rt, None);
            measure_jitter(&*clock, sample)
        })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or((0, 0, 0));
    #[allow(clippy::cast_precision_loss)] // display only
    let us = |ns: u64| ns as f64 / 1000.0;
    let status = if p99 > JITTER_WARN_NS {
        Status::Warn
    } else {
        Status::Ok
    };
    r.push(
        "timing",
        format!(
            "sleep jitter ({} ms sample, 1 ms ticks)",
            opts.jitter_sample.as_millis()
        ),
        status,
        format!(
            "p50 {:.0} us, p99 {:.0} us, max {:.0} us",
            us(p50),
            us(p99),
            us(max)
        ),
    );
}

fn network_checks(r: &mut DoctorReport) {
    match std::net::UdpSocket::bind(("0.0.0.0", 0)) {
        Ok(sock) => match udp_sndbuf(&sock) {
            Some(n) if n >= SNDBUF_RECOMMENDED => {
                r.push(
                    "network",
                    "default UDP send buffer",
                    Status::Ok,
                    format!("{n} bytes"),
                );
            }
            Some(n) => r.push(
                "network",
                "default UDP send buffer",
                Status::Warn,
                format!(
                    "{n} bytes; large rigs may drop packets in bursts (W0424). Raise \
                     net.core.wmem_max / wmem_default (Linux) or kern.ipc.maxsockbuf (macOS)"
                ),
            ),
            None => r.push(
                "network",
                "default UDP send buffer",
                Status::Info,
                "unknown",
            ),
        },
        Err(e) => r.push("network", "UDP socket", Status::Fail, e.to_string()),
    }
    for (name, addr) in interfaces() {
        r.push("network", format!("interface {name}"), Status::Info, addr);
    }
    r.push(
        "network",
        "firewall",
        Status::Info,
        "allow outbound UDP 5568 (sACN), 6454 (Art-Net), 4048 (DDP) and inbound TCP on the API \
         port (default 7700) for remote clients",
    );
}

#[cfg(unix)]
fn udp_sndbuf(sock: &std::net::UdpSocket) -> Option<usize> {
    use std::os::fd::AsRawFd as _;
    let mut v: libc::c_int = 0;
    let mut len = libc::socklen_t::try_from(size_of::<libc::c_int>()).ok()?;
    // SAFETY: `v`/`len` are valid out-pointers of the advertised size; the fd is open.
    let rc = unsafe {
        libc::getsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            std::ptr::addr_of_mut!(v).cast(),
            &mut len,
        )
    };
    (rc == 0).then(|| usize::try_from(v).ok()).flatten()
}

#[cfg(not(unix))]
fn udp_sndbuf(_sock: &std::net::UdpSocket) -> Option<usize> {
    None
}

/// IPv4 interfaces (`name`, `address`), loopback included.
#[cfg(unix)]
fn interfaces() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid out-pointer; the list is freed below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: `cur` is a node of the list returned by getifaddrs (non-null checked).
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: `ifa_addr` is non-null and points to a sockaddr of at least the family
        // header; it is read as `sockaddr_in` only when the family says AF_INET.
        let family = i32::from(unsafe { (*ifa.ifa_addr).sa_family });
        if family != libc::AF_INET {
            continue;
        }
        // SAFETY: AF_INET → the storage is a `sockaddr_in`.
        let sin = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in>() };
        let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
        // SAFETY: `ifa_name` is a NUL-terminated C string owned by the list.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let up = ifa.ifa_flags & u32::try_from(libc::IFF_UP).unwrap_or(0) != 0;
        out.push((name, format!("{ip}{}", if up { "" } else { " (down)" })));
    }
    // SAFETY: `head` came from getifaddrs and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    out
}

#[cfg(not(unix))]
fn interfaces() -> Vec<(String, String)> {
    Vec::new()
}

fn state_checks(r: &mut DoctorReport, opts: &DoctorOptions) {
    let dir = opts.state_dir.clone().unwrap_or_else(state_dir);
    let probe = dir.join(format!(".doctor-{}", std::process::id()));
    let writable = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&probe, b"ok"))
        .and_then(|()| std::fs::remove_file(&probe));
    match writable {
        Ok(()) => r.push(
            "state",
            "state directory",
            Status::Ok,
            dir.display().to_string(),
        ),
        Err(e) => r.push(
            "state",
            "state directory",
            Status::Fail,
            format!(
                "{} is not writable ({e}); crash-loop detection is off",
                dir.display()
            ),
        ),
    }
    let path = boot_journal_path(&dir);
    match BootJournal::load(&path) {
        Ok(j) => {
            let unclean = j.boots.iter().filter(|b| !b.clean_exit).count();
            let status = match j.safe_mode_reason(unix_ms_now(), false) {
                Some(_) => Status::Warn,
                None if unclean > 0 => Status::Info,
                None => Status::Ok,
            };
            let last = j
                .boots
                .iter()
                .rev()
                .find_map(|b| b.crash_signature.as_deref())
                .map(|s| format!("; last crash: {s}"))
                .unwrap_or_default();
            r.push(
                "state",
                "boot journal",
                status,
                format!(
                    "{} boot(s) recorded, {unclean} unclean{last}",
                    j.boots.len()
                ),
            );
        }
        Err(e) => r.push(
            "state",
            "boot journal",
            Status::Warn,
            format!(
                "{} unreadable ({e}); it is reset at the next boot",
                path.display()
            ),
        ),
    }
}

fn api_checks(r: &mut DoctorReport, opts: &DoctorOptions) {
    let dir = opts
        .runtime_dir
        .clone()
        .unwrap_or_else(lux_api::discovery::runtime_dir);
    let live = lux_api::discovery::RuntimeFile::live_in(&dir);
    if live.is_empty() {
        r.push(
            "api",
            "running engines",
            Status::Info,
            format!("none ({})", dir.display()),
        );
    }
    for (path, f) in live {
        r.push(
            "api",
            format!("engine pid {}", f.pid),
            Status::Info,
            format!(
                "{}:{} since {}{} ({})",
                f.bind,
                f.port,
                f.started,
                f.project
                    .map(|p| format!(", project {p}"))
                    .unwrap_or_default(),
                path.display()
            ),
        );
    }
    let tokens = opts.tokens.clone().unwrap_or_else(default_tokens_path);
    match TokenStore::load(&tokens) {
        Ok(s) => r.push(
            "api",
            "token store",
            Status::Ok,
            format!("{} token(s) in {}", s.tokens.len(), tokens.display()),
        ),
        Err(e) => r.push("api", "token store", Status::Warn, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn report_renders_grouped_with_a_summary() {
        let mut r = DoctorReport::default();
        r.push(
            "rt",
            "Render (Rt)",
            Status::Warn,
            "degraded to nice -10 (EPERM)",
        );
        r.push("rt", "Workers (Low)", Status::Ok, "full");
        r.push("state", "boot journal", Status::Fail, "unwritable");
        r.push("state", "note", Status::Info, "");
        assert_eq!(r.worst(), Status::Fail);
        assert_eq!(
            r.render_text(),
            "rt:\n  [warn] Render (Rt): degraded to nice -10 (EPERM)\n  [ok  ] Workers (Low): \
             full\nstate:\n  [FAIL] boot journal: unwritable\n  [info] note\n4 check(s): 1 \
             warning(s), 1 failure(s)\n"
        );
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["checks"][2]["status"], "fail");
    }

    #[test]
    fn doctor_runs_every_section_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let opts = DoctorOptions {
            jitter_sample: Duration::from_millis(30),
            probe_threads: true,
            state_dir: Some(dir.path().join("state")),
            tokens: Some(dir.path().join("tokens.json")),
            runtime_dir: Some(dir.path().join("run")),
        };
        let r = run(&opts);
        for section in ["system", "rt", "timing", "network", "state", "api", "gpu"] {
            assert!(
                r.checks.iter().any(|c| c.section == section),
                "missing section {section}"
            );
        }
        // One result per thread class.
        assert!(r.checks.iter().filter(|c| c.section == "rt").count() >= 6);
        assert!(r.checks.iter().any(|c| c.name.starts_with("sleep jitter")));
        assert!(
            r.checks
                .iter()
                .any(|c| c.name == "state directory" && c.status == Status::Ok)
        );
        assert!(
            r.checks
                .iter()
                .any(|c| c.name == "token store" && c.status == Status::Ok)
        );
        assert_ne!(r.worst(), Status::Fail, "{}", r.render_text());
        let text = r.render_text();
        assert!(text.contains("running engines: none"));
    }

    #[test]
    fn crash_loop_shows_as_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let mut j = BootJournal::empty();
        let now = unix_ms_now();
        for i in 0..3 {
            j.push(now - 1000 * (3 - i));
        }
        j.mark_crashed(Some("render.rs:42".to_owned()));
        j.store(&boot_journal_path(&state)).unwrap();
        let opts = DoctorOptions {
            jitter_sample: Duration::ZERO,
            probe_threads: false,
            state_dir: Some(state),
            tokens: Some(dir.path().join("tokens.json")),
            runtime_dir: Some(dir.path().join("run")),
        };
        let r = run(&opts);
        let c = r.checks.iter().find(|c| c.name == "boot journal").unwrap();
        assert_eq!(c.status, Status::Warn);
        assert!(c.detail.contains("3 unclean"), "{}", c.detail);
        assert!(c.detail.contains("render.rs:42"), "{}", c.detail);
    }
}
