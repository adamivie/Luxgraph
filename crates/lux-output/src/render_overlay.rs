//! Render-side output overlays (errata E13, 04 §10.8.1, M1 exit criterion "identify and
//! test-pattern overlays generated on Render and cleared by blackout and panic").
//!
//! The Control thread compiles a [`RenderOverlay`] (which table pixels, what pattern) from a
//! request and the PatchTable ([`coverage`]), preallocates the [`OverlayPlanes`] scratch for the
//! current PixelTable and ships both to Render as a [`RenderOverlayCmd`] through a dedicated
//! SPSC ring. Render applies it *after* the mixer as a master-frame override on the covered
//! pixels only ([`RenderOverlayState::apply_planes`]): the master frame is copied into the
//! scratch, the pattern overwrites the covered pixels and the colour pass encodes the scratch,
//! so the rest of the show keeps running and the overlay passes through the same colour
//! programs and brightness as content. Panic and blackout clear it on Render
//! ([`RenderOverlayState::clear`] moves the overlay out for retirement; nothing is dropped on
//! the RT thread). Emergency identify (`OutputCmd::Identify`) stays on Output and is
//! independent of this path (it keeps working while Render is stalled).
//!
//! No output cap or limiter is applied: patterns are emitted at the user-set
//! [`RenderOverlay::level`] (user decision).
//!
//! **Owner:** patch agent (M1e).

use std::sync::Arc;

use lux_color::LinearPlanes;
use lux_core::id::ControllerId;
use lux_core::time::MonoNs;
use lux_stage::{PatchSegment, PatchTable};

use crate::test_pattern::{TestPattern, TestPatternOverlay};

/// A run of table pixels covered by an overlay, in wire order. Per-node patterns
/// (`SingleNode`, `Count`, `Chase`, `GradientRamp`, `ColorOrder`) count wire nodes from the
/// start of the port run the span belongs to, so dark nodes inside a run (hidden nodes) keep
/// the numbering of the physical string.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OverlaySpan {
    /// Table pixel of the span's first node.
    pub first_pixel: u32,
    /// Pixels.
    pub len: u32,
    /// Table pixel step along the wire (+1 / −1).
    pub step: i8,
    /// Wire node of the first pixel within its run.
    pub node: u32,
    /// Wire nodes of the whole run (pattern length).
    pub nodes: u32,
}

/// Which pixels an overlay covers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayCoverage {
    /// Spans in patch order.
    pub spans: Vec<OverlaySpan>,
}

impl OverlayCoverage {
    /// Covered pixel count (with repeats for mirrored runs).
    #[must_use]
    pub fn pixels(&self) -> u64 {
        self.spans.iter().map(|s| u64::from(s.len)).sum()
    }
}

/// What a request targets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OverlayTarget {
    /// Whole controller.
    Controller(ControllerId),
    /// One port.
    Port(ControllerId, u16),
    /// Everything patched.
    All,
}

impl OverlayTarget {
    fn matches(&self, c: ControllerId, port: u16) -> bool {
        match *self {
            Self::All => true,
            Self::Controller(id) => id == c,
            Self::Port(id, p) => id == c && p == port,
        }
    }
}

/// Builds the coverage of `target` from the patch: one span per contiguous pixel stretch of
/// every port run (nulls and gaps between runs are not covered; they are dark on the wire).
#[must_use]
pub fn coverage(patch: &PatchTable, target: OverlayTarget) -> OverlayCoverage {
    let mut spans = Vec::new();
    for pc in &patch.controllers {
        for pp in &pc.ports {
            if !target.matches(pc.id, pp.index) {
                continue;
            }
            // Run boundaries: every string run, or the whole port when it has no marks.
            let whole = [(0u32, pp.wire_nodes)];
            let marks: Vec<(u32, u32)> = pp.runs.iter().map(|r| (r.node, r.nodes)).collect();
            let runs: &[(u32, u32)] = if marks.is_empty() { &whole } else { &marks };
            for &(run_node, run_nodes) in runs {
                let end = run_node.saturating_add(run_nodes);
                let mut at = 0u32;
                for seg in &pp.segments {
                    let s = at;
                    let e = at.saturating_add(seg.nodes());
                    at = e;
                    let a = s.max(run_node);
                    let b = e.min(end);
                    if a >= b {
                        continue;
                    }
                    if let PatchSegment::Pixels { step, .. } = *seg
                        && let Some(first_pixel) = seg.pixel_at(a - s)
                    {
                        spans.push(OverlaySpan {
                            first_pixel,
                            len: b - a,
                            step: if step >= 0 { 1 } else { -1 },
                            node: a - run_node,
                            nodes: run_nodes,
                        });
                    }
                }
            }
        }
    }
    OverlayCoverage { spans }
}

