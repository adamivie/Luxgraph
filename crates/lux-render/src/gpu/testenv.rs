//! Test environment helper: every GPU test starts with
//! `let Some(gpu) = gpu_or_skip("test_name") else { return };`.
//!
//! With no adapter it prints a loud `GPU TEST SKIPPED` banner to stderr (visible with
//! `--nocapture` and in CI logs). With `LUX_REQUIRE_GPU=1` (set in CI after installing lavapipe)
//! a missing adapter panics instead, so CI can never silently skip.
//!
//! The context is created once per test process and shared ([`OnceLock`]); creating a device per
//! test would multiply driver start-up cost (seconds on lavapipe). Tests that destroy their device
//! (device-loss simulation) must create their own with [`fresh_gpu_or_skip`].

use std::sync::{Arc, OnceLock};

use super::device::{GpuContext, GpuInitError, GpuOptions};

/// Env var that turns a skip into a failure.
pub const REQUIRE_GPU_ENV: &str = "LUX_REQUIRE_GPU";

static SHARED: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();

fn required() -> bool {
    std::env::var_os(REQUIRE_GPU_ENV).is_some_and(|v| v == "1" || v == "true")
}

fn options() -> GpuOptions {
    // `LUX_GPU_BACKENDS` narrows the search (e.g. `gl` to exercise llvmpipe); `LUX_GPU=0` in a
    // test environment is honoured as "no adapter".
    GpuOptions::default().with_env()
}

#[allow(
    clippy::panic,
    reason = "test harness: with LUX_REQUIRE_GPU=1 a missing adapter must fail the test"
)]
fn skip_or_panic(test: &str, why: &str) {
    if required() {
        panic!("{REQUIRE_GPU_ENV}=1 but no GPU adapter is available for `{test}`: {why}");
    }
    eprintln!(
        "\n=====================================================================\n\
         GPU TEST SKIPPED: `{test}`\n  reason: {why}\n  \
         (install mesa-vulkan-drivers for lavapipe; set {REQUIRE_GPU_ENV}=1 to fail instead)\n\
         =====================================================================\n"
    );
}

fn describe(e: &GpuInitError) -> String {
    e.to_string()
}

/// A shared context for tests, or `None` after a loud skip.
#[must_use]
#[allow(
    clippy::panic,
    reason = "test harness: a destroyed shared device is a test bug that must fail loudly"
)]
pub fn gpu_or_skip(test: &str) -> Option<Arc<GpuContext>> {
    let shared = SHARED.get_or_init(|| GpuContext::new(&options()).map_err(|e| describe(&e)));
    match shared {
        Ok(ctx) if !ctx.is_lost() => Some(Arc::clone(ctx)),
        Ok(_) => {
            // Someone destroyed the shared device; that is a test bug, not a missing GPU.
            panic!("shared GPU test context was lost; use `fresh_gpu_or_skip` for loss tests");
        }
        Err(why) => {
            skip_or_panic(test, why);
            None
        }
    }
}

/// A new, unshared context (for tests that destroy or otherwise poison their device), or
/// `None` after a loud skip.
#[must_use]
pub fn fresh_gpu_or_skip(test: &str) -> Option<Arc<GpuContext>> {
    match GpuContext::new(&options()) {
        Ok(ctx) => Some(ctx),
        Err(e) => {
            skip_or_panic(test, &describe(&e));
            None
        }
    }
}
