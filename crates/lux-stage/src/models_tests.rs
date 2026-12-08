//! Goldens and bijection proptests of the M1e model generators (03 §20.1–§20.3).
//!
//! Every new model has a hand-computed golden (node 0 position, string/strand partition,
//! native buffer) and a proptest over random parameters checking G1–G6 and native-cell
//! uniqueness, also after `hidden_nodes` and `reverse` are applied. Bit-exact cross-platform
//! goldens of whole geometries are in `tests/models.rs`.

use lux_core::id::AssetId;
use lux_model::doc::stage::{
    ArcParams, Axis, CandyCaneParams, CircleParams, Corner, Corner3, CornerMode, CubeParams,
    CubeWiring, CustomGridParams, DropPath, GridCell, GridCells, IciclesParams, LineParams,
    MatrixParams, MatrixWiring, MeshPixelMode, MeshPropParams, NodeAssignment, NodeRangeSet,
    Orientation, PanelTiling, PointCloudParams, PointData, PointNative, PolyVertex, PolylineParams,
    PropModel, RingNodes, Spacing, SphereParams, SpinnerParams, StarParams, StringLayout, TreeKind,
    TreeParams, VertexOrder, VerticalStart, Winding, WindowFrameParams,
};
use proptest::prelude::*;
use smallvec::smallvec;

use super::*;
use crate::geometry::{PropGeometry, StrandNodes, generate, prop_geometry};
use crate::test_util::{geometry_invariants, line};

fn close(a: [f32; 3], b: [f64; 3]) {
    for k in 0..3 {
        assert!(
            (f64::from(a[k]) - b[k]).abs() < 1e-5,
            "{a:?} != {b:?} (component {k})"
        );
    }
}

fn ok(g: &PropGeometry) {
    if let Err(e) = geometry_invariants(g) {
        panic!("{e}");
    }
}

fn string_lens(g: &PropGeometry) -> Vec<u32> {
    g.strings.iter().map(|s| s.len).collect()
}

fn strand_lists(g: &PropGeometry) -> Vec<Vec<u32>> {
    g.strands.iter().map(|s| s.nodes.iter().collect()).collect()
}

fn code(e: &ModelError) -> &'static str {
    e.code()
}

#[test]
fn arches_golden() {
    let p = ArcParams {
        arches: 2,
        nodes_per_arch: 4,
        ..ArcParams::default()
    };
    let g = arches(&p).unwrap();
    ok(&g);
    let (c, s) = ((PI / 8.0).cos(), (PI / 8.0).sin());
    let centre_y = (s + c) / 2.0;
    close(g.local_pos[0], [-1.1 - c, s - centre_y, 0.0]);
    close(g.local_pos[7], [1.1 + c, s - centre_y, 0.0]);
    assert_eq!(string_lens(&g), [4, 4]);
    assert_eq!(strand_lists(&g), [vec![0, 1, 2, 3], vec![4, 5, 6, 7]]);
    assert_eq!((g.native.w, g.native.h), (4, 2));
    assert_eq!(g.native.xy[5], [1, 1]);
    // Layers: 2 concentric arcs per arch, outer first; the inner one is half size.
    let g = arches(&ArcParams {
        arches: 1,
        nodes_per_arch: 3,
        layers: 2,
        spacing: Spacing::Endpoints,
        ..ArcParams::default()
    })
    .unwrap();
    ok(&g);
    assert_eq!((g.native.w, g.native.h), (3, 2));
    assert_eq!(g.strands.len(), 2);
    assert_eq!(string_lens(&g), [6]);
    // Endpoints: the outer feet at ±1, the inner feet at ±0.5 (same foot line).
    assert!((g.local_pos[0][0] + 1.0).abs() < 1e-6 && (g.local_pos[3][0] + 0.5).abs() < 1e-6);
    assert_eq!(g.local_pos[0][1], g.local_pos[3][1]);
    // A 90° arch still spans its full width.
    let g = arches(&ArcParams {
        arches: 1,
        nodes_per_arch: 2,
        arc_deg: 90.0,
        spacing: Spacing::Endpoints,
        ..ArcParams::default()
    })
    .unwrap();
    assert!((g.local_pos[1][0] - g.local_pos[0][0] - 2.0).abs() < 1e-6);
    assert!(
        arches(&ArcParams {
            arc_deg: 0.0,
            ..ArcParams::default()
        })
        .is_err()
    );
}

#[test]
fn circle_golden() {
    let p = CircleParams {
        rings: vec![4, 2],
        outer_diameter_m: 2.0,
        inner_ratio: 0.5,
        ..CircleParams::default()
    };
    let g = circle(&p).unwrap();
    ok(&g);
    let h = 0.5f64.sqrt();
    close(g.local_pos[0], [h, h, 0.0]);
    close(g.local_pos[4], [0.5, 0.0, 0.0]);
    assert_eq!(string_lens(&g), [6]);
    assert_eq!(strand_lists(&g), [vec![0, 1, 2, 3], vec![4, 5]]);
    assert!(g.strands.iter().all(|s| s.closed));
    assert_eq!((g.native.w, g.native.h), (4, 2));
    assert_eq!(g.native.xy[0], [0, 1]);
    assert_eq!(g.native.xy[4], [0, 0]);
    assert_eq!(g.native.xy[5], [2, 0]);
    // Inside-out starts at the inner ring; counter-clockwise endpoints start on the start angle.
    let g = circle(&CircleParams {
        inside_out: true,
        winding: Winding::Ccw,
        spacing: Spacing::Endpoints,
        ..p
    })
    .unwrap();
    ok(&g);
    close(g.local_pos[0], [0.0, 0.5, 0.0]);
    close(g.local_pos[1], [0.0, -0.5, 0.0]);
    close(g.local_pos[2], [0.0, 1.0, 0.0]);
    close(g.local_pos[3], [-1.0, 0.0, 0.0]);
    // Wreath is the same generator.
    let w = generate(&PropModel::Wreath(CircleParams::default())).unwrap();
    assert_eq!(w.node_count, 50);
}

