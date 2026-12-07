//! CPU mixer execution (05 §4.5, M0 subset). RT code: zero allocation, no locks, no I/O.

use std::sync::Arc;

use lux_core::rt::SlotState;
use lux_core::rt_log;
use lux_graph::{FrameMut, FrameRef};
use lux_render::Frame;
use lux_render::blend::{blend, scale};

use crate::program::{FrameSlot, MixOp, MixerProgram};

/// Largest colour value a frame may carry (02 §3.8 `FRAME_MAX`, HDR headroom).
pub const FRAME_MAX: f32 = 64.0;

/// Supplies the output frame of a graph instance for one Render tick.
///
/// Implemented by the engine over its `GraphRuntime`s (`runtimes[i].eval(fx, store, pool)`).
/// The returned frame borrows the source; the mixer composites it before asking for the next
/// instance, which lets it alias the instance's output without a copy (05 §4.4).
pub trait TrackSource {
    /// Evaluates graph instance `instance` and returns its output (premultiplied, `len` equal
    /// to the stage pixel count). `None` = nothing / black (unknown instance, faulted graph).
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>>;
}

/// Pre-rendered frames indexed by instance (tests, offline tools).
impl TrackSource for &[Frame] {
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
        self.get(usize::try_from(instance).ok()?).map(Frame::view)
    }
}

/// Mixer runtime state: the program plus its preallocated frames. Built per epoch on the
/// compile thread, moved to Render in the `ShowSwap`.
#[derive(Debug)]
pub struct MixerRt {
    program: Arc<MixerProgram>,
    frames: Box<[Frame]>,
    /// Index of the output frame (always `< frames.len()`).
    out: usize,
}

impl MixerRt {
    /// Preallocates `program.frames` frames (at least one) of `pixels` pixels. Allocates; call
    /// on the compile side.
    #[must_use]
    pub fn new(program: Arc<MixerProgram>, pixels: usize) -> Self {
        let n = usize::from(program.frames).max(1);
        let frames: Box<[Frame]> = (0..n).map(|_| Frame::new(pixels)).collect();
        let out = if program.out.index() < n {
            program.out.index()
        } else {
            0
        };
        Self {
            program,
            frames,
            out,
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

    fn out_frame(&self) -> &Frame {
        // `new` guarantees `out < frames.len()` and `frames` is never empty.
        &self.frames[self.out]
    }

    /// Runs the op list for one frame and returns the master output: linear, premultiplied,
    /// scaled by `/master/intensity` and sanitized (colour in `[0, FRAME_MAX]`, α in `[0, 1]`).
    /// RT-safe: no allocation, no locks.
    ///
    /// Per content strip (05 §4.5, §5.2): muted strips are neither evaluated nor composited;
    /// otherwise the source is blended into the accumulator with `blend(mode, acc, src,
    /// opacity, intensity)`, skipped when opacity is 0 (a zero-opacity source is the identity
    /// for every mode). Sources whose length differs from the mixer's frames are dropped and
    /// logged (`rt_log!`).
    pub fn run(&mut self, slots: &[SlotState], tracks: &mut dyn TrackSource) -> FrameRef<'_> {
        let program = &*self.program;
        let frames = &mut self.frames;
        let ops = &program.ops;
        let mut pc = 0;
        while let Some(&op) = ops.get(pc) {
            pc += 1;
            match op {
                MixOp::Clear { acc } => {
                    if let Some(f) = frame_mut(frames, acc) {
                        f.clear();
                    }
                }
                MixOp::EvalTrack { strip } => {
                    let values = program
                        .strips
                        .get(usize::from(strip))
                        .map(|s| (s.resolve(slots), s.instance));
                    let src = match values {
                        Some((v, Some(inst))) if !v.mute => tracks.eval(inst).map(|f| (v, f)),
                        _ => None,
                    };
                    // The source lives for the Composite ops of this strip that follow.
                    while let Some(&MixOp::Composite { strip: s, dst }) = ops.get(pc) {
                        if s != strip {
                            break;
                        }
                        pc += 1;
                        let Some((v, src)) = src else { continue };
                        if v.opacity <= 0.0 {
                            continue;
                        }
                        let Some(dst) = frame_mut(frames, dst) else {
                            continue;
                        };
                        if src.len() != dst.len() {
                            rt_log!(
                                Warn,
                                "mixer: strip {} source has {} px, expected {}; dropped",
                                strip,
                                src.len(),
                                dst.len()
                            );
                            continue;
                        }
                        blend(v.blend, &mut dst.view_mut(), src, v.opacity, v.intensity);
                    }
                }
                // A Composite without a live source (not emitted by the compiler) has nothing
                // to blend.
                MixOp::Composite { .. } => {}
                MixOp::MasterOut { strip, acc } => {
                    let k = program
                        .strips
                        .get(usize::from(strip))
                        .map_or(1.0, |s| s.resolve(slots).intensity);
                    if let Some(f) = frame_mut(frames, acc) {
                        let mut v = f.view_mut();
                        if k != 1.0 {
                            scale(&mut v, k);
                        }
                        sanitize(&mut v);
                    }
                }
            }
        }
        self.out_frame().view()
    }
}

/// Clamps to `[0, max]` with NaN → 0 (`f32::clamp` would keep NaN).
#[inline]
fn clamp_nan0(x: f32, max: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(0.0, max) }
}

