//! Send-time overlays of the Output scheduler (child module of `scheduler`, so it can reach
//! the package internals): the Render stall policy and emergency dim (04 §10.5), emergency
//! identify (04 §10.8), the [`OutputCmd`] handler and the `SO_SNDBUF` check (04 §11.3, W0424).
//!
//! Overlays never touch the latch: each packet body is transformed into a preallocated
//! scratch slot and that slot is sent, so a held frame is never dimmed twice.

use std::io;
use std::ops::Range;
use std::sync::atomic::Ordering;

use lux_core::Diagnostic;
use lux_core::rt::OutputOverrides;
use lux_core::rt::overrides::OverrideSnapshot;
use lux_core::time::{FrameIndex, MonoNs};

use super::{
    BATCH_MAX, Datagram, DeviceHealth, DeviceRt, DeviceTimingRt, EMPTY_DATAGRAM, OutputCounters,
    OutputRtPackage, OutputScheduler, SendCtx, UdpSender, send_all,
};
use crate::overlay::{
    DEFAULT_IDENTIFY_MAX, DimClasses, DimLut, FX_SCRATCH_BYTES, IdentifyTable, OutputCmd,
    OutputCmdReturn, StallFader, port_byte_range,
};

/// Returns parked when the return ring is full.
const PARKED_RETURNS: usize = 4;

/// Overlay state owned by the scheduler (preallocated at construction).
#[derive(Debug)]
pub(super) struct FxState {
    stall: StallFader,
    lut: DimLut,
    identify: IdentifyTable,
    identify_max: f32,
    /// `master_dim · stall_dim` of the current wake.
    scale: f32,
    scratch: Box<[[u8; FX_SCRATCH_BYTES]]>,
    parked: [Option<OutputCmdReturn>; PARKED_RETURNS],
}

/// What one device frame needs from the overlays.
#[derive(Debug)]
pub(super) struct DeviceFx<'a> {
    lut: Option<&'a [u8; 256]>,
    /// Device-relative byte range to blink, whether it is lit now, and the lit code.
    identify: Option<(Range<usize>, bool, u8)>,
    scratch: &'a mut [[u8; FX_SCRATCH_BYTES]],
}

impl FxState {
    pub(super) fn new() -> Self {
        Self {
            stall: StallFader::new(),
            lut: DimLut::new(),
            identify: IdentifyTable::default(),
            identify_max: DEFAULT_IDENTIFY_MAX,
            scale: 1.0,
            scratch: vec![[0u8; FX_SCRATCH_BYTES]; BATCH_MAX].into_boxed_slice(),
            parked: [const { None }; PARKED_RETURNS],
        }
    }

    /// Once per wake: runs the stall fader (publishing `stall_dim`), folds it into `ovr` and
    /// brings the dim LUT up to date for the active package's curve classes.
    pub(super) fn begin_wake(
        &mut self,
        overrides: &OutputOverrides,
        ovr: &mut OverrideSnapshot,
        now: MonoNs,
        classes: &DimClasses,
    ) {
        let sd = self.stall.update(ovr, now);
        if sd.to_bits() != ovr.stall_dim.to_bits() {
            overrides.set_stall_dim(sd);
        }
        ovr.stall_dim = sd;
        let scale = ovr.master_dim * sd;
        self.scale = if scale.is_nan() {
            0.0
        } else {
            scale.clamp(0.0, 1.0)
        };
        let _ = self.lut.update(classes, self.scale);
    }

    /// Combined dim of the current wake (0 = send the black template).
    pub(super) fn scale(&self) -> f32 {
        self.scale
    }