#[test]
fn panel_tiling_golden() {
    let panel = MatrixWiring {
        w: 2,
        h: 2,
        orientation: Orientation::Horizontal,
        start: Corner::BottomLeft,
        zigzag: false,
    };
    let mut t = PanelTiling {
        panels_x: 2,
        panels_y: 1,
        panel: panel.clone(),
        chain: panel,
        per_panel_rotation: None,
    };
    let m = MatrixParams {
        layout: StringLayout::default(),
        orientation: Orientation::Horizontal,
        start: Corner::BottomLeft,
        zigzag: true,
        size_m: Some([4.0, 2.0]),
        pitch_m: None,
        panels: Some(t.clone()),
    };
    let g = panel_matrix(&m, &t).unwrap();
    ok(&g);
    assert_eq!(
        g.native.xy.to_vec(),
        [
            [0, 0],
            [1, 0],
            [0, 1],
            [1, 1],
            [2, 0],
            [3, 0],
            [2, 1],
            [3, 1]
        ]
    );
    assert_eq!((g.native.w, g.native.h), (4, 2));
    close(g.local_pos[0], [-1.5, -0.5, 0.0]);
    assert_eq!(string_lens(&g), [4, 4], "one string per panel");
    assert_eq!(g.strands.len(), 4, "panel rows");
    // A quarter turn on panel 1: its cell (0,0) moves to (0,1) = global (2,1).
    t.per_panel_rotation = Some(vec![0, 1]);
    let g = panel_matrix(&m, &t).unwrap();
    ok(&g);
    assert_eq!(g.native.xy[4], [2, 1]);
    assert_eq!(g.native.xy[5], [2, 0]);
    // Through the dispatcher.
    let mut m2 = m.clone();
    m2.panels = Some(t.clone());
    assert_eq!(generate(&PropModel::Matrix(m2)).unwrap(), g);
    // Errors: wrong rotation count, odd turns on non-square panels, turn > 3.
    t.per_panel_rotation = Some(vec![0]);
    assert!(panel_matrix(&m, &t).is_err());
    t.per_panel_rotation = Some(vec![0, 4]);
    assert!(panel_matrix(&m, &t).is_err());
    t.per_panel_rotation = Some(vec![0, 1]);
    t.panel.w = 3;
    assert!(panel_matrix(&m, &t).is_err());
}

#[test]
fn tree_golden() {
    let p = TreeParams {
        layout: StringLayout {
            strings: 4,
            nodes_per_string: 3,
            strands_per_string: 1,
        },
        ..TreeParams::default()
    };
    let g = tree(&p).unwrap();
    ok(&g);
    close(g.local_pos[0], [0.0, -1.0, 5.0 / 6.0]);
    // Strand 1 runs down (zigzag) and is a quarter turn counter-clockwise (+x).
    close(g.local_pos[3], [1.0 / 6.0, 1.0, 0.0]);
    assert_eq!(g.native.xy[3], [1, 2]);
    assert_eq!((g.native.w, g.native.h), (4, 3));
    assert_eq!(string_lens(&g), [3, 3, 3, 3]);
    assert_eq!(g.strands.len(), 4);
    // Half tree against a wall: strands at 45° and 135° offsets.
    let g = tree(&TreeParams {
        degrees: 180.0,
        layout: StringLayout {
            strings: 2,
            nodes_per_string: 1,
            strands_per_string: 1,
        },
        top_ratio: 1.0,
        ..TreeParams::default()
    })
    .unwrap();
    let h = 0.5f64.sqrt();
    close(g.local_pos[0], [h, 0.0, h]);
    close(g.local_pos[1], [h, 0.0, -h]);
    for kind in [TreeKind::Flat, TreeKind::Ribbon] {
        let g = tree(&TreeParams { kind, ..p.clone() }).unwrap();
        ok(&g);
        assert!(g.local_pos.iter().all(|q| q[2] == 0.0), "{kind:?} is flat");
    }
    let bad = TreeParams {
        layout: StringLayout {
            strings: 1,
            nodes_per_string: 5,
            strands_per_string: 2,
        },
        ..TreeParams::default()
    };
    assert_eq!(code(&tree(&bad).unwrap_err()), "S0102");
}

