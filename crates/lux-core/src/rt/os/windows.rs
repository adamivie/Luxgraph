//! Windows: MMCSS ("Pro Audio") for the RT classes with a thread-priority fallback, thread
//! priorities for the normal classes, and process-wide 1 ms timer resolution, the
//! power-throttling (EcoQoS) opt-out and `HIGH_PRIORITY_CLASS` (01 §3.2, §3.3).

use std::ffi::c_void;

use crate::rt::thread::{PromotionResult, RtParams, ThreadClass};

type Handle = *mut c_void;
type Bool = i32;

const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
const THREAD_PRIORITY_HIGHEST: i32 = 2;
const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
const THREAD_PRIORITY_NORMAL: i32 = 0;
const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

const AVRT_PRIORITY_HIGH: i32 = 1;
const AVRT_PRIORITY_CRITICAL: i32 = 2;

const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;
/// `PROCESS_INFORMATION_CLASS::ProcessPowerThrottling`.
const PROCESS_POWER_THROTTLING: i32 = 4;
const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;
const TIMERR_NOERROR: u32 = 0;

#[repr(C)]
struct PowerThrottlingState {
    version: u32,
    control_mask: u32,
    state_mask: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> Handle;
    fn GetCurrentProcess() -> Handle;
    fn SetThreadPriority(thread: Handle, priority: i32) -> Bool;
    fn SetPriorityClass(process: Handle, class: u32) -> Bool;
    fn SetProcessInformation(process: Handle, class: i32, info: *const c_void, size: u32) -> Bool;
    fn GetLastError() -> u32;
}

#[link(name = "avrt")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> Handle;
    fn AvSetMmThreadPriority(handle: Handle, priority: i32) -> Bool;
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
}

fn last_error(what: &str) -> String {
    // SAFETY: no preconditions.
    let code = unsafe { GetLastError() };
    format!("{what}: error {code}")
}

fn set_thread_priority(p: i32) -> Result<(), String> {
    // SAFETY: the pseudo handle of the calling thread is always valid.
    if unsafe { SetThreadPriority(GetCurrentThread(), p) } != 0 {
        Ok(())
    } else {
        Err(last_error("SetThreadPriority"))
    }
}

fn mmcss(priority: i32) -> Result<(), String> {
    let task: Vec<u16> = "Pro Audio".encode_utf16().chain(Some(0)).collect();
    let mut index = 0u32;
    // SAFETY: `task` is NUL-terminated UTF-16 and `index` a valid out-pointer. The MMCSS
    // registration is kept for the thread's lifetime (reverted by the OS at thread exit).
    let h = unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) };
    if h.is_null() {
        return Err(last_error("AvSetMmThreadCharacteristicsW"));
    }
    // SAFETY: `h` is the handle just returned for this thread.
    if unsafe { AvSetMmThreadPriority(h, priority) } == 0 {
        return Err(last_error("AvSetMmThreadPriority"));
    }
    Ok(())
}

pub(crate) fn promote(class: ThreadClass, _rt: Option<RtParams>) -> PromotionResult {
    let (avrt, fallback) = match class {
        ThreadClass::RtHighest => (AVRT_PRIORITY_CRITICAL, THREAD_PRIORITY_TIME_CRITICAL),
        ThreadClass::Rt => (AVRT_PRIORITY_HIGH, THREAD_PRIORITY_TIME_CRITICAL),
        ThreadClass::RtPool => (AVRT_PRIORITY_HIGH, THREAD_PRIORITY_HIGHEST),
        ThreadClass::NormalHigh => {
            return normal(THREAD_PRIORITY_ABOVE_NORMAL);
        }
        ThreadClass::Normal => return normal(THREAD_PRIORITY_NORMAL),
        ThreadClass::Low => return normal(THREAD_PRIORITY_BELOW_NORMAL),
    };
    match mmcss(avrt) {
        Ok(()) => PromotionResult::Full,
        Err(why) => match set_thread_priority(fallback) {
            Ok(()) => PromotionResult::Degraded {
                got: format!("thread priority {fallback}"),
                why,
            },
            Err(why_prio) => PromotionResult::None {
                why: format!("{why}; {why_prio}"),
            },
        },
    }
}

fn normal(p: i32) -> PromotionResult {
    match set_thread_priority(p) {
        Ok(()) => PromotionResult::Full,
        Err(why) => PromotionResult::None { why },
    }
}

/// Process-wide setup: 1 ms timers, no power throttling, high priority class.
pub(crate) fn process_setup() -> Vec<(&'static str, PromotionResult)> {
    let mut out = Vec::with_capacity(3);
    // SAFETY: plain winmm call; balanced by process exit.
    let timer = if unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR {
        PromotionResult::Full
    } else {
        PromotionResult::None {
            why: "timeBeginPeriod(1) refused".to_owned(),
        }
    };
    out.push(("timer-resolution-1ms", timer));

    let state = PowerThrottlingState {
        version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        control_mask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        state_mask: 0,
    };
    // SAFETY: `state` is a valid `#[repr(C)]` PROCESS_POWER_THROTTLING_STATE of the given
    // size; the pseudo process handle is always valid.
    let ok = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            PROCESS_POWER_THROTTLING,
            std::ptr::addr_of!(state).cast(),
            u32::try_from(size_of::<PowerThrottlingState>()).unwrap_or(12),
        )
    };
    let eco = if ok != 0 {
        PromotionResult::Full
    } else {
        PromotionResult::None {
            why: last_error("SetProcessInformation(ProcessPowerThrottling)"),
        }
    };
    out.push(("power-throttling-opt-out", eco));

    // SAFETY: the pseudo process handle is always valid.
    let class = if unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) } != 0 {
        PromotionResult::Full
    } else {
        PromotionResult::None {
            why: last_error("SetPriorityClass(HIGH)"),
        }
    };
    out.push(("high-priority-class", class));
    out
}