/// A compiled overlay, immutable once shipped to Render.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOverlay {
    /// Pattern.
    pub pattern: TestPattern,
    /// Covered pixels.
    pub coverage: OverlayCoverage,
    /// Level multiplier in `[0, 1]` (user-set; not a cap).
    pub level: f32,
    /// Start time (chase phase).
    pub since: MonoNs,
}

impl RenderOverlay {
    /// The colour of node `k` of `span` at `now` (linear RGBW).
    fn color(&self, span: &OverlaySpan, k: u32, now: MonoNs) -> Option<[f32; 4]> {
        TestPatternOverlay {
            pattern: self.pattern,
            first: 0,
            count: span.nodes,
            since: self.since,
            max: self.level,
        }
        .color(span.node.saturating_add(k), now)
    }

    /// Calls `f(pixel, colour)` for every covered pixel at `now`.
    fn for_each(&self, now: MonoNs, mut f: impl FnMut(usize, [f32; 4])) {
        for span in &self.coverage.spans {
            for k in 0..span.len {
                let px = i64::from(span.first_pixel) + i64::from(span.step) * i64::from(k);
                let (Ok(px), Some(c)) = (usize::try_from(px), self.color(span, k, now)) else {
                    continue;
                };
                f(px, c);
            }
        }
    }
}

/// Render's scratch copy of the master frame while an overlay is active. Allocated by
/// Control for the current PixelTable size and moved to Render with the overlay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayPlanes {
    r: Box<[f32]>,
    g: Box<[f32]>,
    b: Box<[f32]>,
    w: Box<[f32]>,
}

impl OverlayPlanes {
    /// Scratch for `pixels` pixels.
    #[must_use]
    pub fn new(pixels: usize) -> Self {
        let z = || vec![0.0f32; pixels].into_boxed_slice();
        Self {
            r: z(),
            g: z(),
            b: z(),
            w: z(),
        }
    }

    /// Pixels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.r.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }
}

/// An overlay with its scratch (what travels to Render and back).
#[derive(Debug)]
pub struct OverlayInstall {
    /// The overlay.
    pub overlay: Arc<RenderOverlay>,
    /// Scratch planes, at least the PixelTable size.
    pub scratch: Box<OverlayPlanes>,
}

impl OverlayInstall {
    /// Pairs `overlay` with scratch for `pixels` pixels (Control thread).
    #[must_use]
    pub fn new(overlay: RenderOverlay, pixels: usize) -> Self {
        Self {
            overlay: Arc::new(overlay),
            scratch: Box::new(OverlayPlanes::new(pixels)),
        }
    }
}

/// Control → Render overlay commands.
#[derive(Debug)]
pub enum RenderOverlayCmd {
    /// Show an overlay (replacing the current one).
    Install(Box<OverlayInstall>),
    /// Stop the current overlay.
    Clear,
}

/// Render-thread overlay slot.
#[derive(Debug, Default)]
pub struct RenderOverlayState {
    current: Option<Box<OverlayInstall>>,
}

impl RenderOverlayState {
    /// Installs `o`, returning the previous overlay for retirement (RT-safe: moves only).
    pub fn install(&mut self, o: Box<OverlayInstall>) -> Option<Box<OverlayInstall>> {
        self.current.replace(o)
    }

    /// Clears the overlay (panic, blackout, explicit stop), returning it for retirement.
    pub fn clear(&mut self) -> Option<Box<OverlayInstall>> {
        self.current.take()
    }