#[test]
fn star_golden() {
    let p = StarParams {
        points: 5,
        nodes: 10,
        layers: vec![1.0],
        layer_nodes: None,
        outer_diameter_m: 2.0,
        inner_ratio: 0.5,
        start_vertex: 0,
        winding: Winding::Cw,
    };
    let g = star(&p).unwrap();
    ok(&g);
    // Node 0 is the midpoint of the first edge: top (0, 1) → inner vertex at 54°.
    let a = 54f64.to_radians();
    close(
        g.local_pos[0],
        [0.25 * a.cos(), (1.0 + 0.5 * a.sin()) / 2.0, 0.0],
    );
    assert_eq!(string_lens(&g), [10]);
    assert!(g.strands[0].closed);
    assert_eq!((g.native.w, g.native.h), (7, 7));
    // Two layers with explicit counts.
    let g = star(&StarParams {
        layers: vec![1.0, 0.5],
        layer_nodes: Some(vec![10, 5]),
        ..p.clone()
    })
    .unwrap();
    ok(&g);
    assert_eq!(strand_lists(&g)[1], vec![10, 11, 12, 13, 14]);
    assert!(
        star(&StarParams {
            points: 1,
            ..p.clone()
        })
        .is_err()
    );
    assert!(
        star(&StarParams {
            layer_nodes: Some(vec![1, 2]),
            ..p
        })
        .is_err()
    );
}

#[test]
fn spinner_golden() {
    let p = SpinnerParams {
        layout: StringLayout {
            strings: 1,
            nodes_per_string: 8,
            strands_per_string: 4,
        },
        diameter_m: 2.0,
        hollow: 0.0,
        arc_deg: 360.0,
        start_angle_deg: 90.0,
        zigzag: true,
        winding: Winding::Cw,
    };
    let g = spinner(&p).unwrap();
    ok(&g);
    close(g.local_pos[0], [0.0, 0.25, 0.0]);
    // Arm 1 is clockwise from the top (+x) and runs inward (zigzag).
    close(g.local_pos[2], [0.75, 0.0, 0.0]);
    assert_eq!(g.native.xy[2], [1, 1]);
    assert_eq!((g.native.w, g.native.h), (4, 2));
    assert_eq!(strand_lists(&g)[1], vec![2, 3]);
}

#[test]
fn icicles_golden() {
    let p = IciclesParams {
        strings: 1,
        nodes_per_string: 7,
        drop_pattern: vec![2, 3],
        width_m: 1.0,
        max_drop_m: 0.3,
        drop_path: DropPath::DownOnly,
        drop_spacing_m: None,
    };
    let g = icicles(&p).unwrap();
    ok(&g);
    close(g.local_pos[0], [-1.0 / 3.0, 0.1, 0.0]);
    assert_eq!(strand_lists(&g), [vec![0, 1], vec![2, 3, 4], vec![5, 6]]);
    assert_eq!((g.native.w, g.native.h), (3, 3));
    assert_eq!(
        &g.native.xy[0..5],
        &[[0, 2], [0, 1], [1, 2], [1, 1], [1, 0]]
    );
    // Down-up: each drop has a down and an up column; the last drop is truncated.
    let g = icicles(&IciclesParams {
        drop_path: DropPath::DownUp,
        ..p
    })
    .unwrap();
    ok(&g);
    assert_eq!(strand_lists(&g), [vec![0, 1, 2, 3], vec![4, 5, 6]]);
    assert_eq!(g.native.xy[3], [1, 2]);
    assert_eq!((g.native.w, g.native.h), (4, 3));
}

#[test]
fn window_frame_golden() {
    let p = WindowFrameParams {
        top: 2,
        sides: 1,
        bottom: 2,
        width_m: 2.0,
        height_m: 2.0,
        start: Corner::BottomLeft,
        winding: Winding::Cw,
    };
    let g = window_frame(&p).unwrap();
    ok(&g);
    let want: [[f64; 3]; 6] = [
        [-1.0, 0.0, 0.0],
        [-0.5, 1.0, 0.0],
        [0.5, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.5, -1.0, 0.0],
        [-0.5, -1.0, 0.0],
    ];
    for (q, w) in g.local_pos.iter().zip(want) {
        close(*q, w);
    }
    assert_eq!(
        g.native.xy.to_vec(),
        [[0, 1], [1, 2], [2, 2], [3, 1], [2, 0], [1, 0]]
    );
    assert_eq!((g.native.w, g.native.h), (4, 3));
    assert_eq!(strand_lists(&g), [vec![0], vec![1, 2], vec![3], vec![4, 5]]);
    // Counter-clockwise from the top-right, open bottom.
    let g = window_frame(&WindowFrameParams {
        start: Corner::TopRight,
        winding: Winding::Ccw,
        bottom: 0,
        ..p
    })
    .unwrap();
    ok(&g);
    close(g.local_pos[0], [0.5, 1.0, 0.0]);
    close(g.local_pos[2], [-1.0, 0.0, 0.0]);
    close(g.local_pos[3], [1.0, 0.0, 0.0]);
    assert_eq!(g.node_count, 4);
}

#[test]
fn candy_cane_golden() {
    let p = CandyCaneParams {
        canes: 1,
        nodes_per_cane: 2,
        height_m: 1.0,
        hook_ratio: 0.4,
        reverse_hook: false,
        gap_m: 0.2,
    };
    let g = candy_cane(&p).unwrap();
    ok(&g);
    let total = 0.8 + 0.2 * PI;
    close(g.local_pos[0], [-0.2, total / 4.0 - 0.5, 0.0]);
    let a = PI - (0.75 * total - 0.8) / 0.2;
    close(
        g.local_pos[1],
        [0.2 * a.cos(), 0.8 + 0.2 * a.sin() - 0.5, 0.0],
    );
    let r = candy_cane(&CandyCaneParams {
        reverse_hook: true,
        ..p
    })
    .unwrap();
    assert_eq!(r.local_pos[0][0], 0.2);
    assert_eq!(r.local_pos[1][0], -g.local_pos[1][0]);
}

