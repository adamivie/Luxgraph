//! `preview_bus` (01 §9 C9, §10.8 "Production"), M1a owner key **api**.
//!
//! Render fills only taps that have subscribers (atomic bitmask [`PreviewTaps`]) into
//! preallocated [`PreviewFrame`]s exchanged through a triple buffer; the Preview thread reads
//! the latest, converts (linear → sRGB8 LUT), encodes (LXB1, lz4/delta) once per distinct
//! param set and pushes [`lux_api::StreamFrame`]s into each subscribing connection's sink at its
//! own rate.
#![allow(clippy::unimplemented)] // M1a skeleton: owner bodies are `unimplemented!("owner: …")`.

use std::sync::atomic::{AtomicU64, Ordering};

use lux_core::{Epoch, FrameIndex, MonoNs};

/// Tap selector (01 §10.8 pixels payload `tap`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PreviewTap {
    /// Master frame, linear.
    Master,
    /// Post-pipeline wire values.
    Wire,
    /// One mixer track's output (track index in the epoch's mixer program).
    Track(u16),
    /// Emitted light after the colour pipeline (07 R4).
    OutputLight,
}

impl PreviewTap {
    /// Bit in [`PreviewTaps`] (tracks share bits modulo 60 above the fixed taps).
    #[must_use]
    pub const fn bit(self) -> u64 {
        match self {
            Self::Master => 1,
            Self::Wire => 1 << 1,
            Self::OutputLight => 1 << 2,
            Self::Track(i) => 1 << (3 + (i as u64 % 61)),
        }
    }
}

/// Subscriber bitmask written by the Preview thread, read by Render each tick (Relaxed).
#[derive(Debug, Default)]
pub struct PreviewTaps(AtomicU64);

impl PreviewTaps {
    /// Current mask.
    #[must_use]
    pub fn load(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Replace the mask.
    pub fn store(&self, mask: u64) {
        self.0.store(mask, Ordering::Relaxed);
    }

    /// `true` if `tap` has subscribers.
    #[must_use]
    pub fn wants(&self, tap: PreviewTap) -> bool {
        self.load() & tap.bit() != 0
    }
}

/// One preview frame, preallocated at max pixel count for the epoch.
#[derive(Clone, Debug)]
pub struct PreviewFrame {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Tap.
    pub tap: PreviewTap,
    /// Valid pixels.
    pub len: u32,
    /// Output frozen / blacked out (LXB1 flag bit4).
    pub frozen: bool,
    /// Linear RGBA per pixel (PixelTable order).
    pub rgba: Box<[[f32; 4]]>,
}

impl PreviewFrame {
    /// Preallocate for `capacity` pixels.
    #[must_use]
    pub fn with_capacity(tap: PreviewTap, capacity: usize) -> Self {
        Self {
            epoch: Epoch::default(),
            frame: FrameIndex::default(),
            frame_time: MonoNs::default(),
            tap,
            len: 0,
            frozen: false,
            rgba: vec![[0.0; 4]; capacity].into_boxed_slice(),
        }
    }
}

/// Handle to the Preview thread.
#[derive(Debug)]
pub struct PreviewThread {
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PreviewThread {
    /// Spawn the Preview thread (`lux-preview`). Stream open/close requests arrive from Control.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn() -> std::io::Result<Self> {
        unimplemented!("owner: api agent")
    }

    /// Join.
    pub fn shutdown(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
