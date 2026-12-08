//! CPU/GPU parity harness shared by the GPU end-to-end tests (`gpu_e2e.rs`,
//! `gpu_division_conformance.rs`): engine preparation on either backend, frame rendering
//! through the real Render tick, the parity criterion and catalogue chain projects.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lux_engine::gpu_show::{GpuInstance, Latency};
use lux_engine::{EngineOptions, Offline, Prepared, prepare};
use lux_graph::caps::BackendKind;
use lux_graph::fusion::FusionMode;
use lux_render::gpu::GpuContext;
use serde_json::{Value, json};

use crate::common::{copy_dir, example_dir};

pub(crate) mod tex_tol;

/// Parity tolerance, derived from what WGSL guarantees (M1d-VERIFICATION, "parity budget"):
///
/// * GPU frames are stored as f16, and WGSL lets an f32 → f16 conversion round to *either*
///   neighbour, so each materialization may be off by one f16 ULP, ≤ 2⁻¹⁰ relative. A kernel
///   output, the mixer accumulator and the epilogue each materialize once: ≤ 3·2⁻¹⁰ ≈ 2.9e-3.
/// * The f32 arithmetic of the catalogue kernels is within ~1e-5 relative of the CPU (division
///   2.5 ULP, `pow` via `exp2`/`log2` 3 + 2|x| ULP; no `sin`/`cos`, whose absolute 2⁻¹¹ error a
///   gain would amplify). Gains (`intensity`, master) scale values *and* their relative error
///   alike, so a relative budget stays valid under amplification.
/// * Values below 1 get the absolute floor (f16 ULPs shrink, the f32 errors do not).
///
/// Discontinuities are not covered by any tolerance: a node must keep quotients away from its
/// edges (conditioning rule, `Op::Div`), which `gpu_division_conformance.rs` enforces.
pub(crate) fn tolerance(cpu: f32) -> f32 {
    4.0e-3 * cpu.abs().max(1.0)
}

/// Prepares `project` (playing) on the CPU, or on `gpu` with frame-exact (synchronous)
/// downloads.
pub(crate) fn prepared(project: &Path, gpu: Option<&Arc<GpuContext>>) -> Prepared {
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    let mut p = prepare(&opts).unwrap();
    assert_eq!(p.counts().0, 0, "project has errors");
    if let Some(ctx) = gpu {
        // Recompile the same document for the GPU from a clean mirror (nothing was published).
        p.compiler.reset();
        p.compiler
            .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
        p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    }
    p
}

/// Renders `frames` frames and returns every master frame as RGBWA rows.
pub(crate) fn render(
    p: Prepared,
    frames: usize,
    mut each: impl FnMut(&mut Offline, usize),
) -> Vec<Vec<[f32; 5]>> {
    let (mut off, _reader) = Offline::new(p, 2).unwrap();
    let mut out = Vec::with_capacity(frames);
    for i in 0..frames {
        each(&mut off, i);
        off.step();
        let m = off.master().expect("master frame");
        out.push(
            (0..m.r.len())
                .map(|k| [m.r[k], m.g[k], m.b[k], m.w[k], m.a[k]])
                .collect(),
        );
    }
    assert_eq!(off.node_faults(), 0);
    out
}

/// Parity bound of a chain whose value passes through a texture (M1c-B1 §4.4): [`tolerance`]
/// for the frame path, plus the texture path's [`tex_tol::tex_tol`] stages for texels of
/// magnitude ≤ `tex_max` in a texture at most `size` texels wide or high, sampled at mip level
/// ≤ `lod`: the level-0 f16 store, `ceil(lod)` box levels, the bilinear sample and the
/// trilinear mix. Like [`tolerance`] the texture term is relative above 1 (downstream gains
/// scale a value and its error alike).
pub(crate) fn tex_tolerance(cpu: f32, tex_max: f32, size: u32, lod: f32) -> f32 {
    use tex_tol::{TexStage, tex_tol};
    let m = tex_max;
    let mut t = tex_tol(TexStage::Store { e_field: 0.0, v: m });
    let levels = lod.max(0.0).ceil() as u32;
    for _ in 0..levels {
        t = tex_tol(TexStage::Mip {
            taps: [m; 4],
            tols: [t; 4],
        });
    }
    let x = size as f32;
    let s = tex_tol(TexStage::Sample {
        taps: [m, 0.0, 0.0, m],
        tols: [t; 4],
        x,
        y: x,
    });
    let s = tex_tol(TexStage::Trilinear {
        a: m,
        ta: s,
        b: m,
        tb: s,
    });
    tolerance(cpu) + s * cpu.abs().max(1.0)
}