fn v(p: [f32; 3]) -> PolyVertex {
    PolyVertex {
        p,
        ..PolyVertex::default()
    }
}

#[test]
fn polyline_golden() {
    let corner = |mode| PolylineParams {
        vertices: vec![v([0.0; 3]), v([1.0, 0.0, 0.0]), v([1.0, 1.0, 0.0])],
        node_assignment: NodeAssignment::Total { nodes: 4 },
        corner_nodes: mode,
        strings: Vec::new(),
    };
    let pts = |mode| -> Vec<[f32; 3]> { polyline(&corner(mode)).unwrap().local_pos.to_vec() };
    assert_eq!(
        pts(CornerMode::None),
        [
            [0.25, 0.0, 0.0],
            [0.75, 0.0, 0.0],
            [1.0, 0.25, 0.0],
            [1.0, 0.75, 0.0]
        ]
    );
    assert_eq!(
        pts(CornerMode::Shared),
        [
            [0.0, 0.0, 0.0],
            [0.5, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0]
        ]
    );
    assert_eq!(
        pts(CornerMode::Both),
        [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0]
        ]
    );
    let g = polyline(&corner(CornerMode::None)).unwrap();
    ok(&g);
    assert_eq!(strand_lists(&g), [vec![0, 1], vec![2, 3]]);
    assert_eq!((g.native.w, g.native.h), (4, 1));
    // Broken first segment: every node on the second.
    let mut p = corner(CornerMode::None);
    p.vertices[0].break_after = true;
    let g = polyline(&p).unwrap();
    assert_eq!(g.strands.len(), 1);
    assert_eq!(g.local_pos[0], [1.0, 0.125, 0.0]);
    // A cubic Bézier: the middle node sits on the curve's apex (0.5, 0.75).
    let p = PolylineParams {
        vertices: vec![
            PolyVertex {
                p: [0.0; 3],
                handle_out: Some([0.0, 1.0, 0.0]),
                ..PolyVertex::default()
            },
            PolyVertex {
                p: [1.0, 0.0, 0.0],
                handle_in: Some([1.0, 1.0, 0.0]),
                ..PolyVertex::default()
            },
        ],
        node_assignment: NodeAssignment::Total { nodes: 1 },
        corner_nodes: CornerMode::None,
        strings: Vec::new(),
    };
    let g = polyline(&p).unwrap();
    assert!((g.local_pos[0][0] - 0.5).abs() < 1e-3 && (g.local_pos[0][1] - 0.75).abs() < 1e-3);
    // Pitch and per-segment assignment; string split must sum to the node count.
    let mut p = corner(CornerMode::None);
    p.node_assignment = NodeAssignment::Pitch { pitch_m: 0.25 };
    assert_eq!(polyline(&p).unwrap().node_count, 8);
    p.node_assignment = NodeAssignment::PerSegment { nodes: vec![1, 3] };
    p.strings = vec![2, 2];
    let g = polyline(&p).unwrap();
    assert_eq!(string_lens(&g), [2, 2]);
    p.strings = vec![3];
    assert!(polyline(&p).is_err());
}

#[test]
fn custom_grid_golden() {
    let p = CustomGridParams {
        width: 3,
        height: 2,
        depth: 1,
        cells: GridCells::Dense(vec![1, 0, 2, 0, 3, 0]),
        cell_size_m: [1.0; 3],
        node_count: None,
        strings: Vec::new(),
        strand_hint: None,
    };
    let g = custom_grid(&p).unwrap();
    ok(&g);
    close(g.local_pos[0], [-1.0, 0.5, 0.0]);
    close(g.local_pos[2], [0.0, -0.5, 0.0]);
    assert_eq!(g.native.xy.to_vec(), [[0, 1], [2, 1], [1, 0]]);
    // Numbers absent from the grid are hidden nodes; above node_count is S0104.
    let g = custom_grid(&CustomGridParams {
        node_count: Some(5),
        ..p.clone()
    })
    .unwrap();
    ok(&g);
    assert!(g.is_hidden(3) && g.is_hidden(4) && g.visible_count() == 3);
    let e = custom_grid(&CustomGridParams {
        node_count: Some(2),
        ..p.clone()
    })
    .unwrap_err();
    assert_eq!(code(&e), "S0104");
    // A node in two cells sits at their centroid; its native cell is the primary (first).
    let g = custom_grid(&CustomGridParams {
        cells: GridCells::Sparse(vec![
            GridCell {
                x: 2,
                y: 0,
                z: 0,
                node: 1,
            },
            GridCell {
                x: 0,
                y: 0,
                z: 0,
                node: 1,
            },
        ]),
        ..p.clone()
    })
    .unwrap();
    close(g.local_pos[0], [0.0, 0.5, 0.0]);
    assert_eq!(g.native.xy[0], [0, 1]);
    // Layers sit side by side in the native buffer.
    let g = custom_grid(&CustomGridParams {
        depth: 2,
        cells: GridCells::Sparse(vec![GridCell {
            x: 1,
            y: 1,
            z: 1,
            node: 1,
        }]),
        ..p.clone()
    })
    .unwrap();
    assert_eq!((g.native.w, g.native.h), (6, 2));
    assert_eq!(g.native.xy[0], [4, 0]);
    close(g.local_pos[0], [0.0, -0.5, -0.5]);
    assert!(
        custom_grid(&CustomGridParams {
            cells: GridCells::Dense(vec![1]),
            ..p
        })
        .is_err()
    );
}

