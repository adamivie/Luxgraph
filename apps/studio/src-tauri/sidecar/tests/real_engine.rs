//! SidecarManager against the real `lux-engine` binary (docs/dev/M1c-B3.md §4.9): spawn on a
//! temporary project with every per-user dir redirected, attach via the runtime file, survive
//! a SIGKILL (restart with backoff, new pid), clean stop, attach to an engine started
//! independently, stale runtime files ignored, crash loop → `Failed`.
//!
//! The engine binary: `LUX_ENGINE_BIN`, else `<CARGO_TARGET_DIR or ../../../../target>/debug/
//! lux-engine[.exe]`. Without one the tests fail with instructions (CI builds it first);
//! they never silently skip.
//!
//! Owner: desktop agent.
