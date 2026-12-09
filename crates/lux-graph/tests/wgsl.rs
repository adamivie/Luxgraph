//! WGSL codegen (M1d §9): every kernel the compiler emits for the built-in catalogue (fused
//! and unfused) lowers to WGSL that naga parses and validates; a snapshot pins the text of a
//! representative fused kernel; `wgsl_math_goldens` pins the shared math semantics.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lux_core::id::{ClipId, EdgeId, GraphId, NodeId, TrackId};
use lux_graph::caps::GpuCaps;
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::fusion::FusionMode;
use lux_graph::ir::math;
use lux_graph::model::{Graph, PortType, PortTypeSpec};
use lux_graph::wgsl::{EmitCx, emit_program, prelude, validate};
use lux_graph::{GraphOwner, NodeRegistry};
use lux_model::load::load_project;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, StageCompiler};
use serde_json::json;

fn caps() -> GpuCaps {
    GpuCaps {
        max_storage_buffers_per_stage: 16,
        max_storage_buffer_binding_size: 1 << 27,
        max_workgroup_size_x: 256,
        max_workgroups_per_dimension: 65535,
        max_texture_dimension_2d: 8192,
        storage_rgba16f: true,
        shader_f16: false,
        software: true,
    }
}

fn stage() -> (Stage, Arc<CompiledStage>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux");
    let doc = load_project(&dir).unwrap().document.stage.clone();
    let compiled = StageCompiler::new().compile(&doc);
    (doc, compiled)
}

fn nid(n: u128) -> String {
    NodeId::from_u128(n).to_string()
}

/// `chain[0] → chain[1] → … → output`, each through the first input / first output.
fn chain(reg: &NodeRegistry, chain: &[&str]) -> Graph {
    let mut nodes = serde_json::Map::new();
    let mut edges = serde_json::Map::new();
    let mut prev: Option<(u128, &str)> = None;
    for (i, ty) in chain
        .iter()
        .chain(std::iter::once(&"lux.struct.graph_output@1"))
        .enumerate()
    {
        let id = i as u128 + 1;
        nodes.insert(nid(id), json!({"id": nid(id), "ty": ty}));
        let d = reg
            .get(&lux_graph::model::NodeTypeRef((*ty).into()))
            .unwrap()
            .descriptor();
        if let (Some((p, out)), Some(inp)) = (prev, d.inputs.first()) {
            let eid = EdgeId::from_u128(100 + id).to_string();
            edges.insert(
                eid.clone(),
                json!({"id": eid, "from": {"node": nid(p), "port": {"Out": out}},
                       "to": {"node": nid(id), "port": {"In": inp.key}}}),
            );
        }
        prev = d.outputs.first().map(|o| (id, o.key));
    }
    serde_json::from_value(json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": GraphId::from_u128(7).to_string(),
        "nodes": nodes, "edges": edges,
    }))
    .unwrap()
}

fn compile(g: &Graph, reg: &NodeRegistry, fusion: FusionMode) -> CompiledInstance {
    let (doc, st) = stage();
    let cx = CompileCx {
        backend: lux_graph::BackendKind::Cpu,
        registry: reg,
        stage: &st,
        doc_stage: &doc,
        render_hz: 60.0,
        fusion,
    };
    let mut b = ParamTableBuilder::new();
    let owner = GraphOwner::Clip {
        track: TrackId::from_u128(1),
        clip: ClipId::from_u128(2),
        voice: 0,
    };
    GraphCompiler.compile(
        g,
        owner,
        &ParamPath::new("/tracks/t/clips/c/graph").unwrap(),
        &mut b,
        &cx,
    )
}

#[test]
fn prelude_validates() {
    let src = format!(
        "{}\n@compute @workgroup_size(1) fn main() {{ let x = lx_noise3(1.0, 2.0, 3.0) + lx_hash2(1.0, 2.0) + lx_hsv2rgb(0.1, 1.0, 1.0, 2u); }}",
        prelude::source()
    );
    validate(&src).unwrap();
}