#[test]
fn cube_golden() {
    let p = CubeParams {
        width: 2,
        height: 2,
        depth: 2,
        strings: 1,
        wiring: CubeWiring::default(),
        pitch_m: [1.0; 3],
    };
    let g = cube(&p).unwrap();
    ok(&g);
    close(g.local_pos[0], [-0.5, -0.5, -0.5]);
    close(g.local_pos[2], [0.5, 0.5, -0.5]);
    close(g.local_pos[4], [-0.5, -0.5, 0.5]);
    assert_eq!(g.native.xy[4], [2, 0]);
    assert_eq!((g.native.w, g.native.h), (4, 2));
    assert_eq!(g.strands.len(), 4);
    let g = cube(&CubeParams {
        wiring: CubeWiring {
            strand_axis: Axis::Y,
            layer_axis: Axis::X,
            start: Corner3 {
                x_max: true,
                y_max: false,
                z_max: true,
            },
            zigzag_strands: false,
            zigzag_layers: true,
        },
        strings: 2,
        ..p.clone()
    })
    .unwrap();
    ok(&g);
    close(g.local_pos[0], [0.5, -0.5, 0.5]);
    close(g.local_pos[1], [0.5, 0.5, 0.5]);
    assert_eq!(string_lens(&g), [4, 4]);
    assert!(
        cube(&CubeParams {
            wiring: CubeWiring {
                strand_axis: Axis::Z,
                layer_axis: Axis::Z,
                ..CubeWiring::default()
            },
            ..p
        })
        .is_err()
    );
}

#[test]
fn sphere_golden() {
    let p = SphereParams {
        rings: 2,
        nodes: RingNodes::Constant(4),
        diameter_m: 2.0,
        start: VerticalStart::Top,
        winding: Winding::Cw,
        zigzag: false,
    };
    let g = sphere(&p).unwrap();
    ok(&g);
    let h = 0.5f64.sqrt();
    close(g.local_pos[0], [0.0, h, h]);
    close(g.local_pos[1], [-h, h, 0.0]);
    close(g.local_pos[4], [0.0, -h, h]);
    assert_eq!(g.native.xy[0], [0, 1]);
    assert_eq!(g.native.xy[4], [0, 0]);
    assert!(g.strands.iter().all(|s| s.closed));
    let g = sphere(&SphereParams {
        start: VerticalStart::Bottom,
        zigzag: true,
        nodes: RingNodes::PerRing(vec![4, 2]),
        ..p
    })
    .unwrap();
    ok(&g);
    assert_eq!(strand_lists(&g), [vec![0, 1], vec![2, 3, 4, 5]]);
    close(g.local_pos[0], [0.0, -h, h]);
    // Zigzag: the second ring runs the other way round (Cw goes through -x first, so the
    // reversed ring's second node is at +x).
    close(g.local_pos[3], [h, h, 0.0]);
}

#[test]
fn point_cloud_golden() {
    let pts = vec![
        Some([0.0, 0.0, 0.0]),
        Some([1.0, 0.0, 0.0]),
        None,
        Some([2.0, 0.0, 0.0]),
        Some([10.0, 0.0, 0.0]),
        Some([11.0, 0.0, 0.0]),
    ];
    let p = PointCloudParams {
        points: PointData::Inline(pts.clone()),
        ..PointCloudParams::default()
    };
    let g = point_cloud(&p).unwrap();
    ok(&g);
    assert_eq!(
        g.local_pos[4],
        [10.0, 0.0, 0.0],
        "own coordinates, not centred"
    );
    assert!(g.is_hidden(2));
    assert_eq!(strand_lists(&g), [vec![0, 1, 2, 3], vec![4, 5]]);
    assert_eq!(auto_strands(&pts), [4, 2]);
    assert_eq!((g.native.w, g.native.h), (6, 1));
    let g = point_cloud(&PointCloudParams {
        native: PointNative::ProjectFront { cell_m: 1.0 },
        strands: Some(vec![6]),
        strings: vec![3, 3],
        ..p.clone()
    })
    .unwrap();
    ok(&g);
    assert_eq!(g.native.xy[0], [0, 0]);
    assert_eq!(g.native.xy[5], [11, 0]);
    assert_eq!(string_lens(&g), [3, 3]);
    let dup = PointCloudParams {
        native: PointNative::Explicit(vec![[0, 0], [0, 0], [1, 0], [2, 0], [3, 0], [4, 0]]),
        ..p.clone()
    };
    assert!(point_cloud(&dup).is_err());
    assert!(
        point_cloud(&PointCloudParams {
            strands: Some(vec![2]),
            ..p
        })
        .is_err()
    );
    let asset = PointCloudParams {
        points: PointData::Asset(AssetId::from_u128(7)),
        ..PointCloudParams::default()
    };
    assert_eq!(
        code(&generate(&PropModel::PointCloud(asset)).unwrap_err()),
        crate::geometry::ASSET_UNAVAILABLE
    );
}

