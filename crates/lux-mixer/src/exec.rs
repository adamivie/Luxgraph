//! CPU mixer execution (05 §4.5). RT code: zero allocation, no locks, no I/O.
//!
//! Per frame [`MixerRt::run_with`]:
//! 1. resolves every strip's live values and the solo/mute/flash masks (05 §4.2, §16.4);
//! 2. advances clip launches on the quantize grid (05-14);
//! 3. interprets the op list (see `program`): inaudible strips are not evaluated (unless
//!    `evaluate_when_muted`), empty frames are skipped, `Composite` fuses gain, post sends, the
//!    blend and the meter;
//! 4. runs the master epilogue: grand master → fade to black → flash → sanitize (09 D7: there
//!    is no limiter stage).

use std::sync::Arc;

use lux_core::rt::SlotState;
use lux_core::rt_log;
use lux_graph::{FrameMut, FrameRef};
use lux_render::Frame;
use lux_render::blend::{blend, copy, scale};

use crate::meters::{MeterBlock, StripMeter};
use crate::program::{
    EpilogueStage, FrameSlot, MASTER_EPILOGUE, MixOp, MixerProgram, Src, StripKind, StripValues,
    read_slot,
};
use crate::routing::SendTap;
use crate::solo::{SoloMasks, StripBits, resolve};

/// Largest colour value a frame may carry (02 §3.8 `FRAME_MAX`, HDR headroom).
pub const FRAME_MAX: f32 = 64.0;

/// Supplies the frames of graph instances for one Render tick.
///
/// Implemented by the engine over its `GraphRuntime`s (`runtimes[i].eval(fx, store, pool)`).
/// The returned frame borrows the source; the mixer finishes with it before asking for the
/// next instance, which lets it alias the instance's output without a copy (05 §4.4).
pub trait TrackSource {
    /// Evaluates graph instance `instance` and returns its output (premultiplied, `len` equal
    /// to the stage pixel count). `None` = nothing / black (unknown instance, faulted graph).
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>>;

    /// Runs insert effect instance `instance` (an `Effect` graph, Frame → Frame) on `input`,
    /// writing **every** pixel of `out`. Returns `false` if the effect produced nothing
    /// (unknown or faulted instance, no Frame input support), in which case the insert passes
    /// its input through (05 §6.2). The default implementation has no effects.
    fn eval_insert(&mut self, instance: u32, input: FrameRef<'_>, out: &mut FrameMut<'_>) -> bool {
        let _ = (instance, input, out);
        false
    }
}

/// Observer of strip outputs (track preview taps, 07 §12.3): called with a strip's frame
/// after its inserts and scope, right before it is blended into its destination, with the
/// gain the blend applies (opacity × intensity). RT: implementations must not allocate.
pub trait StripTap {
    /// `true` if `strip`'s frame is wanted this frame (skips the call otherwise).
    fn wants(&self, strip: u16) -> bool;

    /// The output of `strip` (premultiplied, stage pixel count) and its blend gain.
    fn strip(&mut self, strip: u16, frame: FrameRef<'_>, gain: f32);
}

/// A [`StripTap`] that wants nothing.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoTap;

impl StripTap for NoTap {
    fn wants(&self, _strip: u16) -> bool {
        false
    }

    fn strip(&mut self, _strip: u16, _frame: FrameRef<'_>, _gain: f32) {}
}

/// Pre-rendered frames indexed by instance (tests, offline tools).
impl TrackSource for &[Frame] {
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
        self.get(usize::try_from(instance).ok()?).map(Frame::view)
    }
}

/// Transport state the mixer needs for quantized launches (06 `TransportSnapshot`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TransportCx {
    /// Beat position (quarter notes) at this frame.
    pub beat: f64,
    /// The transport is playing (beat time advances).
    pub playing: bool,
    /// Time signature numerator.
    pub time_sig_num: u8,
    /// Time signature denominator.
    pub time_sig_den: u8,
}