    /// Applies a command, returning what must be retired.
    pub fn apply_cmd(&mut self, cmd: RenderOverlayCmd) -> Option<Box<OverlayInstall>> {
        match cmd {
            RenderOverlayCmd::Install(o) => self.install(o),
            RenderOverlayCmd::Clear => self.clear(),
        }
    }

    /// The active overlay.
    #[must_use]
    pub fn current(&self) -> Option<&RenderOverlay> {
        self.current.as_deref().map(|o| &*o.overlay)
    }

    /// The planes the colour pass should encode at `now`: `master` itself without an overlay
    /// (or when the scratch is smaller than the frame, e.g. right after a compile grew the
    /// table; Control re-issues the overlay then), else the scratch holding `master` with
    /// the covered pixels overridden. Real-time safe: bounded copies, no allocation.
    pub fn apply_planes<'a>(
        &'a mut self,
        now: MonoNs,
        master: LinearPlanes<'a>,
    ) -> LinearPlanes<'a> {
        let Some(o) = self.current.as_deref_mut() else {
            return master;
        };
        let n = master.r.len();
        let s = &mut *o.scratch;
        if s.len() < n || master.g.len() < n || master.b.len() < n || master.w.len() < n {
            return master;
        }
        s.r[..n].copy_from_slice(master.r);
        s.g[..n].copy_from_slice(&master.g[..n]);
        s.b[..n].copy_from_slice(&master.b[..n]);
        s.w[..n].copy_from_slice(&master.w[..n]);
        o.overlay.for_each(now, |px, c| {
            if px < n {
                s.r[px] = c[0];
                s.g[px] = c[1];
                s.b[px] = c[2];
                s.w[px] = c[3];
            }
        });
        LinearPlanes {
            r: &s.r[..n],
            g: &s.g[..n],
            b: &s.b[..n],
            w: &s.w[..n],
        }
    }
}