/// Asserts GPU == CPU within [`tolerance`] on every pixel and plane of every frame; returns
/// the largest difference seen.
pub(crate) fn assert_parity(name: &str, cpu: &[Vec<[f32; 5]>], gpu: &[Vec<[f32; 5]>]) -> f32 {
    assert_parity_with(name, cpu, gpu, &tolerance)
}

/// [`assert_parity`] with the per-element bound `tol(cpu)`.
pub(crate) fn assert_parity_with(
    name: &str,
    cpu: &[Vec<[f32; 5]>],
    gpu: &[Vec<[f32; 5]>],
    tol: &dyn Fn(f32) -> f32,
) -> f32 {
    assert_eq!(cpu.len(), gpu.len());
    let mut worst = 0.0f32;
    let mut lit = 0usize;
    for (f, (c, g)) in cpu.iter().zip(gpu).enumerate() {
        assert_eq!(c.len(), g.len(), "{name}: frame {f} pixel count");
        for (p, (a, b)) in c.iter().zip(g).enumerate() {
            for k in 0..5 {
                let d = (a[k] - b[k]).abs();
                worst = worst.max(d);
                assert!(
                    d <= tol(a[k]),
                    "{name}: frame {f} pixel {p} plane {k}: cpu {} gpu {} (|Δ| = {d})",
                    a[k],
                    b[k]
                );
            }
            if a[..4].iter().any(|v| *v > 1.0e-3) {
                lit += 1;
            }
        }
    }
    assert!(lit > 0, "{name}: the comparison is vacuous (all black)");
    eprintln!(
        "{name}: GPU == CPU over {} frames, worst |Δ| = {worst:e}",
        cpu.len()
    );
    worst
}

/// Rewrites graph 1 of a demo copy as `chain[0] → chain[1] → … → graph_output`, each link from
/// the first output to the first input, with `params(type)` (`{}` for the defaults). Other
/// required inputs (and a first input with nothing upstream, or an upstream of an
/// incompatible type) are fed a source of their own type: `gen.gradient` where it converts,
/// `sel.by_tag` for selections, else a built-in node producing that type.
pub(crate) fn chain_project(
    dir: &Path,
    tag: &str,
    chain: &[&str],
    params: &dyn Fn(&str) -> Value,
) -> PathBuf {
    use lux_model::doc::graph::{PortType, PortTypeSpec};
    let reg = lux_graph::NodeRegistry::builtin();
    let p = dir.join(tag);
    copy_dir(&example_dir(), &p);
    let desc = |ty: &str| {
        reg.get(&lux_graph::model::NodeTypeRef(ty.into()))
            .unwrap_or_else(|| panic!("unknown node type {ty}"))
            .descriptor()
            .clone()
    };
    // A source node for an input of type `want`: `sel.by_tag` for selections, `gen.gradient`
    // for everything the gradient converts to, else the first (sorted) built-in node whose
    // first output is exactly `want`, its own required inputs fed the same way.
    let mut by_output: Vec<_> = reg
        .descriptors()
        .filter(|d| !d.ty.starts_with("lux.struct."))
        .collect();
    by_output.sort_unstable_by_key(|d| (d.inputs.iter().filter(|i| i.required).count(), d.ty));
    let gradient = PortTypeSpec::Exact(PortType::Field(lux_graph::model::Elem::Color));
    let pick = |want: &PortTypeSpec| -> &'static str {
        if *want == PortTypeSpec::Exact(PortType::Selection) {
            "lux.sel.by_tag@1"
        } else if compatible(&gradient, want) {
            "lux.gen.gradient@1"
        } else {
            by_output
                .iter()
                .find(|d| d.outputs.first().is_some_and(|o| o.ty == *want))
                .map_or("lux.gen.gradient@1", |d| d.ty)
        }
    };
    // A deliberate step node is fed an exact solid source (see [`STEP_SOURCE_COLOR`]).
    let solid = desc("lux.gen.solid@1").outputs[0].ty;
    let pick_step = |want: &PortTypeSpec| -> &'static str {
        if compatible(&solid, want) {
            "lux.gen.solid@1"
        } else {
            pick(want)
        }
    };
    let mut doc = ChainDoc::new(params);
    let mut prev: Option<(usize, String, PortTypeSpec)> = None;
    let all = chain
        .iter()
        .copied()
        .chain(std::iter::once("lux.struct.graph_output@1"));
    for ty in all {
        let d = desc(ty);
        let me = doc.add(ty);
        let step = STEP_NODES.contains(&ty);
        doc.step_source = step;
        for (j, inp) in d.inputs.iter().enumerate() {
            let upstream = if j == 0 { prev.take() } else { None };
            match upstream {
                Some((from, out, oty)) if compatible(&oty, &inp.ty) => {
                    doc.link(from, &out, me, inp.key);
                }
                // An upstream of another type is left dangling: the node under test gets a
                // source of its own input type instead.
                up if inp.required || up.is_some() => {
                    let (s, out) = if step {
                        doc.feed(&inp.ty, 0, &pick_step, &desc)
                    } else {
                        doc.feed(&inp.ty, 0, &pick, &desc)
                    };
                    doc.link(s, &out, me, inp.key);
                }
                _ => {}
            }
        }
        doc.step_source = false;
        prev = d.outputs.first().map(|o| (me, o.key.to_string(), o.ty));
    }
    let ChainDoc { nodes, edges, .. } = doc;
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": format!("parity {tag}"),
        "nodes": nodes,
        "edges": edges,
        "settings": { "seed": 7 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    p
}