    /// Overlays for device `dev` of the active package, or `None` when its bytes go out
    /// unchanged.
    pub(super) fn device(
        &mut self,
        classes: &DimClasses,
        dev: usize,
        d: &DeviceRt,
        now: MonoNs,
    ) -> Option<DeviceFx<'_>> {
        let class = classes.class_of(dev);
        let identify = self.identify.get(d.plan.id).and_then(|e| {
            let len = d.latch.len();
            let range = match e.port {
                None => 0..len,
                Some(port) => {
                    let r = port_byte_range(&d.plan, port)?;
                    (r.start as usize).min(len)..(r.end as usize).min(len)
                }
            };
            let x = classes.exponent(class);
            let lit = self.identify_max.clamp(0.0, 1.0).powf(x) * 255.0 + 0.5;
            // `lit` is in [0.5, 255.5]; the saturating cast is the intended rounding.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let code = lit.clamp(0.0, 255.0) as u8;
            Some((range, e.lit(now), code))
        });
        let lut = (!self.lut.is_identity()).then(|| self.lut.table(class));
        if lut.is_none() && identify.is_none() {
            return None;
        }
        Some(DeviceFx {
            lut,
            identify,
            scratch: &mut self.scratch,
        })
    }

    fn park(&mut self, ret: OutputCmdReturn) {
        if let Some(slot) = self.parked.iter_mut().find(|s| s.is_none()) {
            *slot = Some(ret);
        } else {
            // Only bus replacements come back, at most one per Render restart; four parked
            // returns mean Control is not draining at all. Leak rather than drop on Output.
            lux_core::rt_log!(Error, "output: command return slots full; leaking one item");
            #[allow(clippy::mem_forget)] // documented 01 §7.6 overflow policy
            std::mem::forget(ret);
        }
    }
}

impl OutputScheduler {
    /// Applies one Control → Output command (01 §9 C14). RT-safe: items to drop are parked and
    /// handed back by [`Self::drain_returns`].
    pub fn apply_cmd(&mut self, cmd: OutputCmd, now: MonoNs) {
        match cmd {
            OutputCmd::Identify {
                controller,
                port,
                on,
            } => {
                if !self.fx.identify.set(controller, port, on, now) {
                    lux_core::rt_log!(Warn, "output: identify table full; request ignored");
                }
            }
            OutputCmd::IdentifyClearAll => self.fx.identify.clear(),
            OutputCmd::SetIdentifyMax(v) => {
                self.fx.identify_max = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
            }
            OutputCmd::ReplaceBus(mut bus) => {
                // Swap through the incoming box so the old reader rides back in the same
                // allocation: no allocation and no free on the Output thread.
                std::mem::swap(&mut self.bus, &mut *bus);
                self.fx.park(OutputCmdReturn::Bus(bus));
            }
        }
    }

    /// Hands parked command returns to `sink` without allocating; an item `sink` gives back
    /// stays parked and draining stops.
    pub fn drain_returns(
        &mut self,
        mut sink: impl FnMut(OutputCmdReturn) -> Result<(), OutputCmdReturn>,
    ) {
        for slot in &mut self.fx.parked {
            if let Some(r) = slot.take()
                && let Err(r) = sink(r)
            {
                *slot = Some(r);
                return;
            }
        }
    }

    /// Number of active identify overlays.
    #[must_use]
    pub fn identify_count(&self) -> usize {
        self.fx.identify.len()
    }
}

impl OutputRtPackage {
    /// Adds W0424 for every socket whose actual `SO_SNDBUF` (read back after the OS capped the
    /// request) is smaller than the largest burst it has to absorb: all FrameLocked devices on
    /// the socket fire together, plus the largest FreeRun device (04 §11.3).
    pub(super) fn check_send_buffers(&mut self) {
        self.check_send_buffers_with(UdpSender::send_buffer_size);
    }

    /// The W0424 check of [`Self::build`] against an explicit read-back of each socket's
    /// `SO_SNDBUF` (`actual`), replacing earlier W0424 findings. The OS floors and caps the
    /// requested size differently on every platform, so tests drive the check through this to
    /// raise (or not raise) W0424 the same way everywhere.
    pub fn check_send_buffers_with(&mut self, actual: impl Fn(&UdpSender) -> io::Result<usize>) {
        self.diagnostics.retain(|d| d.code != "W0424");
        for (si, sock) in self.sockets.iter().enumerate() {
            let mut locked = 0usize;
            let mut free_max = 0usize;
            let mut names = 0usize;
            for d in self.devices.iter().filter(|d| d.socket == Some(si)) {
                names += 1;
                let bytes: usize = d
                    .plan
                    .packets
                    .iter()
                    .map(|p| {
                        (p.hdr.end.saturating_sub(p.hdr.start)
                            + p.payload.end.saturating_sub(p.payload.start))
                            as usize
                    })
                    .sum();
                match d.plan.timing {
                    DeviceTimingRt::FrameLocked { .. } => locked += bytes,
                    DeviceTimingRt::FreeRun { .. } => free_max = free_max.max(bytes),
                }
            }
            let burst = locked + free_max;
            if names == 0 || burst == 0 {
                continue;
            }
            match actual(sock) {
                Ok(actual) if actual < burst => self.diagnostics.push(
                    Diagnostic::warning(
                        "W0424",
                        format!(
                            "socket {} has a send buffer of {actual} bytes, smaller than its largest \
                             burst of {burst} bytes; packets may be dropped (raise \
                             net.core.wmem_max on Linux; `lux-engine doctor` shows the limit)",
                            sock.local_addr()
                                .map_or_else(|_| "?".to_owned(), |a| a.to_string())
                        ),
                    )
                    .with_epoch(self.epoch),
                ),
                // A socket whose buffer size cannot be read back is not warned about: the
                // send path still counts EAGAIN drops per device (O4).
                Ok(_) | Err(_) => {}
            }
        }
    }
}

