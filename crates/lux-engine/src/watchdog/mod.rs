//! Supervisor policy types (01 §16), M1a owner key **supervisor**.
//!
//! The M0 [`supervisor`](crate::supervisor) loop only logs stalls. M1 adds: per-thread stall
//! thresholds and actions ([`WatchedThread`]), the Render stall policy executed by **Output**
//! ([`StallPolicy`], written to an atomic Output reads), Render restart with a budget
//! ([`RestartBudget`]: ≤ 3 per 60 s, then safe mode), and crash-loop detection across process
//! boots ([`BootJournal`]: ≥ 3 unclean boots within 120 s → safe mode).
#![allow(clippy::unimplemented)] // M1a skeleton: owner bodies are `unimplemented!("owner: …")`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lux_api::SafeModeReason;
use lux_core::rt::Heartbeat;
use lux_core::time::MonoNs;
use serde::{Deserialize, Serialize};

/// What Output does while Render is stalled (`watchdog.render_stall`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StallPolicy {
    /// Keep resending the last good frame (default).
    #[default]
    Hold,
    /// Hold, then fade the held frame to black via the master dim override.
    FadeToBlack {
        /// Hold time before the fade, ms (default 3000).
        after_ms: u32,
        /// Fade duration, ms (default 1000).
        fade_ms: u32,
    },
    /// Black immediately.
    Blackout,
}

/// Watched thread identity.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ThreadRole {
    /// Render.
    Render,
    /// Output.
    Output,
    /// Control.
    Control,
    /// Compiler.
    Compiler,
    /// Audio analysis.
    Audio,
    /// API runtime (tokio lag probe).
    Api,
}

/// One watched heartbeat.
#[derive(Clone, Debug)]
pub struct WatchedThread {
    /// Role.
    pub role: ThreadRole,
    /// Heartbeat.
    pub heartbeat: Arc<Heartbeat>,
    /// Stall threshold, ns.
    pub stall_ns: u64,
}

/// Watchdog configuration (01 §16.1 defaults).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchdogConfig {
    /// Render stall policy.
    pub render_stall: StallPolicy,
    /// Restart Render after a stall this long, ms (default 2000).
    pub render_restart_after_ms: u32,
    /// Output stall → critical health, ms (default 100).
    pub output_stall_ms: u32,
    /// Output stall → restart Output thread, ms (default 5000).
    pub output_restart_after_ms: u32,
    /// Control stall → API answers `Busy`, ms (default 2000).
    pub control_stall_ms: u32,
    /// Audio stall → features stale, ms (default 500).
    pub audio_stall_ms: u32,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            render_stall: StallPolicy::Hold,
            render_restart_after_ms: 2000,
            output_stall_ms: 100,
            output_restart_after_ms: 5000,
            control_stall_ms: 2000,
            audio_stall_ms: 500,
        }
    }
}

/// Supervisor → engine notifications (health, status, restarts).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SupervisorEvent {
    /// A thread crossed its stall threshold.
    Stalled {
        /// Role.
        role: ThreadRole,
        /// Since.
        since: MonoNs,
    },
    /// A stalled thread recovered.
    Recovered {
        /// Role.
        role: ThreadRole,
        /// Stall duration.
        stalled_for: Duration,
    },
    /// Render was (or must be) restarted.
    RenderRestart {
        /// Restarts in the current window.
        count: u32,
    },
    /// Restart budget exhausted / second hang → process restart into safe mode.
    RequestSafeMode(SafeModeReason),
}

/// Sliding-window restart budget (01 §16.4: ≤ 3 restarts per 60 s).
#[derive(Clone, Debug)]
pub struct RestartBudget {
    window: Duration,
    max: usize,
    recent: VecDeque<MonoNs>,
}

impl RestartBudget {
    /// Budget of `max` restarts per `window`.
    #[must_use]
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            window,
            max,
            recent: VecDeque::with_capacity(max + 1),
        }
    }

    /// Spec default: 3 per 60 s.
    #[must_use]
    pub fn spec_default() -> Self {
        Self::new(3, Duration::from_secs(60))
    }

    /// Record a restart at `now`; returns `false` if the budget is exhausted (→ safe mode).
    pub fn record(&mut self, now: MonoNs) -> bool {
        let window_ns = u64::try_from(self.window.as_nanos()).unwrap_or(u64::MAX);
        while self
            .recent
            .front()
            .is_some_and(|t| now.0.saturating_sub(t.0) >= window_ns)
        {
            self.recent.pop_front();
        }
        self.recent.push_back(now);
        self.recent.len() < self.max
    }

    /// Restarts in the current window.
    #[must_use]
    pub fn count(&self) -> usize {
        self.recent.len()
    }
}