#[test]
fn mesh_golden() {
    let verts = [
        [0.0, 0.0, 0.0],
        [5.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
    ];
    let mut p = MeshPropParams {
        asset: AssetId::from_u128(9),
        mesh_index: 0,
        mode: MeshPixelMode::Vertices {
            order: VertexOrder::NearestNeighbourChain { start: 0 },
        },
        unit_scale: 2.0,
    };
    let g = mesh(&p, &verts).unwrap();
    ok(&g);
    let xs: Vec<f32> = g.local_pos.iter().map(|q| q[0]).collect();
    assert_eq!(xs, [0.0, 2.0, 4.0, 10.0]);
    p.mode = MeshPixelMode::Vertices {
        order: VertexOrder::Path(vec![3, 1]),
    };
    let g = mesh(&p, &verts).unwrap();
    assert_eq!(g.node_count, 2);
    assert_eq!(g.local_pos[1], [10.0, 0.0, 0.0]);
    p.mode = MeshPixelMode::Vertices {
        order: VertexOrder::Path(vec![4]),
    };
    assert!(mesh(&p, &verts).is_err());
    p.mode = MeshPixelMode::Vertices {
        order: VertexOrder::FileOrder,
    };
    assert_eq!(mesh(&p, &verts).unwrap().node_count, 4);
}

#[test]
fn mesh_vertices_carry_uv_in_node_order() {
    use crate::mesh::MeshVertex;
    let v = |x: f32, uv: Option<[f32; 2]>| MeshVertex {
        pos: [x, 0.0, 0.0],
        uv,
    };
    let verts = [
        v(0.0, Some([0.0, 0.5])),
        v(3.0, None),
        v(1.0, Some([1.0, 0.5])),
    ];
    let mut p = MeshPropParams {
        asset: AssetId::from_u128(9),
        mesh_index: 0,
        mode: MeshPixelMode::Vertices {
            order: VertexOrder::Path(vec![2, 1, 0]),
        },
        unit_scale: 1.0,
    };
    let g = mesh_vertices(&p, &verts).unwrap();
    let uv = g.uv.as_deref().unwrap();
    assert_eq!(uv[0], [1.0, 0.5]);
    assert!(uv[1][0].is_nan());
    assert_eq!(uv[2], [0.0, 0.5]);
    // No coordinates at all: no uv column.
    p.mode = MeshPixelMode::Vertices {
        order: VertexOrder::FileOrder,
    };
    let plain: Vec<MeshVertex> = verts
        .iter()
        .map(|x| MeshVertex { uv: None, ..*x })
        .collect();
    assert!(mesh_vertices(&p, &plain).unwrap().uv.is_none());
}

#[test]
fn raster_unique_resolves_collisions() {
    let pos = [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [f64::NAN; 3],
    ];
    let xy = raster_unique(&pos, 2, 2);
    assert_eq!(xy, [[0, 0], [1, 0], [1, 1], HIDDEN_XY]);
}

#[test]
fn nn_chain_matches_brute_force() {
    let mut s = 1u64;
    let mut rnd = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s % 1000) as f64 / 100.0
    };
    let v: Vec<[f64; 3]> = (0..300).map(|_| [rnd(), rnd(), rnd()]).collect();
    let fast = nn_chain(&v, 5);
    let mut brute = vec![5usize];
    let mut used = vec![false; v.len()];
    used[5] = true;
    while brute.len() < v.len() {
        let cur = *brute.last().unwrap();
        let next = (0..v.len())
            .filter(|i| !used[*i])
            .min_by(|&a, &b| {
                dist3(v[cur], v[a])
                    .total_cmp(&dist3(v[cur], v[b]))
                    .then(a.cmp(&b))
            })
            .unwrap();
        used[next] = true;
        brute.push(next);
    }
    assert_eq!(fast, brute);
}

// ---- proptests: G1–G6 and bijection for every model -------------------------------------

fn winding() -> impl Strategy<Value = Winding> {
    prop_oneof![Just(Winding::Cw), Just(Winding::Ccw)]
}
fn corner() -> impl Strategy<Value = Corner> {
    prop_oneof![
        Just(Corner::BottomLeft),
        Just(Corner::BottomRight),
        Just(Corner::TopLeft),
        Just(Corner::TopRight)
    ]
}
fn orientation() -> impl Strategy<Value = Orientation> {
    prop_oneof![Just(Orientation::Horizontal), Just(Orientation::Vertical)]
}
fn spacing() -> impl Strategy<Value = Spacing> {
    prop_oneof![Just(Spacing::Centers), Just(Spacing::Endpoints)]
}
fn axis() -> impl Strategy<Value = Axis> {
    prop_oneof![Just(Axis::X), Just(Axis::Y), Just(Axis::Z)]
}
fn wiring(max: u32) -> impl Strategy<Value = MatrixWiring> {
    (1..=max, 1..=max, orientation(), corner(), any::<bool>()).prop_map(
        |(w, h, orientation, start, zigzag)| MatrixWiring {
            w,
            h,
            orientation,
            start,
            zigzag,
        },
    )
}
fn layout() -> impl Strategy<Value = StringLayout> {
    (1u32..6, 1u32..8, 1u32..4).prop_map(|(strings, per, sps)| StringLayout {
        strings,
        nodes_per_string: per * sps,
        strands_per_string: sps,
    })
}

