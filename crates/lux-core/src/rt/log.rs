//! RT-safe logging (01 §16.2, channel C21 `log_ring`).
//!
//! RT threads never format text. [`rt_log!`](crate::rt_log) stores a reference to a `static`
//! [`RtFmt`] (level, target, message template with `{}` placeholders) plus up to
//! [`MAX_ARGS`] plain-old-data arguments into a preallocated lock-free queue. A non-RT thread
//! drains the queue and formats/forwards the records (normally to `tracing`, see
//! [`drain_to_tracing`] and [`spawn_drainer`]).
//!
//! ```
//! use lux_core::rt::log;
//! log::init(64);
//! lux_core::rt_log!(Warn, "node {} faulted in instance {}", 7u32, 3u64);
//! let mut out = Vec::new();
//! log::drain(|rec| out.push(log::format_record(rec)));
//! assert_eq!(out, ["node 7 faulted in instance 3"]);
//! ```
//!
//! Pushing never blocks and never allocates. If the queue is full or [`init`] has not been
//! called, the record is dropped and [`dropped`] is incremented.

use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_queue::ArrayQueue;

use crate::clock::{Clock, SystemClock};
use crate::time::MonoNs;

/// Maximum number of arguments per record.
pub const MAX_ARGS: usize = 4;
/// Default queue capacity (records).
pub const DEFAULT_CAPACITY: usize = 4096;

/// Log level of an RT record.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RtLevel {
    /// Error.
    Error,
    /// Warning.
    Warn,
    /// Info.
    Info,
    /// Debug.
    Debug,
    /// Trace.
    Trace,
}

/// A pre-registered format: one `static` per `rt_log!` call site.
#[derive(Debug)]
pub struct RtFmt {
    /// Level.
    pub level: RtLevel,
    /// Target (module path of the call site).
    pub target: &'static str,
    /// Message template; each `{}` is replaced by the next argument.
    pub msg: &'static str,
}

/// A plain-data log argument.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum RtArg {
    /// Unsigned integer.
    U64(u64),
    /// Signed integer.
    I64(i64),
    /// Float.
    F64(f64),
    /// Boolean.
    Bool(bool),
    /// Static string.
    Str(&'static str),
}

impl fmt::Display for RtArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::U64(v) => write!(f, "{v}"),
            Self::I64(v) => write!(f, "{v}"),
            Self::F64(v) => write!(f, "{v}"),
            Self::Bool(v) => write!(f, "{v}"),
            Self::Str(v) => f.write_str(v),
        }
    }
}

macro_rules! rt_arg_from {
    ($variant:ident: $($t:ty),*) => {$(
        impl From<$t> for RtArg {
            #[inline]
            fn from(v: $t) -> Self { Self::$variant(v.into()) }
        }
    )*};
}
rt_arg_from!(U64: u8, u16, u32, u64);
rt_arg_from!(I64: i8, i16, i32, i64);
rt_arg_from!(F64: f32, f64);
rt_arg_from!(Bool: bool);

impl From<usize> for RtArg {
    #[inline]
    fn from(v: usize) -> Self {
        Self::U64(v as u64)
    }
}
impl From<isize> for RtArg {
    #[inline]
    fn from(v: isize) -> Self {
        Self::I64(v as i64)
    }
}
impl From<&'static str> for RtArg {
    #[inline]
    fn from(v: &'static str) -> Self {
        Self::Str(v)
    }
}
impl From<MonoNs> for RtArg {
    #[inline]
    fn from(v: MonoNs) -> Self {
        Self::U64(v.0)
    }
}

/// One queued record (fixed size, `Copy`).
#[derive(Copy, Clone, Debug)]
pub struct LogRecord {
    /// Call-site format.
    pub fmt: &'static RtFmt,
    /// Engine-clock time of the call.
    pub ts: MonoNs,
    args: [RtArg; MAX_ARGS],
    nargs: u8,
}

impl LogRecord {
    /// The record's arguments.
    #[must_use]
    pub fn args(&self) -> &[RtArg] {
        &self.args[..usize::from(self.nargs)]
    }
}