/// Overwrites the covered pixels of `frame` (one linear RGBW `[f32; 4]` per table pixel) with
/// the pattern at `now`. Real-time safe: no allocation, no locks.
pub fn apply(o: &RenderOverlay, now: MonoNs, frame: &mut [[f32; 4]]) {
    o.for_each(now, |px, c| {
        if let Some(p) = frame.get_mut(px) {
            *p = c;
        }
    });
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;
    use lux_model::doc::patch::StartAddress;
    use lux_stage::patch::PortParams;
    use lux_stage::{PatchController, PatchPort, PatchRun};

    use super::*;

    fn overlay(pattern: TestPattern, spans: Vec<OverlaySpan>) -> RenderOverlay {
        RenderOverlay {
            pattern,
            coverage: OverlayCoverage { spans },
            level: 1.0,
            since: MonoNs(0),
        }
    }

    fn span(first_pixel: u32, len: u32, step: i8, node: u32, nodes: u32) -> OverlaySpan {
        OverlaySpan {
            first_pixel,
            len,
            step,
            node,
            nodes,
        }
    }

    #[test]
    fn apply_overrides_only_covered_pixels_and_clear_drops_it() {
        let o = overlay(TestPattern::SolidR, vec![span(1, 2, 1, 0, 2)]);
        let mut frame = [[0.5f32; 4]; 4];
        apply(&o, MonoNs(0), &mut frame);
        assert_eq!(frame[0], [0.5; 4]);
        assert_eq!(frame[1], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(frame[2], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(frame[3], [0.5; 4]);
        let mut st = RenderOverlayState::default();
        assert!(st.install(Box::new(OverlayInstall::new(o, 4))).is_none());
        assert!(st.current().is_some());
        assert!(st.apply_cmd(RenderOverlayCmd::Clear).is_some());
        assert!(st.current().is_none());
    }

    #[test]
    fn per_node_patterns_follow_wire_order() {
        // Reversed run of 4 pixels (pixels 7,6,5,4 on the wire): SingleNode{0} lights the
        // first wire node, i.e. pixel 7.
        let o = overlay(TestPattern::SingleNode { k: 0 }, vec![span(7, 4, -1, 0, 4)]);
        let mut frame = [[0.0f32; 4]; 8];
        apply(&o, MonoNs(0), &mut frame);
        assert_eq!(frame[7], [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(frame[4], [0.0; 4]);
        // A span after a hidden node keeps the run's numbering.
        let o = overlay(TestPattern::SingleNode { k: 3 }, vec![span(0, 2, 1, 2, 4)]);
        let mut frame = [[0.0f32; 4]; 2];
        apply(&o, MonoNs(0), &mut frame);
        assert_eq!(frame[1], [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(frame[0], [0.0; 4]);
    }

    #[test]
    fn apply_planes_copies_master_and_overrides() {
        let r = [0.1f32; 3];
        let z = [0.0f32; 3];
        let master = LinearPlanes {
            r: &r,
            g: &z,
            b: &z,
            w: &z,
        };
        let mut st = RenderOverlayState::default();
        assert_eq!(st.apply_planes(MonoNs(0), master).r, &r);
        st.install(Box::new(OverlayInstall::new(
            overlay(TestPattern::SolidB, vec![span(2, 1, 1, 0, 1)]),
            3,
        )));
        let p = st.apply_planes(MonoNs(0), master);
        assert_eq!(p.r, &[0.1, 0.1, 0.0]);
        assert_eq!(p.b, &[0.0, 0.0, 1.0]);
        // Scratch smaller than the frame: content passes through untouched.
        let r4 = [0.2f32; 4];
        let z4 = [0.0f32; 4];
        let big = LinearPlanes {
            r: &r4,
            g: &z4,
            b: &z4,
            w: &z4,
        };
        assert_eq!(st.apply_planes(MonoNs(0), big).b, &z4);
    }

    #[test]
    fn coverage_per_run_skips_nulls_and_follows_targets() {
        let c1 = Id::from_u128(1);
        let c2 = Id::from_u128(2);
        let port = |index, segments: Vec<PatchSegment>, runs: Vec<PatchRun>| PatchPort {
            index,
            kind: Default::default(),
            addressing: Default::default(),
            wire_nodes: segments.iter().map(PatchSegment::nodes).sum(),
            segments: segments.into(),
            runs: runs.into(),
            params: PortParams {
                ic: None,
                color_order: None,
                grouping: Default::default(),
                output: Default::default(),
            },
        };
        let mark = |run, node, nodes| PatchRun {
            run,
            node,
            nodes,
            start: StartAddress::Auto,
        };
        let px = |first, len| PatchSegment::Pixels {
            first,
            len,
            step: 1,
            emitter: 0,
        };
        let patch = PatchTable {
            controllers: vec![
                Arc::new(PatchController {
                    id: c1,
                    version: 0,
                    ports: vec![
                        // null, run 0 (3 px, a hidden node, 1 px), run 1 (2 px)
                        port(
                            0,
                            vec![
                                PatchSegment::Dark { nodes: 1 },
                                px(0, 3),
                                PatchSegment::Dark { nodes: 1 },
                                px(3, 3),
                            ],
                            vec![mark(0, 1, 5), mark(1, 6, 2)],
                        ),
                        port(1, vec![px(10, 2)], vec![mark(0, 0, 2)]),
                    ]
                    .into(),
                }),
                Arc::new(PatchController {
                    id: c2,
                    version: 0,
                    ports: vec![port(0, vec![px(20, 1)], vec![])].into(),
                }),
            ]
            .into(),
        };
        let cov = coverage(&patch, OverlayTarget::Port(c1, 0));
        assert_eq!(
            cov.spans,
            vec![
                span(0, 3, 1, 0, 5),
                span(3, 1, 1, 4, 5),
                span(4, 2, 1, 0, 2)
            ]
        );
        assert_eq!(coverage(&patch, OverlayTarget::Controller(c1)).pixels(), 8);
        assert_eq!(coverage(&patch, OverlayTarget::All).pixels(), 9);
        assert_eq!(
            coverage(&patch, OverlayTarget::Controller(c2)).spans,
            vec![span(20, 1, 1, 0, 1)]
        );
    }
}