#[test]
fn every_catalogue_kernel_validates() {
    let reg = NodeRegistry::builtin();
    let cx = EmitCx {
        domain: lux_graph::wgsl::EmitDomain::Pixels,
        caps: &caps(),
        canvas: None,
        sanitize_out: false,
    };
    let mut kernels = 0;
    let pixel = |t: &PortTypeSpec| {
        !matches!(
            t,
            PortTypeSpec::Exact(PortType::Selection | PortType::Scalar | PortType::Color)
        )
    };
    let types: Vec<&str> = {
        let mut v: Vec<_> = reg
            .descriptors()
            .filter(|d| {
                !d.ty.starts_with("lux.struct.") && d.outputs.first().is_some_and(|o| pixel(&o.ty))
            })
            .map(|d| d.ty)
            .collect();
        v.sort_unstable();
        v
    };
    for ty in &types {
        for (fusion, ch) in [
            (FusionMode::Off, vec![*ty]),
            (
                FusionMode::On,
                vec!["lux.gen.rainbow@1", *ty, "lux.fx.brightness@1"],
            ),
        ] {
            let ci = compile(&chain(&reg, &ch), &reg, fusion);
            for k in ci.program.kernels.iter() {
                let w = emit_program(k, &[], &cx)
                    .unwrap_or_else(|e| panic!("{ty} ({fusion:?}): {e:?}"));
                if let Err(e) = validate(&w.source) {
                    panic!("{ty} ({fusion:?}): {e}\n{}", w.source);
                }
                assert!(!w.layout_bytes().is_empty());
                kernels += 1;
            }
        }
    }
    assert!(
        kernels >= types.len(),
        "{kernels} kernels for {} types",
        types.len()
    );
}

#[test]
fn fused_kernel_snapshot() {
    let reg = NodeRegistry::builtin();
    let ci = compile(
        &chain(&reg, &["lux.gen.solid@1", "lux.fx.brightness@1"]),
        &reg,
        FusionMode::On,
    );
    assert_eq!(ci.program.kernels.len(), 1);
    let w = emit_program(
        &ci.program.kernels[0],
        &[NodeId::from_u128(2)],
        &EmitCx {
            domain: lux_graph::wgsl::EmitDomain::Pixels,
            caps: &caps(),
            canvas: None,
            sanitize_out: false,
        },
    )
    .unwrap();
    validate(&w.source).unwrap();
    let body = &w.source[w.source.find("// ---- end prelude ----").unwrap()..];
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/solid_brightness.wgsl");
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() || !path.exists() {
        std::fs::write(&path, body).unwrap();
    }
    let want = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        body, want,
        "WGSL snapshot changed; rerun with UPDATE_SNAPSHOTS=1 if intended"
    );
    assert_eq!(w.source_map.len(), 1);
}

/// The conformance hook that emulates a GPU dividing as inaccurately as WGSL allows still
/// produces valid WGSL, and only `lx_quot` changes.
#[test]
fn division_perturbation_hook_emits_valid_wgsl() {
    let reg = NodeRegistry::builtin();
    let ci = compile(
        &chain(&reg, &["lux.topo.chase_strand@1"]),
        &reg,
        FusionMode::Off,
    );
    let emit = || {
        emit_program(
            &ci.program.kernels[0],
            &[NodeId::from_u128(1)],
            &EmitCx {
                domain: lux_graph::wgsl::EmitDomain::Pixels,
                caps: &caps(),
                canvas: None,
                sanitize_out: false,
            },
        )
        .unwrap()
        .source
    };
    let exact = emit();
    // Other tests of this binary may emit concurrently; the perturbed prelude is valid WGSL
    // too, so they are unaffected.
    prelude::set_division_perturbation_ulps(5);
    let perturbed = emit();
    prelude::set_division_perturbation_ulps(0);
    validate(&perturbed).unwrap();
    assert!(
        perturbed.contains("bitcast<i32>(q) + (2)"),
        "clamped to 2 ULP"
    );
    assert!(!exact.contains("bitcast<i32>(q)"));
    assert_eq!(exact.lines().count() + 3, perturbed.lines().count());
}

/// Golden values of the shared math (the WGSL prelude mirrors these functions; a GPU run of
/// the same table lives in the GPU owner's suite and skips without an adapter).
#[test]
fn wgsl_math_goldens() {
    assert_eq!(math::pcg(0), 129_708_002);
    assert_eq!(math::pcg(1), 2_831_084_092);
    assert_eq!(math::pcg(0xdead_beef), math::pcg(0xdead_beef));
    let h = math::hash2(3.0, 7.0);
    assert!((0.0..1.0).contains(&h));
    assert_eq!(math::hash2(-0.0, 1.0), math::hash2(0.0, 1.0));
    assert_eq!(math::noise3(0.0, 0.0, 0.0), 0.5);
    assert_eq!(math::noise3(f32::NAN, 0.0, 0.0), 0.5);
    let n = math::noise3(1.25, 2.5, 3.75);
    assert!((0.0..=1.0).contains(&n));
    // Periodic in z with NOISE_Z_PERIOD.
    let a = math::noise3(0.3, 0.7, 1.5);
    let b = math::noise3(0.3, 0.7, 1.5 + math::NOISE_Z_PERIOD);
    assert!((a - b).abs() < 1.0e-4);
    // HSV primaries.
    let rgb = |h: f32| [0, 1, 2].map(|k| math::hsv2rgb(h, 1.0, 1.0, k));
    assert_eq!(rgb(0.0), [1.0, 0.0, 0.0]);
    let g = rgb(1.0 / 3.0);
    assert!((g[1] - 1.0).abs() < 1e-5 && g[0].abs() < 1e-5 && g[2].abs() < 1e-5);
    // Prelude mirrors the same constants.
    let p = prelude::source();
    for needle in [
        "747796405u",
        "2891336453u",
        "277803737u",
        "1048576.0",
        "256.0",
    ] {
        assert!(p.contains(needle), "{needle}");
    }
}

