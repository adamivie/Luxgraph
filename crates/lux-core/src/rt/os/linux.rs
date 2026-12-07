//! Linux: `SCHED_FIFO` for the RT classes, then rtkit over D-Bus when `SCHED_FIFO` is denied,
//! then a nice value; nice values for the normal classes (01 §3.2, Q7).

use super::rtkit;
use crate::rt::thread::{PromotionResult, RtParams, ThreadClass};

/// `LUX_NO_RTKIT=1` skips the rtkit fallback (installs with systemd RT limits do not need it).
const NO_RTKIT_ENV: &str = "LUX_NO_RTKIT";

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
    let rc = unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(rc).to_string())
    }
}

/// Rank of an RT class below the highest one (rtkit priorities keep the class order).
const fn rank(class: ThreadClass) -> i32 {
    match class {
        ThreadClass::RtHighest => 0,
        ThreadClass::Rt => 1,
        _ => 2,
    }
}

fn rtkit_enabled() -> bool {
    std::env::var_os(NO_RTKIT_ENV).is_none_or(|v| v.is_empty() || v == "0")
}

pub(crate) fn promote(class: ThreadClass, _rt: Option<RtParams>) -> PromotionResult {
    let Some(prio) = class.fifo_priority() else {
        return match set_nice(class.nice()) {
            Ok(()) => PromotionResult::Full,
            Err(why) => PromotionResult::None {
                why: format!("nice {}: {why}", class.nice()),
            },
        };
    };
    let why_fifo = match set_fifo(prio) {
        Ok(()) => return PromotionResult::Full,
        Err(e) => format!("SCHED_FIFO {prio}: {e}"),
    };
    let why_rtkit = if rtkit_enabled() {
        match rtkit::make_current_thread_realtime(prio, rank(class)) {
            Ok(got) => {
                return PromotionResult::Degraded {
                    got: format!("SCHED_RR {got} via rtkit"),
                    why: why_fifo,
                };
            }
            Err(e) => format!("; rtkit: {e}"),
        }
    } else {
        format!("; rtkit disabled by {NO_RTKIT_ENV}")
    };
    match set_nice(class.nice()) {
        Ok(()) => PromotionResult::Degraded {
            got: format!("SCHED_OTHER nice {}", class.nice()),
            why: format!("{why_fifo}{why_rtkit}"),
        },
        Err(why_nice) => {
            // Leave the thread at nice 0 (its default); report degraded.
            let _ = set_nice(0);
            PromotionResult::Degraded {
                got: "SCHED_OTHER nice 0".to_owned(),
                why: format!("{why_fifo}{why_rtkit}; nice {}: {why_nice}", class.nice()),
            }
        }
    }
}

/// Process-wide setup: nothing beyond per-thread promotion on Linux; reports the RT limits.
pub(crate) fn process_setup() -> Vec<(&'static str, PromotionResult)> {
    let mut lim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `lim` is a valid out-pointer.
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_RTPRIO, &mut lim) };
    // SAFETY: `geteuid` has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    let rtprio = if rc != 0 {
        PromotionResult::None { why: errno_text() }
    } else if lim.rlim_cur >= 80 || lim.rlim_cur == libc::RLIM_INFINITY || root {
        // Root (CAP_SYS_NICE) is not bound by RLIMIT_RTPRIO.
        PromotionResult::Full
    } else {
        PromotionResult::Degraded {
            got: format!("RLIMIT_RTPRIO {}", lim.rlim_cur),
            why: "SCHED_FIFO 80 needs RLIMIT_RTPRIO ≥ 80 (systemd LimitRTPRIO=, \
                  /etc/security/limits.d) or CAP_SYS_NICE; rtkit is tried instead"
                .to_owned(),
        }
    };
    vec![("rt-priority-limit", rtprio)]
}