static QUEUE: OnceLock<ArrayQueue<LogRecord>> = OnceLock::new();
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Initialises the global queue with `capacity` records (first call wins; later calls are
/// no-ops). Call at startup on a non-RT thread.
pub fn init(capacity: usize) {
    let _ = QUEUE.get_or_init(|| ArrayQueue::new(capacity.max(1)));
}

/// Records dropped because the queue was full or uninitialised.
#[must_use]
pub fn dropped() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// Pushes a record. RT-safe: no allocation, no locks, no blocking. Arguments beyond
/// [`MAX_ARGS`] are ignored. Normally called through [`rt_log!`](crate::rt_log).
#[inline]
pub fn push(fmt: &'static RtFmt, args: &[RtArg]) {
    let Some(q) = QUEUE.get() else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let mut rec = LogRecord {
        fmt,
        ts: SystemClock::new().now(),
        args: [RtArg::U64(0); MAX_ARGS],
        nargs: 0,
    };
    let n = args.len().min(MAX_ARGS);
    rec.args[..n].copy_from_slice(&args[..n]);
    rec.nargs = n as u8;
    if q.push(rec).is_err() {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Pops all queued records into `f`. Returns the number drained. Non-RT.
pub fn drain(mut f: impl FnMut(&LogRecord)) -> usize {
    let Some(q) = QUEUE.get() else { return 0 };
    let mut n = 0;
    while let Some(rec) = q.pop() {
        f(&rec);
        n += 1;
    }
    n
}

/// Writes the record's message with arguments substituted into `out`.
pub fn write_record(out: &mut impl fmt::Write, rec: &LogRecord) -> fmt::Result {
    let mut args = rec.args().iter();
    let mut parts = rec.fmt.msg.split("{}");
    if let Some(first) = parts.next() {
        out.write_str(first)?;
    }
    for part in parts {
        match args.next() {
            Some(a) => write!(out, "{a}")?,
            None => out.write_str("{}")?,
        }
        out.write_str(part)?;
    }
    for extra in args {
        write!(out, " {extra}")?;
    }
    Ok(())
}

/// Formats a record's message (allocates; non-RT).
#[must_use]
pub fn format_record(rec: &LogRecord) -> String {
    let mut s = String::with_capacity(rec.fmt.msg.len() + 16);
    let _ = write_record(&mut s, rec);
    s
}

/// Drains the queue into `tracing` events (target `lux_rt`, field `rt_target`). Non-RT.
pub fn drain_to_tracing() -> usize {
    let mut buf = String::new();
    drain(|rec| {
        buf.clear();
        let _ = write_record(&mut buf, rec);
        let target = rec.fmt.target;
        let ts = rec.ts.0;
        match rec.fmt.level {
            RtLevel::Error => tracing::error!(target: "lux_rt", rt_target = target, ts, "{buf}"),
            RtLevel::Warn => tracing::warn!(target: "lux_rt", rt_target = target, ts, "{buf}"),
            RtLevel::Info => tracing::info!(target: "lux_rt", rt_target = target, ts, "{buf}"),
            RtLevel::Debug => tracing::debug!(target: "lux_rt", rt_target = target, ts, "{buf}"),
            RtLevel::Trace => tracing::trace!(target: "lux_rt", rt_target = target, ts, "{buf}"),
        }
    })
}

/// Handle of the background drainer thread; stops (after a final drain) on [`Drainer::stop`]
/// or drop.
#[derive(Debug)]
pub struct Drainer {
    stop: std::sync::Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drainer {
    /// Signals the drainer to stop, waits for it, and performs a final drain.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        drain_to_tracing();
    }
}

impl Drop for Drainer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Initialises the queue (if needed) and spawns a non-RT thread that forwards records to
/// `tracing` every `interval`.
///
/// # Errors
/// Returns the OS error if the thread cannot be spawned.
pub fn spawn_drainer(interval: Duration) -> std::io::Result<Drainer> {
    init(DEFAULT_CAPACITY);
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop2 = std::sync::Arc::clone(&stop);
    let handle = std::thread::Builder::new()
        .name("lux-rt-log".into())
        .spawn(move || {
            while !stop2.load(Ordering::Acquire) {
                drain_to_tracing();
                std::thread::park_timeout(interval);
            }
        })?;
    Ok(Drainer {
        stop,
        handle: Some(handle),
    })
}

/// Logs from an RT thread without formatting or allocating:
/// `rt_log!(Warn, "node {} faulted", node_idx)`.
///
/// Levels: `Error`, `Warn`, `Info`, `Debug`, `Trace`. At most four arguments; each must
/// convert into [`RtArg`] (integers, floats, `bool`, `&'static str`, `MonoNs`).
#[macro_export]
macro_rules! rt_log {
    ($lvl:ident, $msg:literal $(, $arg:expr)* $(,)?) => {{
        static __RT_FMT: $crate::rt::log::RtFmt = $crate::rt::log::RtFmt {
            level: $crate::rt::log::RtLevel::$lvl,
            target: ::core::module_path!(),
            msg: $msg,
        };
        $crate::rt::log::push(&__RT_FMT, &[$($crate::rt::log::RtArg::from($arg)),*]);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(msg: &'static RtFmt, args: &[RtArg]) -> LogRecord {
        let mut r = LogRecord {
            fmt: msg,
            ts: MonoNs(0),
            args: [RtArg::U64(0); MAX_ARGS],
            nargs: 0,
        };
        r.args[..args.len()].copy_from_slice(args);
        r.nargs = args.len() as u8;
        r
    }

    /// The queue is process-global; serialise the tests that push/drain it.
    static QUEUE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    static F: RtFmt = RtFmt {
        level: RtLevel::Info,
        target: "t",
        msg: "a {} b {} c",
    };

    #[test]
    fn formatting_substitutes_in_order() {
        assert_eq!(
            format_record(&rec(&F, &[1u8.into(), "x".into()])),
            "a 1 b x c"
        );
        assert_eq!(format_record(&rec(&F, &[(-2i32).into()])), "a -2 b {} c");
        assert_eq!(
            format_record(&rec(&F, &[true.into(), 1.5f32.into(), 9u64.into()])),
            "a true b 1.5 c 9"
        );
    }

    #[test]
    fn macro_pushes_and_drains() {
        let _l = QUEUE_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        init(DEFAULT_CAPACITY);
        // Other tests may log concurrently; filter by our unique message.
        crate::rt_log!(Error, "unique-marker {} {}", 1u32, 2u64);
        let mut found = false;
        drain(|r| {
            found |= format_record(r) == "unique-marker 1 2" && r.fmt.level == RtLevel::Error;
        });
        assert!(found);
        let _ = drain_to_tracing();
    }

    #[test]
    fn drainer_starts_and_stops() {
        let _l = QUEUE_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let d = spawn_drainer(Duration::from_millis(1)).expect("spawn");
        crate::rt_log!(Debug, "drained by thread");
        d.stop();
    }
}
