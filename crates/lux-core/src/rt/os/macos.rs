//! macOS: the Mach time-constraint policy for the RT classes, QoS classes for the normal
//! classes, and an `NSProcessInfo` activity that opts the process out of App Nap and timer
//! coalescing (01 §3.2, §3.3).

use std::ffi::{CStr, c_char, c_void};
use std::time::Duration;

use crate::rt::thread::{PromotionResult, RtParams, ThreadClass};

type MachPort = u32;
type KernReturn = i32;

const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;

const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
const QOS_CLASS_USER_INITIATED: u32 = 0x19;
const QOS_CLASS_DEFAULT: u32 = 0x15;
const QOS_CLASS_UTILITY: u32 = 0x11;

/// `NSActivityUserInitiated | NSActivityLatencyCritical`.
const ACTIVITY_OPTIONS: u64 = 0x00FF_FFFF | 0xFF_0000_0000;

#[repr(C)]
struct TimeConstraintPolicy {
    period: u32,
    computation: u32,
    constraint: u32,
    preemptible: i32,
}

#[repr(C)]
#[derive(Default)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_thread_self() -> MachPort;
    fn mach_port_deallocate(task: MachPort, name: MachPort) -> KernReturn;
    static mach_task_self_: MachPort;
    fn thread_policy_set(
        thread: MachPort,
        flavor: u32,
        policy_info: *mut i32,
        count: u32,
    ) -> KernReturn;
    fn mach_timebase_info(info: *mut TimebaseInfo) -> KernReturn;
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

/// Defaults when the caller gives no timing: a 10 ms period with headroom.
fn default_params(class: ThreadClass) -> RtParams {
    let ms = Duration::from_millis;
    match class {
        ThreadClass::RtPool => RtParams {
            period: ms(10),
            computation: ms(5),
            constraint: ms(10),
        },
        _ => RtParams {
            period: ms(10),
            computation: ms(2),
            constraint: ms(5),
        },
    }
}

fn to_abs(d: Duration, tb: &TimebaseInfo) -> u32 {
    let ns = u128::from(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let abs = ns * u128::from(tb.denom.max(1)) / u128::from(tb.numer.max(1));
    u32::try_from(abs).unwrap_or(u32::MAX)
}

fn set_time_constraint(p: RtParams) -> Result<(), String> {
    let mut tb = TimebaseInfo::default();
    // SAFETY: `tb` is a valid out-pointer.
    if unsafe { mach_timebase_info(&mut tb) } != 0 {
        return Err("mach_timebase_info failed".to_owned());
    }
    // Apple requires 50 us ≤ computation ≤ 50 ms and computation ≤ constraint ≤ period.
    let computation = p
        .computation
        .clamp(Duration::from_micros(50), Duration::from_millis(50));
    let constraint = p.constraint.max(computation);
    let period = p.period.max(constraint);
    let mut policy = TimeConstraintPolicy {
        period: to_abs(period, &tb),
        computation: to_abs(computation, &tb),
        constraint: to_abs(constraint, &tb),
        preemptible: 1,
    };
    // SAFETY: plain Mach calls; `policy` is a valid `#[repr(C)]` buffer of `count` integers
    // for the duration of the call; the thread port right is released afterwards.
    let rc = unsafe {
        let thread = mach_thread_self();
        let rc = thread_policy_set(
            thread,
            THREAD_TIME_CONSTRAINT_POLICY,
            std::ptr::addr_of_mut!(policy).cast::<i32>(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        );
        let _ = mach_port_deallocate(mach_task_self_, thread);
        rc
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("thread_policy_set: kern_return {rc}"))
    }
}

fn set_qos(qos: u32) -> Result<(), String> {
    // SAFETY: plain libpthread call on the calling thread.
    let rc = unsafe { pthread_set_qos_class_self_np(qos, 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(rc).to_string())
    }
}

pub(crate) fn promote(class: ThreadClass, rt: Option<RtParams>) -> PromotionResult {
    if class.is_rt() {
        let params = rt.unwrap_or_else(|| default_params(class));
        return match set_time_constraint(params) {
            Ok(()) => PromotionResult::Full,
            Err(why) => match set_qos(QOS_CLASS_USER_INTERACTIVE) {
                Ok(()) => PromotionResult::Degraded {
                    got: "QoS user-interactive".to_owned(),
                    why,
                },
                Err(why_qos) => PromotionResult::None {
                    why: format!("{why}; QoS: {why_qos}"),
                },
            },
        };
    }
    let qos = match class {
        ThreadClass::NormalHigh => QOS_CLASS_USER_INITIATED,
        ThreadClass::Low => QOS_CLASS_UTILITY,
        _ => QOS_CLASS_DEFAULT,
    };
    match set_qos(qos) {
        Ok(()) => PromotionResult::Full,
        Err(why) => PromotionResult::None {
            why: format!("QoS: {why}"),
        },
    }
}

/// Begins a process-lifetime `NSProcessInfo` activity (App Nap and timer coalescing off).
/// The activity token is retained and never released: it lives as long as the process.
fn begin_activity() -> Result<(), String> {
    fn c(s: &CStr) -> *const c_char {
        s.as_ptr()
    }
    // SAFETY: standard Objective-C runtime calls. `objc_msgSend` is cast to the exact
    // signature of each message sent; every receiver is a valid object (or nil, which the
    // runtime accepts) and every selector is registered. The autorelease pool brackets the
    // autoreleased temporaries.
    unsafe {
        type MsgId = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
        type MsgStr = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void;
        type MsgBegin =
            unsafe extern "C" fn(*mut c_void, *mut c_void, u64, *mut c_void) -> *mut c_void;
        let send_id: MsgId = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let send_str: MsgStr = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let send_begin: MsgBegin = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());

        let pool = objc_autoreleasePoolPush();
        let info_class = objc_getClass(c(c"NSProcessInfo"));
        let string_class = objc_getClass(c(c"NSString"));
        let result = if info_class.is_null() || string_class.is_null() {
            Err("Foundation classes not found".to_owned())
        } else {
            let info = send_id(info_class, sel_registerName(c(c"processInfo")));
            let reason = send_str(
                string_class,
                sel_registerName(c(c"stringWithUTF8String:")),
                c(c"LuxGraph engine: real-time lighting output"),
            );
            let token = send_begin(
                info,
                sel_registerName(c(c"beginActivityWithOptions:reason:")),
                ACTIVITY_OPTIONS,
                reason,
            );
            if token.is_null() {
                Err("beginActivityWithOptions returned nil".to_owned())
            } else {
                let _ = send_id(token, sel_registerName(c(c"retain")));
                Ok(())
            }
        };
        objc_autoreleasePoolPop(pool);
        result
    }
}

/// Process-wide setup: the App Nap / latency-critical activity.
pub(crate) fn process_setup() -> Vec<(&'static str, PromotionResult)> {
    let app_nap = match begin_activity() {
        Ok(()) => PromotionResult::Full,
        Err(why) => PromotionResult::None { why },
    };
    vec![("app-nap-opt-out", app_nap)]
}
