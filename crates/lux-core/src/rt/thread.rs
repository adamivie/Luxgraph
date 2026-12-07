//! Thread priority classes and promotion (01 §3.2).
//!
//! M0 implements Linux only: `SCHED_FIFO` for the RT classes with a nice-value fallback, and
//! nice values for the normal classes. On other platforms promotion is a no-op that logs a
//! warning. Promotion **never fails**: the outcome is reported as a [`PromotionResult`].
//! macOS time-constraint policy, Windows MMCSS and rtkit are M1.

use std::fmt;
use std::time::Duration;

/// Abstract thread priority class.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ThreadClass {
    /// Output, Supervisor.
    RtHighest,
    /// Render, audio analysis.
    Rt,
    /// Render pool workers.
    RtPool,
    /// IO, Link, serial writers, media decode.
    NormalHigh,
    /// Control, API.
    Normal,
    /// Compiler, workers, preview, graveyard.
    Low,
}

impl ThreadClass {
    /// `SCHED_FIFO` priority on Linux for RT classes (01 §3.2 table); `None` for normal classes.
    #[must_use]
    pub const fn fifo_priority(self) -> Option<i32> {
        match self {
            Self::RtHighest => Some(80),
            Self::Rt => Some(70),
            Self::RtPool => Some(65),
            Self::NormalHigh | Self::Normal | Self::Low => None,
        }
    }

    /// Target nice value for normal classes, or the first fallback for RT classes.
    #[must_use]
    pub const fn nice(self) -> i32 {
        match self {
            Self::RtHighest | Self::Rt | Self::RtPool => -10,
            Self::NormalHigh => -5,
            Self::Normal => 0,
            Self::Low => 10,
        }
    }

    /// True for the three RT classes.
    #[must_use]
    pub const fn is_rt(self) -> bool {
        self.fifo_priority().is_some()
    }
}

/// Timing hints for time-constraint schedulers (used by macOS in M1; ignored on Linux).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RtParams {
    /// Nominal period.
    pub period: Duration,
    /// Expected busy time per period.
    pub computation: Duration,
    /// Deadline within the period.
    pub constraint: Duration,
}

/// Outcome of [`promote_current_thread`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromotionResult {
    /// Got the requested policy.
    Full,
    /// Got something weaker (e.g. nice −10 instead of `SCHED_FIFO`).
    Degraded {
        /// What was obtained.
        got: String,
        /// Why the requested policy was not obtained.
        why: String,
    },
    /// Nothing changed.
    None {
        /// Why.
        why: String,
    },
}

impl PromotionResult {
    /// True for [`PromotionResult::Full`].
    #[must_use]
    pub fn is_full(&self) -> bool {
        matches!(self, Self::Full)
    }
}

impl fmt::Display for PromotionResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => f.write_str("full"),
            Self::Degraded { got, why } => write!(f, "degraded to {got} ({why})"),
            Self::None { why } => write!(f, "none ({why})"),
        }
    }
}

/// Promotes the calling thread to `class`. Never fails; logs the outcome via `tracing`
/// (warning when not [`PromotionResult::Full`]).
///
/// Call once at thread start, outside any RT section (it may allocate for the result text).
pub fn promote_current_thread(class: ThreadClass, rt: Option<RtParams>) -> PromotionResult {
    let _ = rt; // used by the macOS backend (M1)
    let result = imp::promote(class);
    match &result {
        PromotionResult::Full => tracing::debug!(?class, "thread promotion: full"),
        other => tracing::warn!(?class, outcome = %other, "thread promotion not full"),
    }
    result
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{PromotionResult, ThreadClass};

    fn errno_text() -> String {
        std::io::Error::last_os_error().to_string()
    }

    /// Sets the nice value of the calling *thread* (Linux: per-thread via tid).
    fn set_nice(nice: i32) -> Result<(), String> {
        // SAFETY: `gettid` has no preconditions.
        let tid = unsafe { libc::gettid() };
        let Ok(who) = libc::id_t::try_from(tid) else {
            return Err("invalid tid".to_owned());
        };
        // SAFETY: plain syscall wrapper; arguments are valid values.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, who, nice) };
        if rc == 0 { Ok(()) } else { Err(errno_text()) }
    }

    fn set_fifo(prio: i32) -> Result<(), String> {
        let param = libc::sched_param {
            sched_priority: prio,
        };
        // SAFETY: `pthread_self` is always valid for the calling thread; `param` is a valid
        // pointer for the duration of the call.
        let rc =
            unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc).to_string())
        }
    }

    pub(super) fn promote(class: ThreadClass) -> PromotionResult {
        match class.fifo_priority() {
            Some(prio) => match set_fifo(prio) {
                Ok(()) => PromotionResult::Full,
                Err(why_fifo) => match set_nice(class.nice()) {
                    Ok(()) => PromotionResult::Degraded {
                        got: format!("SCHED_OTHER nice {}", class.nice()),
                        why: format!("SCHED_FIFO {prio}: {why_fifo}"),
                    },
                    Err(why_nice) => {
                        // Leave the thread at nice 0 (its default); report degraded.
                        let _ = set_nice(0);
                        PromotionResult::Degraded {
                            got: "SCHED_OTHER nice 0".to_owned(),
                            why: format!(
                                "SCHED_FIFO {prio}: {why_fifo}; nice {}: {why_nice}",
                                class.nice()
                            ),
                        }
                    }
                },
            },
            None => match set_nice(class.nice()) {
                Ok(()) => PromotionResult::Full,
                Err(why) => PromotionResult::None {
                    why: format!("nice {}: {why}", class.nice()),
                },
            },
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::{PromotionResult, ThreadClass};

    pub(super) fn promote(_class: ThreadClass) -> PromotionResult {
        PromotionResult::None {
            why: "thread promotion is not implemented on this platform in M0".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_table_matches_spec() {
        assert_eq!(ThreadClass::RtHighest.fifo_priority(), Some(80));
        assert_eq!(ThreadClass::Rt.fifo_priority(), Some(70));
        assert_eq!(ThreadClass::RtPool.fifo_priority(), Some(65));
        assert_eq!(ThreadClass::NormalHigh.nice(), -5);
        assert_eq!(ThreadClass::Normal.nice(), 0);
        assert_eq!(ThreadClass::Low.nice(), 10);
        assert!(ThreadClass::Rt.is_rt() && !ThreadClass::Normal.is_rt());
    }

    #[test]
    fn promotion_never_panics() {
        // Run on scratch threads so the test runner's threads are untouched.
        for class in [ThreadClass::Rt, ThreadClass::Low, ThreadClass::Normal] {
            let r = std::thread::spawn(move || promote_current_thread(class, None))
                .join()
                .expect("promotion thread panicked");
            // Low (raising nice) is always permitted on Linux.
            #[cfg(target_os = "linux")]
            if class == ThreadClass::Low {
                assert!(r.is_full(), "{r}");
            }
            let _ = r.to_string();
        }
    }
}