/// True if a `from` output may feed a `to` input (directly or through converters).
fn compatible(
    from: &lux_model::doc::graph::PortTypeSpec,
    to: &lux_model::doc::graph::PortTypeSpec,
) -> bool {
    use lux_model::doc::graph::PortTypeSpec;
    match (from, to) {
        (PortTypeSpec::Exact(a), PortTypeSpec::Exact(b)) => {
            lux_graph::convert::plan_conversion(*a, *b).is_ok()
        }
        _ => true,
    }
}

/// Nodes that are a deliberate hard step at their defaults: the output jumps a whole step at
/// exact input values, with no anti-aliasing ramp.
pub(crate) const STEP_NODES: &[&str] = &["lux.ctl.quantize@1"];

/// The solid colour fed to a [`STEP_NODES`] node in [`chain_project`]. A computed input (such
/// as a `gen.gradient` mix) reaches a GPU kernel through an f16 intermediate and through
/// arithmetic the WGSL accuracy table lets round differently. Where it lands within that
/// rounding of a step boundary, the step can go either way on a conforming device: inherent to
/// a hard step, not a parity defect (M1d-VERIFICATION, Precision contract). These components
/// are exact in f16 and f32 and lie off every boundary of a dyadic step ≥ 1/16, so the
/// catalogue sweep compares the step kernels exactly. Computed inputs are covered by
/// [`step_parity_case`].
pub(crate) const STEP_SOURCE_COLOR: [f32; 3] = [0.8125, 0.4375, 0.1875];

/// Nodes and edges of a [`chain_project`] graph under construction.
struct ChainDoc<'p> {
    nodes: serde_json::Map<String, Value>,
    edges: serde_json::Map<String, Value>,
    params: &'p dyn Fn(&str) -> Value,
    /// Sources added now feed a [`STEP_NODES`] node.
    step_source: bool,
}

impl<'p> ChainDoc<'p> {
    fn new(params: &'p dyn Fn(&str) -> Value) -> Self {
        Self {
            nodes: serde_json::Map::new(),
            edges: serde_json::Map::new(),
            params,
            step_source: false,
        }
    }

    fn nid(i: usize) -> String {
        lux_core::id::NodeId::from_u128(0xC0DE_0000 + i as u128).to_string()
    }

    /// Adds a node of type `ty`; returns its index.
    fn add(&mut self, ty: &str) -> usize {
        let i = self.nodes.len();
        let id = Self::nid(i);
        let mut params = (self.params)(ty);
        if self.step_source
            && ty == "lux.gen.solid@1"
            && let Some(p) = params.as_object_mut()
        {
            p.entry("color").or_insert(json!(STEP_SOURCE_COLOR));
        }
        self.nodes.insert(
            id.clone(),
            json!({ "id": id, "ty": ty, "params": params,
                    "pos": [i as f32 * 200.0, 0.0] }),
        );
        i
    }

