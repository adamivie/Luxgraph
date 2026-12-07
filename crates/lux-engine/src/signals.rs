//! Signal handling (01 §16.2, errata M0 CLI): SIGINT/SIGTERM request a graceful stop (the
//! Output thread sends one black frame per device and sACN stream-terminated ×3); a second
//! SIGINT/SIGTERM while stopping exits immediately with code 70 (01 §18.3 "unclean"). On Unix,
//! SIGUSR1 toggles blackout. Handlers only touch atomics.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use lux_core::rt::OutputOverrides;
use signal_hook::SigId;

/// Exit status used when a second termination signal forces an exit.
pub const FORCED_EXIT_CODE: i32 = 70;

/// Registered handlers; unregistered (default disposition restored for this process's
/// handlers) on drop.
#[derive(Debug)]
pub struct SignalGuard {
    ids: Vec<SigId>,
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Installs the handlers.
///
/// # Errors
/// OS errors registering handlers.
pub fn install(
    stop: Arc<AtomicBool>,
    overrides: Arc<OutputOverrides>,
) -> std::io::Result<SignalGuard> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    use signal_hook::flag;

    let mut guard = SignalGuard { ids: Vec::new() };
    for sig in [SIGINT, SIGTERM] {
        // Order matters: the conditional exit is registered first so that the first signal
        // only sets the flag and the second one exits.
        guard.ids.push(flag::register_conditional_shutdown(
            sig,
            FORCED_EXIT_CODE,
            Arc::clone(&stop),
        )?);
        guard.ids.push(flag::register(sig, Arc::clone(&stop))?);
    }
    #[cfg(unix)]
    {
        let ovr = Arc::clone(&overrides);
        // SAFETY: the action only calls `OutputOverrides::toggle_blackout`, which performs two
        // atomic read-modify-write operations (no allocation, no locks, no I/O) and is
        // documented async-signal-safe by lux-core. The `Arc` keeps the atomics alive for as
        // long as the handler is registered.
        let id = unsafe {
            signal_hook::low_level::register(signal_hook::consts::SIGUSR1, move || {
                let _ = ovr.toggle_blackout();
            })
        }?;
        guard.ids.push(id);
    }
    #[cfg(not(unix))]
    let _ = overrides;
    Ok(guard)
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use super::*;

    fn wait_for(cond: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        cond()
    }

    #[test]
    fn sigusr1_toggles_blackout_and_sigterm_requests_stop() {
        let stop = Arc::new(AtomicBool::new(false));
        let overrides = Arc::new(OutputOverrides::new(true));
        let guard = install(Arc::clone(&stop), Arc::clone(&overrides)).unwrap();

        signal_hook::low_level::raise(signal_hook::consts::SIGUSR1).unwrap();
        assert!(
            wait_for(|| overrides.blackout()),
            "first SIGUSR1 sets blackout"
        );
        signal_hook::low_level::raise(signal_hook::consts::SIGUSR1).unwrap();
        assert!(
            wait_for(|| !overrides.blackout()),
            "second SIGUSR1 clears it"
        );
        assert!(overrides.armed(), "blackout does not disarm");

        // One SIGTERM only: a second one while stopping would exit the test process.
        signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
        assert!(
            wait_for(|| stop.load(Ordering::Acquire)),
            "SIGTERM requests a stop"
        );
        drop(guard);
    }
}