/// One boot record in `<state_dir>/boot.json` (last 8 kept).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootRecord {
    /// Unix ms at start.
    pub started_ms: u64,
    /// Exited cleanly.
    pub clean_exit: bool,
    /// Crash signature (panic location / GPU init marker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash_signature: Option<String>,
}

/// Crash-loop detector (01 §16.5).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootJournal {
    /// Newest last.
    pub boots: Vec<BootRecord>,
}

impl BootJournal {
    /// Boots kept.
    pub const KEEP: usize = 8;
    /// Window for crash-loop detection.
    pub const WINDOW_MS: u64 = 120_000;
    /// Unclean boots in the window that trigger safe mode.
    pub const THRESHOLD: usize = 3;

    /// Safe-mode decision at boot (before recording the current boot).
    #[must_use]
    pub fn safe_mode_reason(&self, now_ms: u64, requested: bool) -> Option<SafeModeReason> {
        let unclean: Vec<&BootRecord> = self
            .boots
            .iter()
            .filter(|b| now_ms.saturating_sub(b.started_ms) <= Self::WINDOW_MS && !b.clean_exit)
            .collect();
        if unclean.len() >= Self::THRESHOLD {
            let signature = unclean.last().and_then(|b| b.crash_signature.clone());
            return Some(SafeModeReason::CrashLoop { signature });
        }
        requested.then_some(SafeModeReason::Requested)
    }

    /// Append the current boot (unclean until [`BootJournal::mark_clean`]), keeping 8.
    pub fn push(&mut self, started_ms: u64) {
        self.boots.push(BootRecord {
            started_ms,
            clean_exit: false,
            crash_signature: None,
        });
        let excess = self.boots.len().saturating_sub(Self::KEEP);
        self.boots.drain(..excess);
    }

    /// Mark the newest boot clean (orderly shutdown).
    pub fn mark_clean(&mut self) {
        if let Some(b) = self.boots.last_mut() {
            b.clean_exit = true;
        }
    }

    /// Load `boot.json` (missing → empty).
    ///
    /// # Errors
    /// I/O or parse errors other than "not found".
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let _ = path;
        unimplemented!("owner: supervisor agent")
    }

    /// Write atomically (tmp + fsync + rename).
    ///
    /// # Errors
    /// I/O errors.
    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        let _ = path;
        unimplemented!("owner: supervisor agent")
    }
}

/// Default `boot.json` location under the state dir.
#[must_use]
pub fn boot_journal_path(state_dir: &Path) -> PathBuf {
    state_dir.join("boot.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_budget_three_per_minute() {
        let mut b = RestartBudget::spec_default();
        let s = 1_000_000_000;
        assert!(b.record(MonoNs(0)));
        assert!(b.record(MonoNs(10 * s)));
        assert!(
            !b.record(MonoNs(20 * s)),
            "third restart within 60 s exhausts the budget"
        );
        let mut b = RestartBudget::spec_default();
        assert!(b.record(MonoNs(0)));
        assert!(b.record(MonoNs(30 * s)));
        assert!(b.record(MonoNs(61 * s)), "first restart left the window");
    }

    #[test]
    fn crash_loop_detection() {
        let mut j = BootJournal::default();
        for t in [0, 10_000, 20_000] {
            j.push(t);
        }
        assert!(matches!(
            j.safe_mode_reason(30_000, false),
            Some(SafeModeReason::CrashLoop { .. })
        ));
        assert_eq!(j.safe_mode_reason(200_000, false), None);
        j.mark_clean();
        assert_eq!(
            j.safe_mode_reason(30_000, true),
            Some(SafeModeReason::Requested)
        );
        for t in 0..20 {
            j.push(t);
        }
        assert_eq!(j.boots.len(), BootJournal::KEEP);
    }
}