/// Like `send_device`, but every packet body goes through `fx` (dim LUT, identify blink) into
/// a scratch slot first. The source is the latch, or the black template when `src_black`
/// (a content frame flagged black). Bodies larger than a scratch slot are sent as the black
/// template.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_device_fx(
    d: &mut DeviceRt,
    sock: &UdpSender,
    frame: FrameIndex,
    now: MonoNs,
    src_black: bool,
    counters: &OutputCounters,
    health: Option<&DeviceHealth>,
    fx: DeviceFx<'_>,
) {
    let cx = SendCtx {
        frame,
        now,
        terminating: false,
    };
    let DeviceFx {
        lut,
        identify,
        scratch,
    } = fx;
    let plan = &*d.plan;
    let n = plan.packets.len();
    let mut i = 0;
    while i < n {
        let end = (i + BATCH_MAX).min(n);
        for p in &plan.packets[i..end] {
            if let Some(h) = d.hdrs.get_mut(p.hdr.start as usize..p.hdr.end as usize) {
                plan.protocol.patch(h, p, &mut d.seq, &cx);
            }
        }
        // Phase 1: transform the bodies into scratch slots.
        let mut lens = [usize::MAX; BATCH_MAX];
        for (j, p) in plan.packets[i..end].iter().enumerate() {
            let r = p.payload.start as usize..p.payload.end as usize;
            let source: &[u8] = if src_black { &plan.black } else { &d.latch };
            let (Some(src), Some(slot)) = (source.get(r.clone()), scratch.get_mut(j)) else {
                continue;
            };
            if src.len() > FX_SCRATCH_BYTES {
                continue; // sent as black below
            }
            let dst = &mut slot[..src.len()];
            dst.copy_from_slice(src);
            if let Some((ir, lit, code)) = &identify {
                let lo = ir.start.max(r.start);
                let hi = ir.end.min(r.end);
                if lo < hi {
                    let blk = plan.black.get(lo..hi);
                    let out = &mut dst[lo - r.start..hi - r.start];
                    match (*lit, blk) {
                        (true, _) => out.fill(*code),
                        (false, Some(b)) => out.copy_from_slice(b),
                        (false, None) => out.fill(0),
                    }
                }
            }
            if let Some(t) = lut {
                for b in dst.iter_mut() {
                    *b = t[usize::from(*b)];
                }
            }
            lens[j] = src.len();
        }
        // Phase 2: send.
        let mut dg = [EMPTY_DATAGRAM; BATCH_MAX];
        let mut m = 0;
        for (j, p) in plan.packets[i..end].iter().enumerate() {
            let r = p.payload.start as usize..p.payload.end as usize;
            let body: Option<&[u8]> = if lens[j] == usize::MAX {
                plan.black.get(r)
            } else {
                scratch.get(j).map(|s| &s[..lens[j]])
            };
            let (Some(header), Some(body)) =
                (d.hdrs.get(p.hdr.start as usize..p.hdr.end as usize), body)
            else {
                continue;
            };
            dg[m] = Datagram {
                dest: plan.packet_dest(i + j),
                header,
                payload: body,
            };
            m += 1;
        }
        send_all(sock, &dg[..m], counters, health);
        i = end;
    }
    if let Some(h) = health {
        h.last_send_ns.store(now.0, Ordering::Relaxed);
    }
}