fn frame_mut(frames: &mut [Frame], slot: FrameSlot) -> Option<&mut Frame> {
    frames.get_mut(slot.index())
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

#[cfg(test)]
mod tests {
    use lux_core::id::{ClipId, GraphId, Id, TrackId};
    use lux_model::doc::mixer::{ChannelStrip, FixedClip, MixerDoc, Track, TrackKind};
    use lux_model::path::MixerField;
    use lux_model::{ParamPath, ParamTable, ParamTableBuilder};
    use lux_render::BlendMode;
    use proptest::prelude::*;

    use super::*;
    use crate::compile::compile_mixer;

    type Px = [f32; 5];

    fn frame(px: &[Px]) -> Frame {
        let mut f = Frame::new(px.len());
        let mut v = f.view_mut();
        for (i, p) in px.iter().enumerate() {
            v.set(i, *p);
        }
        f
    }

    fn pixel(f: FrameRef<'_>, i: usize) -> Px {
        [f.r[i], f.g[i], f.b[i], f.w[i], f.a[i]]
    }

    fn assert_px(got: Px, want: Px, tol: f32, ctx: &str) {
        for c in 0..5 {
            assert!(
                (got[c] - want[c]).abs() <= tol,
                "{ctx}: channel {c}: got {got:?}, want {want:?}"
            );
        }
    }

    fn tid(n: u128) -> TrackId {
        Id::from_u128(n)
    }

    /// A show with `n` content tracks (instance i = track i, bottom first).
    struct Show {
        rt: MixerRt,
        table: ParamTable,
        slots: Box<[SlotState]>,
    }

    impl Show {
        fn new(n: usize, pixels: usize) -> Self {
            let mut doc = MixerDoc::default();
            for i in 0..n {
                let id = tid(i as u128 + 1);
                doc.tracks.insert(
                    id,
                    Track {
                        id,
                        name: "t".into(),
                        color: [0; 3],
                        kind: TrackKind::Content,
                        mixer: ChannelStrip::default(),
                        fixed_clip: Some(FixedClip {
                            clip: ClipId::from_u128(1000 + i as u128),
                            graph: GraphId::from_u128(2000 + i as u128),
                        }),
                    },
                );
                doc.track_order.push_back(id);
            }
            let mut b = ParamTableBuilder::new();
            let out = compile_mixer(&doc, &mut b, &|t: TrackId| {
                (1..=n as u128).position(|k| tid(k) == t).map(|p| p as u32)
            });
            assert!(out.diagnostics.is_empty());
            let table = b.build();
            let slots = table.initial_slots();
            Self {
                rt: MixerRt::new(Arc::new(out.program), pixels),
                table,
                slots,
            }
        }

        fn set(&mut self, path: ParamPath, v: f32) {
            let id = self.table.slot(&path).unwrap();
            let s = &mut self.slots[id.index()];
            s.resolved = [v, 0.0, 0.0, 0.0];
        }

        fn strip(&mut self, track: usize, field: MixerField, v: f32) {
            self.set(ParamPath::track_mixer(tid(track as u128 + 1), field), v);
        }

        fn run(&mut self, sources: &[Frame]) -> Vec<Px> {
            let mut src = sources;
            let out = self.rt.run(&self.slots, &mut src);
            (0..out.len()).map(|i| pixel(out, i)).collect()
        }
    }

    // 05 §5.5 golden values: d opaque (0.2, 0.4, 0.6, W 0, α 1); s straight (1, 0, 0.5, W 0)
    // at α 1 composited with o = 0.5, i = 1.
    const D: Px = [0.2, 0.4, 0.6, 0.0, 1.0];
    const S: Px = [1.0, 0.0, 0.5, 0.0, 1.0];

    #[test]
    fn golden_blend_table_through_the_mixer() {
        let golden: [(BlendMode, [f32; 3]); 5] = [
            (BlendMode::Normal, [0.60, 0.20, 0.55]),
            (BlendMode::Add, [0.70, 0.40, 0.85]),
            (BlendMode::Max, [0.60, 0.40, 0.60]),
            (BlendMode::Multiply, [0.20, 0.20, 0.45]),
            (BlendMode::Screen, [0.60, 0.40, 0.70]),
        ];
        let sources = [frame(&[D]), frame(&[S])];
        for (mode, rgb) in golden {
            let mut show = Show::new(2, 1);
            // Bottom track: d with the default Add onto transparent black = d.
            show.strip(1, MixerField::Blend, f32::from(mode.index()));
            show.strip(1, MixerField::Opacity, 0.5);
            let out = show.run(&sources);
            assert_px(
                out[0],
                [rgb[0], rgb[1], rgb[2], 0.0, 1.0],
                1e-5,
                &format!("{mode:?}"),
            );
        }
    }

    #[test]
    fn opacity_vs_intensity() {
        let sources = [frame(&[D]), frame(&[S])];
        // Normal, o = 0: identity.
        let mut show = Show::new(2, 1);
        show.strip(1, MixerField::Blend, 0.0);
        show.strip(1, MixerField::Opacity, 0.0);
        assert_px(show.run(&sources)[0], D, 1e-6, "normal o=0");
        // Normal, i = 0, o = 1: opaque black over d.
        show.strip(1, MixerField::Opacity, 1.0);
        show.strip(1, MixerField::Intensity, 0.0);
        assert_px(
            show.run(&sources)[0],
            [0.0, 0.0, 0.0, 0.0, 1.0],
            1e-6,
            "normal i=0",
        );
        // Add: opacity and intensity are equivalent on colour.
        let mut a = Show::new(2, 1);
        a.strip(1, MixerField::Opacity, 0.5);
        let mut b = Show::new(2, 1);
        b.strip(1, MixerField::Intensity, 0.5);
        assert_px(a.run(&sources)[0], b.run(&sources)[0], 1e-6, "add o == i");
        // Intensity > 1 is HDR boost.
        let mut h = Show::new(1, 1);
        h.strip(0, MixerField::Intensity, 4.0);
        assert_px(
            h.run(&sources[1..])[0],
            [4.0, 0.0, 2.0, 0.0, 1.0],
            1e-6,
            "hdr",
        );
    }

    #[test]
    fn mute_skips_evaluation() {
        struct Counting<'a>(&'a [Frame], Vec<u32>);
        impl TrackSource for Counting<'_> {
            fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
                self.1.push(instance);
                self.0.get(instance as usize).map(Frame::view)
            }
        }
        let sources = [frame(&[D]), frame(&[S])];
        let mut show = Show::new(2, 1);
        show.strip(0, MixerField::Mute, 1.0);
        let mut src = Counting(&sources, Vec::new());
        let out = pixel(show.rt.run(&show.slots, &mut src), 0);
        assert_eq!(src.1, vec![1], "muted track 0 is not evaluated");
        assert_px(out, S, 1e-6, "only track 1");
    }

    #[test]
    fn master_intensity_scales_colour_only_and_sanitizes() {
        let sources = [frame(&[
            [0.8, 0.4, 0.2, 0.6, 1.0],
            [f32::NAN, -1.0, 1000.0, f32::INFINITY, 1.0],
        ])];
        let mut show = Show::new(1, 2);
        show.set(ParamPath::master_intensity(), 0.5);
        let out = show.run(&sources);
        assert_px(out[0], [0.4, 0.2, 0.1, 0.3, 1.0], 1e-6, "scaled");
        assert_px(
            out[1],
            [0.0, 0.0, FRAME_MAX, FRAME_MAX, 1.0],
            0.0,
            "sanitized",
        );
        // Out-of-range master values are clamped to [0, 1].
        show.set(ParamPath::master_intensity(), 7.0);
        assert_px(
            show.run(&sources)[0],
            [0.8, 0.4, 0.2, 0.6, 1.0],
            1e-6,
            "clamped",
        );
    }

    #[test]
    fn layer_order_bottom_first() {
        let red: Px = [1.0, 0.0, 0.0, 0.0, 1.0];
        let blue: Px = [0.0, 0.0, 1.0, 0.0, 1.0];
        let sources = [frame(&[red]), frame(&[blue])];
        let mut show = Show::new(2, 1);
        show.strip(0, MixerField::Blend, 0.0);
        show.strip(1, MixerField::Blend, 0.0);
        assert_px(show.run(&sources)[0], blue, 0.0, "track_order[1] is on top");
    }

    #[test]
    fn golden_two_track_frame() {
        // A 4-pixel two-track frame with default strips (Add, opacity 1, intensity 1):
        // bottom a chase, top a half-transparent gradient; master 0.8.
        let a = frame(&[
            [1.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 0.0, 0.0],
            [0.5, 0.5, 0.5, 0.25, 1.0],
        ]);
        let b = frame(&[
            [0.0, 0.0, 0.5, 0.0, 0.5],
            [0.0, 0.25, 0.25, 0.0, 0.5],
            [0.1, 0.1, 0.1, 0.1, 0.5],
            [0.0, 0.0, 0.0, 0.0, 0.0],
        ]);
        let mut show = Show::new(2, 4);
        show.set(ParamPath::master_intensity(), 0.8);
        let out = show.run(&[a, b]);
        let want: [Px; 4] = [
            [0.8, 0.0, 0.4, 0.0, 1.0],
            [0.0, 0.2, 0.2, 0.0, 1.0],
            [0.08, 0.08, 0.08, 0.08, 0.5],
            [0.4, 0.4, 0.4, 0.2, 1.0],
        ];
        for (i, (g, w)) in out.iter().zip(want).enumerate() {
            assert_px(*g, w, 1e-6, &format!("px {i}"));
        }
    }

    #[test]
    fn missing_or_wrong_size_sources_are_black() {
        let mut show = Show::new(2, 2);
        let out = show.run(&[frame(&[S])]); // instance 0 has 1 px (wrong), 1 missing
        assert!(out.iter().all(|p| *p == [0.0; 5]));
        assert_eq!(show.rt.pixels(), 2);
        assert_eq!(show.rt.output().len(), 2);
    }

    #[test]
    fn default_program_yields_black() {
        let mut rt = MixerRt::new(Arc::new(MixerProgram::default()), 3);
        let mut src: &[Frame] = &[];
        let out = rt.run(&[], &mut src);
        assert_eq!(out.len(), 3);
        assert!(out.a.iter().all(|&a| a == 0.0));
    }

    // ---- reference evaluator (05 §5.2–§5.4, independent of lux-render's kernels) ----

    fn split(x: f32) -> (f32, f32) {
        let lo = x.min(1.0);
        (lo, x - lo)
    }

    fn reference_blend(mode: BlendMode, d: Px, s: Px, o: f32, i: f32) -> Px {
        let sa = s[4] * o;
        let da = d[4];
        let mut out = [0.0; 5];
        for c in 0..4 {
            let sc = s[c] * o * i;
            let dc = d[c];
            out[c] = match mode {
                BlendMode::Normal => sc + dc * (1.0 - sa),
                BlendMode::Add => dc + sc,
                _ => {
                    let ss = if sa > 0.0 { sc / sa } else { 0.0 };
                    let dd = if da > 0.0 { dc / da } else { 0.0 };
                    let b = match mode {
                        BlendMode::Multiply => ss * dd,
                        BlendMode::Max => ss.max(dd),
                        _ => {
                            let ((s1, se), (d1, de)) = (split(ss), split(dd));
                            s1 + d1 - s1 * d1 + se.max(de)
                        }
                    };
                    sa * da * b + sc * (1.0 - da) + dc * (1.0 - sa)
                }
            };
        }
        out[4] = sa + da * (1.0 - sa);
        out
    }

    fn reference(layers: &[(Px, BlendMode, f32, f32, bool)], master: f32) -> Px {
        let mut acc = [0.0; 5];
        for &(s, mode, o, i, mute) in layers {
            if !mute && o > 0.0 {
                acc = reference_blend(mode, acc, s, o, i);
            }
        }
        for c in &mut acc[..4] {
            *c = (*c * master).clamp(0.0, FRAME_MAX);
        }
        acc[4] = acc[4].clamp(0.0, 1.0);
        acc
    }

    fn px() -> impl Strategy<Value = Px> {
        // Premultiplied: colour = straight · α; α either 0 (then colour 0) or in [0.05, 1].
        prop_oneof![
            1 => Just([0.0; 5]),
            6 => ([0.0f32..2.0, 0.0f32..2.0, 0.0f32..2.0, 0.0f32..1.0], 0.05f32..=1.0)
                .prop_map(|(c, a)| [c[0] * a, c[1] * a, c[2] * a, c[3] * a, a]),
        ]
    }

    fn layer() -> impl Strategy<Value = (Px, BlendMode, f32, f32, bool)> {
        (
            px(),
            proptest::sample::select(BlendMode::M0.to_vec()),
            prop_oneof![1 => Just(0.0f32), 1 => Just(1.0f32), 4 => 0.0f32..=1.0],
            0.0f32..=4.0,
            proptest::bool::weighted(0.15),
        )
    }

    proptest! {
        /// 05 §19.3 "mixer vs reference": random stacks of 1–4 tracks with random modes,
        /// opacity, intensity and mute equal a naive per-pixel evaluator; outputs are finite,
        /// colour ≥ 0 and α ∈ [0, 1].
        #[test]
        fn mixer_matches_reference(layers in proptest::collection::vec(layer(), 1..=4),
                                   master in 0.0f32..=1.0) {
            let n = layers.len();
            let mut show = Show::new(n, 1);
            let sources: Vec<Frame> = layers.iter().map(|l| frame(&[l.0])).collect();
            for (t, &(_, mode, o, i, mute)) in layers.iter().enumerate() {
                show.strip(t, MixerField::Blend, f32::from(mode.index()));
                show.strip(t, MixerField::Opacity, o);
                show.strip(t, MixerField::Intensity, i);
                show.strip(t, MixerField::Mute, f32::from(u8::from(mute)));
            }
            show.set(ParamPath::master_intensity(), master);
            let got = show.run(&sources)[0];
            let want = reference(&layers, master);
            for c in 0..5 {
                prop_assert!(got[c].is_finite() && got[c] >= 0.0, "{got:?}");
                let tol = 1e-4 * (1.0 + want[c].abs());
                prop_assert!((got[c] - want[c]).abs() <= tol,
                    "channel {c}: got {got:?} want {want:?} layers {layers:?}");
            }
            prop_assert!(got[4] <= 1.0);
        }
    }
}