/// Per-frame context of [`MixerRt::run_with`].
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct MixCx {
    /// Seconds since the previous frame (`None`: ramps such as fade to black are instant).
    pub dt_s: Option<f32>,
    /// Transport (`None`: quantized launches happen immediately).
    pub transport: Option<TransportCx>,
}

/// Launch state of one content strip (values are slot + 1, 0 = stopped).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PlayState {
    /// Playing slot + 1.
    pub playing: u16,
    /// Last requested raw value seen.
    pub requested: u16,
    /// A launch waiting for its grid line: `(value, beat)`.
    pub pending: Option<(u16, f64)>,
    init: bool,
}

/// Mixer runtime state: the program plus its preallocated frames, masks and meters. Built per
/// epoch on the compile side, moved to Render in the `ShowSwap`.
#[derive(Debug)]
pub struct MixerRt {
    program: Arc<MixerProgram>,
    frames: Box<[Frame]>,
    /// Per frame: holds transparent black that has not been written yet (zeroed lazily).
    empty: Box<[bool]>,
    /// Zero-length frame swapped in while a mixer-owned frame is read as a source.
    spare: Option<Frame>,
    /// Index of the output frame (always `< frames.len()`).
    out: usize,
    values: Box<[StripValues]>,
    masks: SoloMasks,
    play: Box<[PlayState]>,
    meters: MeterBlock,
    ftb_gain: f32,
    ftb_init: bool,
}

impl MixerRt {
    /// Preallocates `program.frames` frames (at least one) of `pixels` pixels plus all per-strip
    /// state. Allocates; call on the compile side.
    #[must_use]
    pub fn new(program: Arc<MixerProgram>, pixels: usize) -> Self {
        let n = usize::from(program.frames).max(1);
        let frames: Box<[Frame]> = (0..n).map(|_| Frame::new(pixels)).collect();
        let out = if program.out.index() < n {
            program.out.index()
        } else {
            0
        };
        let strips = program.strips.len();
        Self {
            values: program.strips.iter().map(|s| s.doc).collect(),
            play: vec![PlayState::default(); strips].into_boxed_slice(),
            meters: MeterBlock::new(strips),
            empty: vec![true; n].into_boxed_slice(),
            spare: Some(Frame::new(0)),
            program,
            frames,
            out,
            masks: SoloMasks::default(),
            ftb_gain: 1.0,
            ftb_init: false,
        }
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Arc<MixerProgram> {
        &self.program
    }

    /// Pixel count of the mixer's frames.
    #[must_use]
    pub fn pixels(&self) -> usize {
        self.frames.first().map_or(0, Frame::len)
    }

    /// The output frame as left by the last [`run`](Self::run) (transparent black before).
    #[must_use]
    pub fn output(&self) -> FrameRef<'_> {
        self.out_frame().view()
    }

    /// Meters of the last frame (05 §6.4).
    #[must_use]
    pub fn meters(&self) -> &MeterBlock {
        &self.meters
    }

    /// Solo/mute masks of the last frame.
    #[must_use]
    pub fn masks(&self) -> &SoloMasks {
        &self.masks
    }

    /// Launch state of `strip` (content strips; default state otherwise).
    #[must_use]
    pub fn play_state(&self, strip: u16) -> PlayState {
        self.play
            .get(usize::from(strip))
            .copied()
            .unwrap_or_default()
    }

    /// Current fade-to-black gain (1 = no fade).
    #[must_use]
    pub fn ftb_gain(&self) -> f32 {
        self.ftb_gain
    }

    fn out_frame(&self) -> &Frame {
        // `new` guarantees `out < frames.len()` and `frames` is never empty.
        &self.frames[self.out]
    }

