//! OS real-time backends (01 §3.2, §3.3). Every call is a graceful no-op with a reported
//! reason when the OS refuses: promotion **never** fails startup.
//!
//! | OS | Thread promotion | Process setup |
//! |---|---|---|
//! | Linux | `SCHED_FIFO` → rtkit (D-Bus) → nice | reports `RLIMIT_RTPRIO` |
//! | macOS | Mach time-constraint policy → QoS | `NSProcessInfo` activity (App Nap opt-out) |
//! | Windows | MMCSS "Pro Audio" → thread priority | `timeBeginPeriod(1)`, EcoQoS opt-out, `HIGH_PRIORITY_CLASS` |
//!
//! Other targets: nothing changes, reported as [`PromotionResult::None`].

use std::sync::OnceLock;

use super::thread::{PromotionResult, RtParams, ThreadClass};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod rtkit;
#[cfg(target_os = "linux")]
use linux as imp;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod imp {
    use super::{PromotionResult, RtParams, ThreadClass};

    pub(crate) fn promote(_class: ThreadClass, _rt: Option<RtParams>) -> PromotionResult {
        PromotionResult::None {
            why: "thread promotion is not supported on this platform".to_owned(),
        }
    }

    pub(crate) fn process_setup() -> Vec<(&'static str, PromotionResult)> {
        Vec::new()
    }
}

/// Promotes the calling thread (platform backend of
/// [`promote_current_thread`](super::promote_current_thread)).
pub(crate) fn promote(class: ThreadClass, rt: Option<RtParams>) -> PromotionResult {
    imp::promote(class, rt)
}

/// Result of [`process_rt_setup`]: one entry per process-wide measure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessRtReport {
    /// `(measure, outcome)`, e.g. `("timer-resolution-1ms", Full)`.
    pub items: Vec<(&'static str, PromotionResult)>,
}

impl ProcessRtReport {
    /// True when every measure was fully applied.
    #[must_use]
    pub fn all_full(&self) -> bool {
        self.items.iter().all(|(_, r)| r.is_full())
    }
}

static PROCESS_SETUP: OnceLock<ProcessRtReport> = OnceLock::new();

/// Applies the process-wide real-time measures once (later calls return the first report)
/// and logs each outcome. Never fails. Call early in `main`, before spawning RT threads.
pub fn process_rt_setup() -> &'static ProcessRtReport {
    PROCESS_SETUP.get_or_init(|| {
        let report = ProcessRtReport {
            items: imp::process_setup(),
        };
        for (what, r) in &report.items {
            if r.is_full() {
                tracing::debug!(measure = what, "process RT setup: full");
            } else {
                tracing::warn!(measure = what, outcome = %r, "process RT setup not full");
            }
        }
        report
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_setup_is_idempotent_and_never_fails() {
        let a = process_rt_setup();
        let b = process_rt_setup();
        assert!(std::ptr::eq(a, b));
        for (what, r) in &a.items {
            assert!(!what.is_empty());
            let _ = r.to_string();
        }
    }
}