    fn link(&mut self, from: usize, out: &str, to: usize, inp: &str) {
        let e = lux_core::id::EdgeId::from_u128(0xED6E_0000 + self.edges.len() as u128).to_string();
        self.edges.insert(
            e.clone(),
            json!({ "id": e,
                    "from": { "node": Self::nid(from), "port": { "Out": out } },
                    "to": { "node": Self::nid(to), "port": { "In": inp } } }),
        );
    }

    /// Adds a source for an input of type `want` (chosen by `pick`, its required inputs fed
    /// recursively up to depth 3); returns its index and first output key.
    fn feed(
        &mut self,
        want: &lux_model::doc::graph::PortTypeSpec,
        depth: usize,
        pick: &dyn Fn(&lux_model::doc::graph::PortTypeSpec) -> &'static str,
        desc: &dyn Fn(&str) -> lux_graph::registry::NodeDescriptor,
    ) -> (usize, String) {
        let ty = pick(want);
        let d = desc(ty);
        let me = self.add(ty);
        if depth < 3 {
            for inp in d.inputs.iter().filter(|i| i.required) {
                let (s, out) = self.feed(&inp.ty, depth + 1, pick, desc);
                self.link(s, &out, me, inp.key);
            }
        }
        (me, d.outputs[0].key.to_string())
    }
}

/// Every built-in node type whose first output is a pixel value (catalogue parity, 02-24).
pub(crate) fn catalogue_types() -> Vec<&'static str> {
    use lux_model::doc::graph::{PortType, PortTypeSpec};
    let reg = lux_graph::NodeRegistry::builtin();
    // Nodes whose first output is per-pixel (or a texture, projected to the output), or
    // type-variable / lifted (resolved per-pixel by the chain's per-pixel first input).
    let pixel = |t: &PortTypeSpec| match t {
        PortTypeSpec::Exact(t) => lux_graph::types::is_pointwise(*t) || *t == PortType::Texture,
        _ => true,
    };
    let mut types: Vec<&'static str> = reg
        .descriptors()
        .filter(|d| {
            !d.ty.starts_with("lux.struct.") && d.outputs.first().is_some_and(|o| pixel(&o.ty))
        })
        .map(|d| d.ty)
        .collect();
    types.sort_unstable();
    assert!(types.len() >= 8, "catalogue too small: {types:?}");
    types
}

/// Renders `project` for `frames` frames on the CPU and on `ctx` with `fusion` and asserts
/// parity. Returns whether graph 1 ran its kernels on the GPU (`false`: reported CPU
/// fallback).
/// Prepares `project` (playing, error-free) with `fusion`, on the CPU or on `gpu` with
/// frame-exact (synchronous) downloads.
pub(crate) fn case_prepared(
    name: &str,
    project: &Path,
    fusion: FusionMode,
    gpu: Option<&Arc<GpuContext>>,
) -> Prepared {
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    let mut p = prepare(&opts).unwrap();
    let errors: Vec<_> = p
        .show()
        .diagnostics
        .iter()
        .chain(&p.load_diagnostics)
        .filter(|d| d.severity == lux_core::diag::Severity::Error)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(errors.is_empty(), "{name}: {errors:?}");
    p.compiler.reset();
    p.compiler.set_fusion(fusion);
    if let Some(ctx) = gpu {
        p.compiler
            .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
    }
    p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    p
}

/// Snap rule of a step node, for [`step_parity_case`].
#[derive(Copy, Clone, Debug)]
pub(crate) enum StepMode {
    Floor,
    Ceil,
    Round,
}