    /// [`run_with`](Self::run_with) without transport or frame time: launches are immediate
    /// and fades instant (M0 entry point, tests, offline tools).
    pub fn run(&mut self, slots: &[SlotState], tracks: &mut dyn TrackSource) -> FrameRef<'_> {
        self.run_with(&MixCx::default(), slots, tracks)
    }

    /// Runs the op list for one frame and returns the master output: linear, premultiplied,
    /// scaled by `/master/intensity` and the fade-to-black gain, flashed, sanitized (colour in
    /// `[0, FRAME_MAX]`, α in `[0, 1]`). RT-safe: no allocation, no locks.
    ///
    /// Sources whose length differs from the mixer's frames are dropped and logged
    /// (`rt_log!`).
    pub fn run_with(
        &mut self,
        cx: &MixCx,
        slots: &[SlotState],
        tracks: &mut dyn TrackSource,
    ) -> FrameRef<'_> {
        self.run_tapped(cx, slots, tracks, &mut NoTap)
    }

    /// [`run_with`](Self::run_with) that also hands every wanted strip's output to `taps`
    /// (track preview taps). RT-safe: no allocation, no locks.
    pub fn run_tapped(
        &mut self,
        cx: &MixCx,
        slots: &[SlotState],
        tracks: &mut dyn TrackSource,
        taps: &mut dyn StripTap,
    ) -> FrameRef<'_> {
        self.update(cx, slots);
        let program = Arc::clone(&self.program);
        let program = &*program;
        if program.master.meters {
            self.meters.reset();
        }
        let ops = &program.ops;
        let mut pc = 0;
        while let Some(&op) = ops.get(pc) {
            pc += 1;
            match op {
                MixOp::Clear { acc } => {
                    if let Some(e) = self.empty.get_mut(acc.index()) {
                        *e = true;
                    }
                }
                MixOp::EvalTrack { strip, out } => {
                    // The ops of this strip that read the live source.
                    let mut end = pc;
                    if out == Src::Live {
                        while ops.get(end).is_some_and(|o| {
                            o.strip() == Some(strip)
                                && matches!(o, MixOp::SendsPre { .. } | MixOp::Composite { .. })
                        }) {
                            end += 1;
                        }
                    }
                    self.eval_track(program, slots, tracks, taps, strip, out, &ops[pc..end]);
                    pc = end;
                }
                MixOp::Scope { strip, io, scope } => self.scope(program, strip, io, scope),
                MixOp::Inserts { strip, io, tmp } => {
                    self.inserts(program, slots, tracks, strip, io, tmp);
                }
                MixOp::SendsPre {
                    strip,
                    src: Src::Frame(f),
                } => self.with_frame_src(f, |rt, src| rt.sends_pre(program, slots, strip, src)),
                MixOp::Composite {
                    strip,
                    src: Src::Frame(f),
                    dst,
                } => self.with_frame_src(f, |rt, src| {
                    rt.composite(program, slots, taps, strip, src, dst);
                }),
                // A live read without its EvalTrack (not emitted by the compiler): no source.
                MixOp::SendsPre { .. } | MixOp::Composite { .. } => {}
                MixOp::MasterOut { strip, acc } => self.master_out(program, strip, acc),
            }
        }
        self.out_frame().view()
    }

    /// The per-frame control step of [`run_with`](Self::run_with) without any pixel work:
    /// resolves every strip's live values and the solo/mute/flash masks, advances clip
    /// launches on the transport grid and steps the fade-to-black ramp. The GPU mixer calls
    /// this and then reads [`values`](Self::values), [`masks`](Self::masks),
    /// [`playing_instance`](Self::playing_instance) and [`ftb_gain`](Self::ftb_gain).
    /// RT-safe.
    pub fn update(&mut self, cx: &MixCx, slots: &[SlotState]) {
        let program = Arc::clone(&self.program);
        let program = &*program;
        self.resolve_values(program, slots);
        self.advance_launches(program, cx, slots);
        self.step_ftb(program, cx, slots);
    }

    /// Live values of every strip as of the last [`update`](Self::update).
    #[must_use]
    pub fn values(&self) -> &[StripValues] {
        &self.values
    }

    /// Graph instance strip `strip` plays as of the last [`update`](Self::update) (`None`:
    /// stopped, or not a content strip).
    #[must_use]
    pub fn playing_instance(&self, strip: u16) -> Option<u32> {
        let s = self.program.strips.get(usize::from(strip))?;
        let playing = self.play.get(usize::from(strip)).map_or(0, |st| st.playing);
        s.play.as_ref()?.instance(playing)
    }

    /// Fade to black (05 §16.3): the gain ramps 1 → 0 over `ftb_time_s` while held and back
    /// on release; the first frame of an epoch adopts the target (no ramp after a recompile
    /// is better than a visible dip). Without a frame time the fade is a cut.
    fn step_ftb(&mut self, program: &MixerProgram, cx: &MixCx, slots: &[SlotState]) {
        let m = &program.master;
        let held = read_slot(slots, m.slot_ftb).is_some_and(|x| x >= 0.5);
        let target = if held { 0.0 } else { 1.0 };
        self.ftb_gain = match cx.dt_s {
            Some(dt) if self.ftb_init && m.ftb_time_s > 0.0 && dt.is_finite() && dt > 0.0 => {
                let step = dt / m.ftb_time_s;
                if self.ftb_gain < target {
                    (self.ftb_gain + step).min(target)
                } else {
                    (self.ftb_gain - step).max(target)
                }
            }
            _ => target,
        };
        self.ftb_init = true;
    }

    fn resolve_values(&mut self, program: &MixerProgram, slots: &[SlotState]) {
        let mut mute = StripBits::default();
        let mut solo = StripBits::default();
        let mut flash = StripBits::default();
        let mut any_track_flash = false;
        for (i, (s, v)) in program
            .strips
            .iter()
            .zip(self.values.iter_mut())
            .enumerate()
        {
            *v = s.resolve(slots);
            let Ok(i) = u16::try_from(i) else { break };
            mute.assign(i, v.mute);
            solo.assign(i, v.solo);
            if s.kind != StripKind::Master {
                flash.assign(i, v.flash);
                any_track_flash |= v.flash;
            }
        }
        // Solo flash (05 §16.4 FullOnSolo): while any track flash is held, the flashed strips
        // act as the solo set.
        let solo = if program.master.flash_solo && any_track_flash {
            flash
        } else {
            solo
        };
        self.masks = resolve(program, &mute, &solo, &program.routing.solo_safe);
    }

    fn advance_launches(&mut self, program: &MixerProgram, cx: &MixCx, slots: &[SlotState]) {
        for (strip, st) in program.strips.iter().zip(self.play.iter_mut()) {
            let Some(play) = &strip.play else { continue };
            let raw = read_slot(slots, play.slot_launch)
                .filter(|x| x.is_finite() && *x >= 0.0)
                .map_or(play.default_value, |x| {
                    x.round().min(f32::from(u16::MAX)) as u16
                });
            if !st.init {
                // First frame of the epoch: adopt the live request without quantizing (a
                // recompile must not delay what is already playing).
                st.init = true;
                st.requested = raw;
                st.playing = play.normalize(raw).unwrap_or(play.default_value);
                st.pending = None;
                continue;
            }
            if raw != st.requested {
                st.requested = raw;
                match play.normalize(raw) {
                    None => {}
                    Some(v) if v == st.playing => st.pending = None,
                    Some(v) => {
                        let grid = cx.transport.and_then(|t| {
                            play.quantize
                                .grid_beats(t.time_sig_num, t.time_sig_den)
                                .map(|g| (t, g))
                        });
                        match grid {
                            Some((t, g)) => {
                                let at = ((t.beat / g) - 1.0e-9).ceil() * g;
                                st.pending = Some((v, at));
                            }
                            None => {
                                st.playing = v;
                                st.pending = None;
                            }
                        }
                    }
                }
            }
            if let (Some((v, at)), Some(t)) = (st.pending, cx.transport)
                && t.playing
                && t.beat >= at - 1.0e-9
            {
                st.playing = v;
                st.pending = None;
            }
        }
    }

    /// Calls `op` with the mixer-owned frame `f` as a read-only source while every other
    /// frame stays writable: the frame is swapped with the zero-length spare for the duration
    /// (pointer swaps only, no allocation). Empty frames have nothing to read.
    fn with_frame_src(&mut self, f: FrameSlot, op: impl FnOnce(&mut Self, FrameRef<'_>)) {
        let i = f.index();
        if i >= self.frames.len() || self.empty.get(i).is_none_or(|e| *e) {
            return;
        }
        let Some(mut holder) = self.spare.take() else {
            return;
        };
        std::mem::swap(&mut self.frames[i], &mut holder);
        op(self, holder.view());
        std::mem::swap(&mut self.frames[i], &mut holder);
        self.spare = Some(holder);
    }

    /// Ensures `slot` holds a valid accumulator to blend into (zeroed on first write).
    fn touch(&mut self, slot: FrameSlot) -> Option<&mut Frame> {
        let i = slot.index();
        let f = self.frames.get_mut(i)?;
        if let Some(e) = self.empty.get_mut(i)
            && *e
        {
            f.clear();
            *e = false;
        }
        Some(f)
    }

    fn gains(&self, strip: u16) -> (f32, f32) {
        let v = self
            .values
            .get(usize::from(strip))
            .copied()
            .unwrap_or_default();
        if v.flash {
            (1.0, 1.0)
        } else {
            (v.opacity, v.intensity)
        }
    }

    fn eval_track(
        &mut self,
        program: &MixerProgram,
        slots: &[SlotState],
        tracks: &mut dyn TrackSource,
        taps: &mut dyn StripTap,
        strip: u16,
        out: Src,
        block: &[MixOp],
    ) {
        let Some(s) = program.strips.get(usize::from(strip)) else {
            return;
        };
        let active = self.masks.active.get(strip);
        let instance = s
            .play
            .as_ref()
            .and_then(|p| p.instance(self.play.get(usize::from(strip)).map_or(0, |st| st.playing)));
        let pixels = self.pixels();
        let wanted = active || s.evaluate_when_muted;
        let out_frame = match out {
            Src::Frame(f) => {
                if let Some(e) = self.empty.get_mut(f.index()) {
                    *e = true;
                }
                Some(f)
            }
            Src::Live => None,
        };
        let (true, Some(inst)) = (wanted, instance) else {
            return;
        };
        let Some(src) = tracks.eval(inst) else {
            return;
        };
        if src.len() != pixels {
            rt_log!(
                Warn,
                "mixer: strip {} source has {} px, expected {}; dropped",
                strip,
                src.len(),
                pixels
            );
            return;
        }
        if !active {
            // Evaluated only to keep stateful graphs warm.
            return;
        }
        match out_frame {
            Some(f) => {
                if let Some(dst) = self.frames.get_mut(f.index()) {
                    copy(&mut dst.view_mut(), src);
                    self.empty[f.index()] = false;
                }
            }
            None => {
                for op in block {
                    match *op {
                        MixOp::SendsPre { .. } => self.sends_pre(program, slots, strip, src),
                        MixOp::Composite { dst, .. } => {
                            self.composite(program, slots, taps, strip, src, dst);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn scope(&mut self, program: &MixerProgram, strip: u16, io: FrameSlot, scope: u16) {
        if !self.masks.active.get(strip) || self.empty.get(io.index()).is_none_or(|e| *e) {
            return;
        }
        let Some(mask) = program.routing.scopes.get(usize::from(scope)) else {
            return;
        };
        let Some(f) = self.frames.get_mut(io.index()) else {
            return;
        };
        let w = &*mask.weights;
        if w.len() != f.len() {
            // A scope never leaks (05 §6.1): an unusable mask silences the strip. The compile
            // rejects such masks (`MixerCompileCx::pixels`), so this is defensive only.
            rt_log!(
                Warn,
                "mixer: scope {} has {} weights for {} px; strip {} silenced",
                scope,
                w.len(),
                f.len(),
                strip
            );
            if let Some(e) = self.empty.get_mut(io.index()) {
                *e = true;
            }
            return;
        }
        let v = f.view_mut();
        for p in [v.r, v.g, v.b, v.w, v.a] {
            for (x, k) in p.iter_mut().zip(w) {
                *x *= *k;
            }
        }
    }

    fn inserts(
        &mut self,
        program: &MixerProgram,
        slots: &[SlotState],
        tracks: &mut dyn TrackSource,
        strip: u16,
        io: FrameSlot,
        tmp: FrameSlot,
    ) {
        if !self.masks.active.get(strip) || self.empty.get(io.index()).is_none_or(|e| *e) {
            return;
        }
        let Some(s) = program.strips.get(usize::from(strip)) else {
            return;
        };
        let Some(chain) = program.routing.inserts.get(s.inserts.range()) else {
            return;
        };
        let Some((io_f, tmp_f)) = pair_mut(&mut self.frames, io.index(), tmp.index()) else {
            return;
        };
        for ins in chain {
            let (bypass, mix) = ins.values(slots);
            let Some(inst) = ins.instance else { continue };
            if bypass {
                continue;
            }
            let ok = tracks.eval_insert(inst, io_f.view(), &mut tmp_f.view_mut());
            if ok {
                lerp_into(&mut io_f.view_mut(), tmp_f.view(), mix);
            }
        }
    }

    fn sends_pre(
        &mut self,
        program: &MixerProgram,
        slots: &[SlotState],
        strip: u16,
        src: FrameRef<'_>,
    ) {
        if !self.masks.active.get(strip) {
            return;
        }
        let Some(s) = program.strips.get(usize::from(strip)) else {
            return;
        };
        let Some(sends) = program.routing.sends.get(s.sends.range()) else {
            return;
        };
        for send in sends.iter().filter(|x| x.tap == SendTap::Pre) {
            let amount = send.amount(slots);
            if amount <= 0.0 {
                continue;
            }
            if let Some(bus) = self.touch(send.frame) {
                blend(send.kernel(), &mut bus.view_mut(), src, amount, 1.0);
            }
        }
    }

    fn composite(
        &mut self,
        program: &MixerProgram,
        slots: &[SlotState],
        taps: &mut dyn StripTap,
        strip: u16,
        src: FrameRef<'_>,
        dst: FrameSlot,
    ) {
        let Some(s) = program.strips.get(usize::from(strip)) else {
            return;
        };
        let (o, i) = self.gains(strip);
        if src.len() != self.pixels() {
            return;
        }
        if taps.wants(strip) {
            taps.strip(strip, src, o * i);
        }
        if self.masks.active.get(strip)
            && o > 0.0
            && let Some(sends) = program.routing.sends.get(s.sends.range())
        {
            for send in sends.iter().filter(|x| x.tap == SendTap::Post) {
                let amount = send.amount(slots);
                if amount <= 0.0 {
                    continue;
                }
                if let Some(bus) = self.touch(send.frame) {
                    blend(send.kernel(), &mut bus.view_mut(), src, o * amount, i);
                }
            }
        }
        if !self.masks.contributes.get(strip) {
            return;
        }
        if program.master.meters
            && let Some(m) = self.meters.strips.get_mut(usize::from(strip))
        {
            *m = StripMeter::measure(src).scaled(o * i);
        }
        if o <= 0.0 {
            // A zero-opacity source is the identity for every mode.
            return;
        }
        let mode = self
            .values
            .get(usize::from(strip))
            .map_or(s.doc.blend, |v| v.blend);
        if let Some(d) = self.touch(dst) {
            blend(mode, &mut d.view_mut(), src, o, i);
        }
    }

    fn master_out(&mut self, program: &MixerProgram, strip: u16, acc: FrameSlot) {
        let m = &program.master;
        let v = self
            .values
            .get(usize::from(strip))
            .copied()
            .unwrap_or_default();
        let gain = v.intensity * self.ftb_gain;
        let flash = (v.flash && m.flash_level > 0.0).then_some((m.flash_color, m.flash_level));
        let meters = m.meters;
        let Some(f) = self.touch(acc) else { return };
        let pre = meters.then(|| StripMeter::measure(f.view()));
        epilogue(&mut f.view_mut(), gain, flash);
        let post = meters.then(|| StripMeter::measure(f.view()));
        if let (Some(pre), Some(post)) = (pre, post) {
            self.meters.master_pre = pre;
            self.meters.master_post = post;
        }
    }
}

/// Two distinct frames mutably (`None` if `a == b` or out of range).
fn pair_mut(frames: &mut [Frame], a: usize, b: usize) -> Option<(&mut Frame, &mut Frame)> {
    if a == b || a >= frames.len() || b >= frames.len() {
        return None;
    }
    if a < b {
        let (lo, hi) = frames.split_at_mut(b);
        Some((&mut lo[a], &mut hi[0]))
    } else {
        let (lo, hi) = frames.split_at_mut(a);
        Some((&mut hi[0], &mut lo[b]))
    }
}

/// `dst = dst + (src − dst)·t` on all five planes (premultiplied dry/wet, 05 §6.2).
fn lerp_into(dst: &mut FrameMut<'_>, src: FrameRef<'_>, t: f32) {
    if t <= 0.0 {
        return;
    }
    if t >= 1.0 {
        copy(dst, src);
        return;
    }
    for (d, s) in [
        (&mut *dst.r, src.r),
        (&mut *dst.g, src.g),
        (&mut *dst.b, src.b),
        (&mut *dst.w, src.w),
        (&mut *dst.a, src.a),
    ] {
        for (x, y) in d.iter_mut().zip(s) {
            *x += (*y - *x) * t;
        }
    }
}

/// Clamps to `[0, max]` with NaN → 0 (`f32::clamp` would keep NaN).
#[inline]
fn clamp_nan0(x: f32, max: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(0.0, max) }
}

/// Master sanitize epilogue (05 §5.7, 02 §3.8): NaN → 0, colour clamped to `[0, FRAME_MAX]`
/// (+Inf → `FRAME_MAX`), α clamped to `[0, 1]`.
pub fn sanitize(f: &mut FrameMut<'_>) {
    for p in [&mut *f.r, &mut *f.g, &mut *f.b, &mut *f.w] {
        for x in p.iter_mut() {
            *x = clamp_nan0(*x, FRAME_MAX);
        }
    }
    for x in f.a.iter_mut() {
        *x = clamp_nan0(*x, 1.0);
    }
}

/// Master flash layer (05 §16.4): Normal-over of the opaque `color` at opacity `level`.
pub fn flash_layer(f: &mut FrameMut<'_>, color: [f32; 4], level: f32) {
    if level <= 0.0 {
        return;
    }
    let keep = 1.0 - level;
    for (p, c) in [&mut *f.r, &mut *f.g, &mut *f.b, &mut *f.w]
        .into_iter()
        .zip(color)
    {
        let add = c * level;
        for x in p.iter_mut() {
            *x = *x * keep + add;
        }
    }
    for x in f.a.iter_mut() {
        *x = *x * keep + level;
    }
}

/// Applies the master epilogue stages to `f` in [`MASTER_EPILOGUE`] order. `gain` is the grand
/// master times the fade-to-black gain: both are colour-only multiplies, fused into one pass at
/// the `GrandMaster` stage.
fn epilogue(f: &mut FrameMut<'_>, gain: f32, flash: Option<([f32; 4], f32)>) {
    for stage in MASTER_EPILOGUE {
        match stage {
            // Grand master and fade-to-black are one multiply (`gain` is their product).
            EpilogueStage::GrandMaster => {
                if gain != 1.0 {
                    scale(f, gain);
                }
            }
            EpilogueStage::FadeToBlack => {}
            EpilogueStage::Flash => {
                if let Some((color, level)) = flash {
                    flash_layer(f, color, level);
                }
            }
            EpilogueStage::Sanitize => sanitize(f),
        }
    }
}