/// M1c-B1 §4.1/§4.3: texture kernels emit in their plan domain. Texel kernels (`field_to_tex`
/// and its fused upstream) validate for both targets: a `textureStore` into an `rgba16float`
/// storage texture, or packed f16 texels into a row-padded buffer (adapters without
/// `rgba16float` storage). Sampling kernels (`project`, `tex_as_field`) read R/G/B from
/// `x`/`y`/`z` and alpha from `w` of one shared sample, and W as 0 (textures have no W plane,
/// like the CPU VM).
#[test]
fn texture_kernels_emit_in_their_domain_and_validate() {
    use lux_graph::fusion::Domain;
    use lux_graph::wgsl::abi::IoBinding;
    use lux_graph::wgsl::{EmitDomain, TexelTarget};
    let reg = NodeRegistry::builtin();
    let caps = caps();
    let mut texel_kernels = 0;
    let mut sampling_kernels = 0;
    for (fusion, ch) in [
        (
            FusionMode::Off,
            vec![
                "lux.gen.gradient@1",
                "lux.conv.field_to_tex@1",
                "lux.conv.project@1",
            ],
        ),
        (
            FusionMode::On,
            vec![
                "lux.gen.rainbow@1",
                "lux.conv.field_to_tex@1",
                "lux.field.tex_as_field@1",
                "lux.fx.brightness@1",
            ],
        ),
    ] {
        let ci = compile(&chain(&reg, &ch), &reg, fusion);
        for (ki, k) in ci.program.kernels.iter().enumerate() {
            let io = &ci.program.plan.kernel_io[ki];
            let targets: &[Option<TexelTarget>] = match io.domain {
                Domain::Texels { .. } => {
                    &[Some(TexelTarget::Storage), Some(TexelTarget::Attachment)]
                }
                _ => &[None],
            };
            for target in targets {
                let domain = match (io.domain, target) {
                    (Domain::Texels { w, h }, Some(t)) => EmitDomain::Texels { w, h, target: *t },
                    _ => EmitDomain::Pixels,
                };
                let cx = EmitCx {
                    domain,
                    caps: &caps,
                    canvas: None,
                    sanitize_out: false,
                };
                let w = emit_program(k, &[], &cx)
                    .unwrap_or_else(|e| panic!("{ch:?} kernel {ki} {domain:?}: {e:?}"));
                if let Err(e) = validate(&w.source) {
                    panic!("{ch:?} kernel {ki} {domain:?}: {e}\n{}", w.source);
                }
                assert_eq!(w.io.len(), w.io_ports.len());
                match target {
                    Some(TexelTarget::Storage) => {
                        assert!(w.io.contains(&IoBinding::TextureOut), "{:?}", w.io);
                        assert!(w.source.contains("textureStore(out_tex"));
                        assert_eq!(w.workgroup, [16, 16, 1]);
                        texel_kernels += 1;
                    }
                    Some(TexelTarget::Attachment) => {
                        assert!(w.io.contains(&IoBinding::TexelBuf), "{:?}", w.io);
                        assert!(w.source.contains("out_texels["));
                        assert!(!w.source.contains("textureStore"));
                    }
                    None if w.io.contains(&IoBinding::TextureIn) => {
                        // One shared sample per (texture, UV, level); alpha from `.w`.
                        assert!(
                            w.source.contains("lx_tex_sample_level(tex0"),
                            "{}",
                            w.source
                        );
                        assert!(w.source.contains("= ts0.w;"), "{}", w.source);
                        assert_eq!(w.source.matches("lx_tex_sample_level(tex0").count(), 1);
                        sampling_kernels += 1;
                    }
                    None => {}
                }
            }
        }
    }
    assert_eq!(texel_kernels, 2, "one texel kernel per chain");
    assert!(sampling_kernels >= 2, "{sampling_kernels}");
}