/// Parity of a deliberate step node fed a *computed* input. `input` renders the step's input
/// (the same chain with the step passing values through); `project` renders the stepped chain.
/// Every pixel must match within [`tolerance`], except where the CPU's own input lies within
/// [`tolerance`] of the boundary between the CPU and GPU results. The parity budget lets the
/// GPU's input differ by that much (f16 intermediates, FMA contraction, quotients within the
/// WGSL bound), so either side of that boundary is a conforming result. Such a pixel must still
/// be exactly one step off, on the boundary next to the input. Returns how many pixel-planes
/// were ambiguous.
pub(crate) fn step_parity_case(
    ctx: &Arc<GpuContext>,
    name: &str,
    input: &Path,
    project: &Path,
    step: f32,
    mode: StepMode,
    frames: usize,
) -> usize {
    let fusion = FusionMode::Off;
    let gpu = case_prepared(name, project, fusion, Some(ctx));
    assert_eq!(gpu.show().backend, BackendKind::Gpu, "{name}");
    let on_gpu = matches!(
        gpu.swap.gpu.as_ref().expect("GPU half").instances().first(),
        Some(GpuInstance::Kernels(_))
    );
    assert!(on_gpu, "{name}: the step ran on the CPU fallback");
    let src = render(case_prepared(name, input, fusion, None), frames, |_, _| {});
    let cpu = render(
        case_prepared(name, project, fusion, None),
        frames,
        |_, _| {},
    );
    let gpu = render(gpu, frames, |_, _| {});
    let mut ambiguous = 0usize;
    let mut lit = 0usize;
    for (f, ((v, c), g)) in src.iter().zip(&cpu).zip(&gpu).enumerate() {
        assert!(
            v.len() == g.len() && c.len() == g.len(),
            "{name}: frame {f} pixel count"
        );
        for (p, ((v, c), g)) in v.iter().zip(c).zip(g).enumerate() {
            for k in 0..5 {
                let (v, c, g) = (v[k], c[k], g[k]);
                if (c - g).abs() <= tolerance(c) {
                    continue;
                }
                // Only the colour planes are stepped; white and alpha must match.
                assert!(
                    k < 3,
                    "{name}: frame {f} pixel {p} plane {k}: cpu {c} gpu {g}"
                );
                let (lo, hi) = (c.min(g), c.max(g));
                assert!(
                    ((hi - lo) - step).abs() <= tolerance(hi),
                    "{name}: frame {f} pixel {p} plane {k}: cpu {c} gpu {g} are not adjacent                      steps (input {v})"
                );
                let boundary = match mode {
                    StepMode::Floor => hi,
                    StepMode::Ceil => lo,
                    StepMode::Round => 0.5 * (lo + hi),
                };
                assert!(
                    (v - boundary).abs() <= tolerance(v),
                    "{name}: frame {f} pixel {p} plane {k}: cpu {c} gpu {g} differ, but the                      input {v} is not within the parity budget of the step boundary {boundary}"
                );
                ambiguous += 1;
            }
            if c[..3].iter().any(|x| *x > 1.0e-3) {
                lit += 1;
            }
        }
    }
    assert!(lit > 0, "{name}: the comparison is vacuous (all black)");
    eprintln!(
        "{name}: GPU == CPU over {frames} frames, {ambiguous} pixel-planes on a step boundary"
    );
    ambiguous
}

pub(crate) fn parity_case(
    ctx: &Arc<GpuContext>,
    name: &str,
    project: &Path,
    fusion: FusionMode,
    frames: usize,
) -> bool {
    parity_case_with(ctx, name, project, fusion, frames, &tolerance)
}

/// [`parity_case`] with the per-element bound `tol(cpu)` (texture chains: [`tex_tolerance`]).
pub(crate) fn parity_case_with(
    ctx: &Arc<GpuContext>,
    name: &str,
    project: &Path,
    fusion: FusionMode,
    frames: usize,
    tol: &dyn Fn(f32) -> f32,
) -> bool {
    let mk = |gpu: Option<&Arc<GpuContext>>| case_prepared(name, project, fusion, gpu);
    let gpu = mk(Some(ctx));
    assert_eq!(gpu.show().backend, BackendKind::Gpu, "{name}");
    let g = gpu.swap.gpu.as_ref().expect("GPU half");
    // Graph-level fallbacks (node-level ones name a CPU node of a GPU instance, §4.6).
    let fallbacks = gpu
        .show()
        .diagnostics
        .iter()
        .filter(|d| {
            d.code == lux_engine::gpu_show::codes::GPU_FALLBACK
                && !d.target.as_deref().is_some_and(|t| t.contains("/nodes/"))
        })
        .count();
    let uploads = g
        .instances()
        .iter()
        .filter(|i| matches!(i, GpuInstance::Upload))
        .count();
    assert_eq!(fallbacks, uploads, "{name}: every fallback is reported");
    // Graph 1 is instance 0 of the demo (track 1, clip 1).
    let on_gpu = matches!(g.instances().first(), Some(GpuInstance::Kernels(_)));
    let cpu = render(mk(None), frames, |_, _| {});
    let gpu = render(gpu, frames, |_, _| {});
    assert_parity_with(name, &cpu, &gpu, tol);
    on_gpu
}
