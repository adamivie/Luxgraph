//! Bit-exact cross-platform goldens of whole model geometries (03 §5.1 G6): every M1 model
//! with default parameters (plus a few non-default variants) is generated and the exact `f32`
//! bit patterns of its positions, its native cells and its strand partition are hashed. The
//! trigonometry runs through `libm` in `f64` and is rounded once, so the hashes must match on
//! every platform.
//!
//! Regenerate with `LUX_BLESS=1 cargo test -p lux-stage --test models`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::path::Path;

use lux_model::doc::stage::{
    ArcParams, CandyCaneParams, CircleParams, Corner, CubeParams, CustomGridParams, GridCells,
    IciclesParams, MatrixParams, MatrixWiring, Orientation, PanelTiling, PointCloudParams,
    PointData, PolyVertex, PolylineParams, PropModel, SphereParams, SpinnerParams, StarParams,
    StringLayout, TreeParams, WindowFrameParams,
};
use lux_stage::geometry::{PropGeometry, StrandNodes, generate};

/// FNV-1a over bytes.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= u64::from(*x);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
}

fn digest(g: &PropGeometry) -> String {
    let mut h = Fnv::new();
    h.u32(g.node_count);
    for p in &g.local_pos {
        for c in p {
            h.u32(c.to_bits());
        }
    }
    h.u32(g.native.w);
    h.u32(g.native.h);
    for c in &g.native.xy {
        h.u32(c[0]);
        h.u32(c[1]);
    }
    for s in &g.strings {
        h.u32(s.first_node);
        h.u32(s.len);
    }
    for s in &g.strands {
        match &s.nodes {
            StrandNodes::Range { first, len, step } => {
                h.u32(*first);
                h.u32(*len);
                h.bytes(&step.to_le_bytes());
            }
            StrandNodes::List(v) => v.iter().for_each(|n| h.u32(*n)),
        }
        h.u32(u32::from(s.closed));
    }
    format!("{:016x}", h.0)
}

fn models() -> Vec<(&'static str, PropModel)> {
    let wiring = MatrixWiring {
        w: 4,
        h: 3,
        orientation: Orientation::Vertical,
        start: Corner::TopRight,
        zigzag: true,
    };
    let panel = MatrixParams {
        layout: StringLayout::default(),
        orientation: Orientation::Horizontal,
        start: Corner::BottomLeft,
        zigzag: true,
        size_m: Some([2.0, 1.0]),
        pitch_m: None,
        panels: Some(PanelTiling {
            panels_x: 2,
            panels_y: 2,
            panel: wiring.clone(),
            chain: MatrixWiring {
                w: 2,
                h: 2,
                ..wiring
            },
            per_panel_rotation: None,
        }),
    };
    vec![
        ("matrix_panels", PropModel::Matrix(panel)),
        ("arches", PropModel::Arches(ArcParams::default())),
        ("circle", PropModel::Circle(CircleParams::default())),
        ("tree", PropModel::Tree(TreeParams::default())),
        ("star", PropModel::Star(StarParams::default())),
        ("spinner", PropModel::Spinner(SpinnerParams::default())),
        ("icicles", PropModel::Icicles(IciclesParams::default())),
        ("wreath", PropModel::Wreath(CircleParams::default())),
        (
            "window_frame",
            PropModel::WindowFrame(WindowFrameParams::default()),
        ),
        (
            "candy_cane",
            PropModel::CandyCane(CandyCaneParams::default()),
        ),
        (
            "polyline",
            PropModel::Polyline(PolylineParams {
                vertices: vec![
                    PolyVertex {
                        p: [0.0, 0.0, 0.0],
                        ..PolyVertex::default()
                    },
                    PolyVertex {
                        p: [1.0, 0.5, 0.0],
                        ..PolyVertex::default()
                    },
                    PolyVertex {
                        p: [2.0, 0.0, 0.25],
                        ..PolyVertex::default()
                    },
                ],
                ..PolylineParams::default()
            }),
        ),
        (
            "custom_grid",
            PropModel::CustomGrid(CustomGridParams {
                width: 4,
                height: 3,
                depth: 1,
                cells: GridCells::Dense(vec![1, 0, 2, 3, 0, 6, 5, 4, 7, 8, 0, 9]),
                cell_size_m: [0.1, 0.2, 0.3],
                node_count: Some(10),
                strings: Vec::new(),
                strand_hint: None,
            }),
        ),
        ("cube", PropModel::Cube(CubeParams::default())),
        ("sphere", PropModel::Sphere(SphereParams::default())),
        (
            "point_cloud",
            PropModel::PointCloud(PointCloudParams {
                points: PointData::Inline(
                    (0..40u8)
                        .map(|i| {
                            let t = f32::from(i) * 0.1;
                            (i % 7 != 3).then_some([t, f32::from(i % 5) * 0.25, 0.0])
                        })
                        .collect(),
                ),
                ..PointCloudParams::default()
            }),
        ),
    ]
}

#[test]
fn model_geometry_is_bit_exact() {
    let mut text = String::new();
    for (name, m) in models() {
        let d = match generate(&m) {
            Ok(g) => digest(&g),
            Err(e) => format!("error: {e}"),
        };
        let _ = writeln!(text, "{name} {d}");
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/models.txt");
    if std::env::var_os("LUX_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == text,
        "{} is stale; run LUX_BLESS=1 cargo test -p lux-stage --test models\n{text}",
        path.display()
    );
}