fn arb_model() -> impl Strategy<Value = PropModel> {
    prop_oneof![
        (1u32..4, 1u32..20, 1.0f32..360.0, 1u32..3, spacing()).prop_map(
            |(arches, nodes_per_arch, arc_deg, layers, spacing)| PropModel::Arches(ArcParams {
                arches,
                nodes_per_arch,
                arc_deg,
                layers,
                spacing,
                ..ArcParams::default()
            })
        ),
        (
            proptest::collection::vec(1u32..30, 1..4),
            0.05f32..1.0,
            -360.0f32..360.0,
            winding(),
            any::<bool>(),
            spacing()
        )
            .prop_map(
                |(rings, inner_ratio, start_angle_deg, winding, inside_out, spacing)| {
                    PropModel::Circle(CircleParams {
                        rings,
                        inner_ratio,
                        start_angle_deg,
                        winding,
                        inside_out,
                        spacing,
                        ..CircleParams::default()
                    })
                }
            ),
        (1u32..4, 1u32..3, wiring(4), wiring(1), any::<bool>()).prop_flat_map(
            |(px, py, mut panel, chain, rotate)| {
                if rotate {
                    panel.h = panel.w;
                }
                let n = (px * py) as usize;
                proptest::collection::vec(if rotate { 0u8..4 } else { 0u8..1 }, n).prop_map(
                    move |rot| {
                        PropModel::Matrix(MatrixParams {
                            layout: StringLayout::default(),
                            orientation: Orientation::Horizontal,
                            start: Corner::BottomLeft,
                            zigzag: true,
                            size_m: None,
                            pitch_m: None,
                            panels: Some(PanelTiling {
                                panels_x: px,
                                panels_y: py,
                                panel: panel.clone(),
                                chain: chain.clone(),
                                per_panel_rotation: Some(rot),
                            }),
                        })
                    },
                )
            }
        ),
        (
            layout(),
            prop_oneof![
                Just(TreeKind::Round360),
                Just(TreeKind::Flat),
                Just(TreeKind::Ribbon)
            ],
            1.0f32..360.0,
            -3.0f32..3.0,
            any::<bool>(),
            winding()
        )
            .prop_map(|(layout, kind, degrees, spiral_turns, zigzag, winding)| {
                PropModel::Tree(TreeParams {
                    layout,
                    kind,
                    degrees,
                    spiral_turns,
                    zigzag,
                    winding,
                    ..TreeParams::default()
                })
            }),
        (2u32..8, 1u32..40, 1u32..3, 0u32..20, winding()).prop_map(
            |(points, nodes, layers, start_vertex, winding)| PropModel::Star(StarParams {
                points,
                nodes,
                layers: (0..layers).map(|l| 1.0 / (l as f32 + 1.0)).collect(),
                start_vertex,
                winding,
                ..StarParams::default()
            })
        ),
        (
            layout(),
            0.0f32..0.9,
            1.0f32..360.0,
            any::<bool>(),
            winding()
        )
            .prop_map(
                |(layout, hollow, arc_deg, zigzag, winding)| PropModel::Spinner(SpinnerParams {
                    layout,
                    hollow,
                    arc_deg,
                    zigzag,
                    winding,
                    ..SpinnerParams::default()
                })
            ),
        (
            1u32..3,
            1u32..40,
            proptest::collection::vec(1u32..6, 1..4),
            any::<bool>()
        )
            .prop_map(|(strings, nodes_per_string, drop_pattern, up)| {
                PropModel::Icicles(IciclesParams {
                    strings,
                    nodes_per_string,
                    drop_pattern,
                    drop_path: if up {
                        DropPath::DownUp
                    } else {
                        DropPath::DownOnly
                    },
                    ..IciclesParams::default()
                })
            }),
        (1u32..10, 1u32..10, 0u32..10, corner(), winding()).prop_map(
            |(top, sides, bottom, start, winding)| PropModel::WindowFrame(WindowFrameParams {
                top,
                sides,
                bottom,
                start,
                winding,
                ..WindowFrameParams::default()
            })
        ),
        (1u32..4, 1u32..30, 0.05f32..1.5, any::<bool>()).prop_map(
            |(canes, nodes_per_cane, hook_ratio, reverse_hook)| PropModel::CandyCane(
                CandyCaneParams {
                    canes,
                    nodes_per_cane,
                    hook_ratio,
                    reverse_hook,
                    ..CandyCaneParams::default()
                }
            )
        ),
        (
            proptest::collection::vec(
                (
                    (-5.0f32..5.0, -5.0f32..5.0, -1.0f32..1.0),
                    any::<bool>(),
                    any::<bool>()
                ),
                2..6
            ),
            1u32..30,
            prop_oneof![
                Just(CornerMode::None),
                Just(CornerMode::Shared),
                Just(CornerMode::Both)
            ]
        )
            .prop_map(|(vs, nodes, corner_nodes)| {
                let last = vs.len() - 1;
                let vertices = vs
                    .iter()
                    .enumerate()
                    .map(|(i, &((x, y, z), curve, brk))| PolyVertex {
                        p: [x, y, z],
                        handle_out: curve.then_some([x + 1.0, y + 1.0, z]),
                        handle_in: None,
                        // Keep at least the first segment lit.
                        break_after: brk && i > 0 && i < last,
                    })
                    .collect();
                PropModel::Polyline(PolylineParams {
                    vertices,
                    node_assignment: NodeAssignment::Total { nodes },
                    corner_nodes,
                    strings: Vec::new(),
                })
            }),
        (1u32..5, 1u32..5, 1u32..3, any::<u64>(), 0u32..3).prop_map(
            |(width, height, depth, seed, extra)| {
                // A random permutation of node numbers with some holes.
                let cells = (width * height * depth) as usize;
                let mut nums: Vec<u32> = (0..cells as u32).collect();
                let mut s = seed | 1;
                for i in (1..nums.len()).rev() {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    nums.swap(i, (s % (i as u64 + 1)) as usize);
                }
                let dense: Vec<u32> = nums
                    .iter()
                    .map(|n| if n % 3 == 2 { 0 } else { n + 1 })
                    .collect();
                let max = dense.iter().copied().max().unwrap_or(0);
                PropModel::CustomGrid(CustomGridParams {
                    width,
                    height,
                    depth,
                    cells: GridCells::Dense(dense),
                    node_count: Some(max.max(1) + extra),
                    ..CustomGridParams::default()
                })
            }
        ),
        (
            1u32..4,
            1u32..4,
            1u32..4,
            1u32..3,
            axis(),
            axis(),
            any::<[bool; 5]>()
        )
            .prop_filter_map(
                "axes differ",
                |(width, height, depth, strings, sa, la, f)| {
                    (sa != la).then(|| {
                        PropModel::Cube(CubeParams {
                            width,
                            height,
                            depth,
                            strings: strings.min(width * height * depth),
                            wiring: CubeWiring {
                                strand_axis: sa,
                                layer_axis: la,
                                start: Corner3 {
                                    x_max: f[0],
                                    y_max: f[1],
                                    z_max: f[2],
                                },
                                zigzag_strands: f[3],
                                zigzag_layers: f[4],
                            },
                            pitch_m: [0.1, 0.2, 0.3],
                        })
                    })
                }
            ),
        (
            proptest::collection::vec(1u32..20, 1..5),
            winding(),
            any::<bool>(),
            any::<bool>()
        )
            .prop_map(
                |(per, winding, top, zigzag)| PropModel::Sphere(SphereParams {
                    rings: per.len() as u32,
                    nodes: RingNodes::PerRing(per),
                    start: if top {
                        VerticalStart::Top
                    } else {
                        VerticalStart::Bottom
                    },
                    winding,
                    zigzag,
                    ..SphereParams::default()
                })
            ),
        (
            proptest::collection::vec(
                proptest::option::weighted(0.9, (-3.0f32..3.0, -3.0f32..3.0, -3.0f32..3.0)),
                1..40
            ),
            any::<bool>()
        )
            .prop_map(|(pts, front)| PropModel::PointCloud(PointCloudParams {
                points: PointData::Inline(
                    pts.into_iter()
                        .map(|p| p.map(|(x, y, z)| [x, y, z]))
                        .collect()
                ),
                native: if front {
                    PointNative::ProjectFront { cell_m: 0.5 }
                } else {
                    PointNative::Index
                },
                ..PointCloudParams::default()
            })),
    ]
}

fn bits(g: &PropGeometry) -> Vec<[u32; 3]> {
    g.local_pos.iter().map(|p| p.map(f32::to_bits)).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// G1–G6 plus native-cell uniqueness for random parameters of every M1e model, before and
    /// after hidden nodes and `reverse`.
    #[test]
    fn every_model_satisfies_the_generator_invariants(
        model in arb_model(),
        hidden in proptest::collection::vec((0u32..60, 0u32..6), 0..3),
        reverse in any::<bool>(),
    ) {
        let g = generate(&model).unwrap();
        prop_assert!(geometry_invariants(&g).is_ok(), "{:?}", geometry_invariants(&g));
        // Strands are in visual order and the native buffer holds every visible node.
        prop_assert!(u64::from(g.native.w) * u64::from(g.native.h) >= u64::from(g.visible_count()));
        let mut p = line(1, "p", 1, 1, &[]);
        p.model = model;
        p.hidden_nodes = NodeRangeSet(hidden.iter().map(|&(s, l)| s..s + l).collect());
        p.reverse = reverse;
        let wired = prop_geometry(&p).unwrap();
        prop_assert!(geometry_invariants(&wired).is_ok(), "{:?}", geometry_invariants(&wired));
        // G6: bit-identical on a second run.
        let again = prop_geometry(&p).unwrap();
        prop_assert_eq!(bits(&wired), bits(&again));
        prop_assert_eq!(&wired.native, &again.native);
        prop_assert_eq!(&wired.strands, &again.strands);
    }
}

#[test]
fn strands_of_contiguous_models_are_ranges() {
    let g = generate(&PropModel::Tree(TreeParams::default())).unwrap();
    assert!(
        g.strands
            .iter()
            .all(|s| matches!(s.nodes, StrandNodes::Range { step: 1, .. }))
    );
    let l = generate(&PropModel::Line(LineParams {
        nodes: 4,
        strings: 2,
        length_m: 1.0,
        spacing: Spacing::Centers,
    }))
    .unwrap();
    assert_eq!(
        l.strings,
        smallvec![
            StringSpan {
                first_node: 0,
                len: 2
            },
            StringSpan {
                first_node: 2,
                len: 2
            }
        ] as SmallVec<[StringSpan; 4]>
    );
}
