//! M1e stage-organisation commands: scenarios (inverses, reference stripping, dirt) and the
//! P-undo property test (random sequences undo to the identical document, redo replays,
//! patches mirror the document).

use std::time::{Duration, Instant};

use lux_core::id::{AssemblyId, CanvasId, GroupId, PropId, SelectionId};
use lux_model::doc::canvas::{Canvas, CanvasBounds, CanvasProjection};
use lux_model::doc::stage::{EmitterId, NamedSelection, NodeRangeSet, SelectionExpr, Transform3};
use lux_model::doc::stage_org::{
    Assembly, CameraSpec, Group, GroupBufferStyle, GroupMember, Scenery, SceneryId,
    SceneryKindSpec, SubProp, SubPropBuffer, SubPropId, SubPropNodes, View, ViewId,
};
use proptest::prelude::*;
use serde_json::Value;
use smallvec::smallvec;

use super::*;
use crate::command::StageCommand;
use crate::stage_ops::{AlignMode, ImportFormat, Plane, TaggableId, TransformTarget};
use crate::undo::UndoScope;

const AS1: &str = "01JFG000000000000000AS0001";
const AS2: &str = "01JFG000000000000000AS0002";
const GP1: &str = "01JFG000000000000000GP0001";
const GP2: &str = "01JFG000000000000000GP0002";
const SP1: &str = "01JFG000000000000000SP0001";
const SE1: &str = "01JFG000000000000000SE0001";
const CV1: &str = "01JFG000000000000000CV0001";
const SC1: &str = "01JFG000000000000000SC0001";
const VW1: &str = "01JFG000000000000000VW0001";

fn id<T>(s: &str) -> lux_core::Id<T> {
    s.parse().unwrap()
}
fn asm(s: &str) -> AssemblyId {
    id(s)
}
fn pr(s: &str) -> PropId {
    id(s)
}
fn json<T: serde::Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap()
}
fn st(c: StageCommand) -> Command {
    Command::Stage(c)
}

fn add_assembly(a: &str, parent: Option<&str>, x: f32) -> Command {
    st(StageCommand::AddAssembly {
        assembly: json(&Assembly {
            id: id(a),
            name: format!("A{}", &a[a.len() - 1..]),
            parent: parent.map(asm),
            transform: Transform3 {
                translation: [x, 0.5, 0.0],
                rotation: [0.0, 0.382_683_43, 0.0, 0.923_879_5],
                scale: [1.0, 2.0, 1.0],
            },
            locked: false,
        }),
    })
}

fn add_group(g: &str, members: Vec<GroupMember>) -> Command {
    st(StageCommand::AddGroup {
        group: json(&Group {
            id: id(g),
            name: format!("G{}", &g[g.len() - 1..]),
            members,
            buffer: GroupBufferStyle::Default,
            tags: smallvec![],
        }),
    })
}

fn add_subprop(prop: &str) -> Command {
    st(StageCommand::AddSubProp {
        subprop: json(&SubProp {
            id: id(SP1),
            prop: pr(prop),
            name: "Left".into(),
            nodes: SubPropNodes::Ranges {
                nodes: NodeRangeSet(smallvec![0..20]),
            },
            buffer: SubPropBuffer::Line,
        }),
    })
}

fn save_selection(expr: SelectionExpr) -> Command {
    st(StageCommand::SaveSelection {
        selection: json(&NamedSelection {
            id: id(SE1),
            name: "Sel".into(),
            expr,
        }),
    })
}

fn add_canvas(members: SelectionExpr, index: Option<u32>) -> Command {
    st(StageCommand::AddCanvas {
        canvas: json(&Canvas {
            id: id(CV1),
            name: "Front".into(),
            members,
            projection: CanvasProjection::default(),
            bounds: CanvasBounds::default(),
            resolution: lux_model::doc::canvas::CanvasResolution::Auto { max: 256 },
            aspect: lux_model::doc::canvas::AspectPolicy::default(),
            filter: None,
            footprint: lux_model::doc::canvas::FootprintMode::default(),
            edge: lux_model::doc::canvas::EdgeMode::default(),
        }),
        index,
    })
}

fn add_scenery(parent: Option<&str>) -> Command {
    st(StageCommand::AddScenery {
        scenery: json(&Scenery {
            id: id(SC1),
            name: "House".into(),
            kind: SceneryKindSpec::Box {
                size_m: [10.0, 6.0, 8.0],
                color: [0.5, 0.5, 0.5],
            },
            transform: Transform3::default(),
            parent: parent.map(asm),
            opacity: 0.8,
            locked: false,
        }),
    })
}

fn add_view() -> Command {
    st(StageCommand::AddView {
        view: json(&View {
            id: id(VW1),
            name: "Street".into(),
            camera: CameraSpec {
                eye: [0.0, 1.7, 12.0],
                target: [0.0, 2.0, 0.0],
                up: [0.0, 1.0, 0.0],
                fov_deg: Some(50.0),
                ortho_half_height_m: 5.0,
            },
            hidden: vec![],
        }),
    })
}

fn ok(p: &mut CommandProcessor, seq: u64, cmds: Vec<Command>) -> BatchOutcome {
    apply_at(p, 1, seq, cmds, Instant::now()).unwrap_or_else(|e| panic!("rejected: {e:?}"))
}

/// Apply, check the patch mirrors the doc, undo, check identity, redo, check identity.
fn round_trip(p: &mut CommandProcessor, seq: u64, cmds: Vec<Command>) -> BatchOutcome {
    let before = p.doc().clone();
    let mut mirror = view::snapshot(p.doc());
    let out = ok(p, seq, cmds);
    out.patch.clone().unwrap().apply(&mut mirror).unwrap();
    assert_eq!(
        mirror,
        view::snapshot(p.doc()),
        "patch mirrors the document"
    );
    let after = p.doc().clone();
    let undo = p
        .undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    undo.patch.unwrap().apply(&mut mirror).unwrap();
    assert_same(p.doc(), &before);
    assert_eq!(mirror, view::snapshot(p.doc()));
    p.redo(&origin(1), &AnyCatalog, Instant::now()).unwrap();
    assert_same(p.doc(), &after);
    out
}

#[test]
fn nudge_is_geometry_only_and_undoes_exactly() {
    let mut p = processor();
    let out = round_trip(
        &mut p,
        1,
        vec![st(StageCommand::NudgeTransform {
            props: vec![pr(PR1), pr(PR1), pr(PR2)],
            delta: [0.1, -0.3, 0.7],
        })],
    );
    assert!(out.dirty.stage.is_geometry_only(), "{:?}", out.dirty);
    let t = p.doc().stage.props.get(&pr(PR1)).unwrap().transform;
    assert_eq!(t.translation, [0.1, 3.0 - 0.3, 0.7]);
}

#[test]
fn assemblies_reparent_keeping_world_and_remove() {
    let mut p = processor();
    round_trip(&mut p, 1, vec![add_assembly(AS1, None, 2.0)]);
    round_trip(&mut p, 2, vec![add_assembly(AS2, Some(AS1), -1.0)]);
    round_trip(&mut p, 3, vec![add_scenery(Some(AS2))]);
    let world_before = {
        let w = lux_stage::transform::resolve_assemblies(&p.doc().stage.assemblies);
        let pr1 = p.doc().stage.props.get(&pr(PR1)).unwrap();
        w.chain(pr1.parent)
            .then_after(&lux_stage::transform::to_affine(&pr1.transform))
    };
    let out = round_trip(
        &mut p,
        4,
        vec![st(StageCommand::SetParent {
            target: TransformTarget::Prop(pr(PR1)),
            parent: Some(id(AS2)),
            keep_world: true,
        })],
    );
    assert!(out.dirty.stage.membership);
    let w = lux_stage::transform::resolve_assemblies(&p.doc().stage.assemblies);
    let pr1 = p.doc().stage.props.get(&pr(PR1)).unwrap();
    let world_after = w
        .chain(pr1.parent)
        .then_after(&lux_stage::transform::to_affine(&pr1.transform));
    for r in 0..3 {
        for c in 0..4 {
            assert!((world_before.m[r][c] - world_after.m[r][c]).abs() < 1e-4);
        }
    }
    // A cycle is rejected.
    let err = apply_at(
        &mut p,
        1,
        5,
        vec![st(StageCommand::SetParent {
            target: TransformTarget::Assembly(id(AS1)),
            parent: Some(id(AS2)),
            keep_world: false,
        })],
        Instant::now(),
    );
    assert!(err.is_err());
    // Removing AS2 moves PR1 and the scenery to AS1; undo restores everything.
    let out = round_trip(
        &mut p,
        6,
        vec![st(StageCommand::RemoveAssembly { assembly: id(AS2) })],
    );
    assert!(out.dirty.stage.geometry.contains(&EmitterId::Prop(pr(PR1))));
    let as1: AssemblyId = id(AS1);
    assert_eq!(p.doc().stage.props.get(&pr(PR1)).unwrap().parent, Some(as1));
    let sc: SceneryId = id(SC1);
    assert_eq!(p.doc().stage.scenery.get(&sc).unwrap().parent, Some(as1));
}

#[test]
fn groups_subprops_selections_canvases_strip_and_restore() {
    let mut p = processor();
    round_trip(&mut p, 1, vec![add_subprop(PR1)]);
    round_trip(
        &mut p,
        2,
        vec![add_group(
            GP1,
            vec![
                GroupMember::Emitter {
                    id: EmitterId::Prop(pr(PR2)),
                },
                GroupMember::SubProp {
                    prop: pr(PR1),
                    sub: id(SP1),
                },
            ],
        )],
    );
    round_trip(
        &mut p,
        3,
        vec![add_group(GP2, vec![GroupMember::Group { id: id(GP1) }])],
    );
    // GP1 ⊃ GP2 ⊃ GP1 is a cycle.
    let cyc = apply_at(
        &mut p,
        1,
        4,
        vec![st(StageCommand::SetGroupMembers {
            group: id(GP1),
            members: json(&vec![GroupMember::Group { id: id(GP2) }]),
        })],
        Instant::now(),
    );
    assert!(cyc.is_err());
    let gp1: GroupId = id(GP1);
    round_trip(
        &mut p,
        5,
        vec![save_selection(SelectionExpr::Or(vec![
            SelectionExpr::Group(gp1),
            SelectionExpr::SubProp(pr(PR1), id(SP1)),
            SelectionExpr::Tag("matrix".into()),
        ]))],
    );
    let cv: CanvasId = id(CV1);
    let se: SelectionId = id(SE1);
    let out = round_trip(
        &mut p,
        6,
        vec![add_canvas(SelectionExpr::Saved(se), Some(0))],
    );
    assert!(out.dirty.stage.canvases.contains(&cv));
    round_trip(
        &mut p,
        7,
        vec![st(StageCommand::FitCanvasToMembers { canvas: cv })],
    );
    assert!(matches!(
        p.doc().stage.canvases.get(&cv).unwrap().bounds,
        CanvasBounds::Fixed { .. }
    ));
    round_trip(
        &mut p,
        8,
        vec![st(StageCommand::SetTags {
            target: TaggableId::Group(gp1),
            tags: vec!["roof/left".into(), "warm".into()],
        })],
    );
    // Removing the group strips it from GP2 and the selection.
    round_trip(
        &mut p,
        9,
        vec![st(StageCommand::RemoveGroup { group: gp1 })],
    );
    // Removing the saved selection strips the canvas members.
    round_trip(
        &mut p,
        10,
        vec![st(StageCommand::RemoveSelection { selection: se })],
    );
    // Removing PR1 removes its subprop and strips the subprop everywhere.
    round_trip(
        &mut p,
        11,
        vec![st(StageCommand::RemoveProp { prop: pr(PR1) })],
    );
    let sp: SubPropId = id(SP1);
    assert!(!p.doc().stage.subprops.contains_key(&sp));
    round_trip(
        &mut p,
        12,
        vec![st(StageCommand::RemoveCanvas { canvas: cv })],
    );
}

#[test]
fn duplicate_mirror_align_convert_import() {
    let mut p = processor();
    let out = round_trip(
        &mut p,
        1,
        vec![st(StageCommand::DuplicateEmitters {
            props: vec![pr(PR1)],
            offset: [0.0, 1.0, 0.0],
            ids: vec![],
        })],
    );
    assert_eq!(out.result.created.len(), 1);
    assert_eq!(p.doc().stage.props.len(), 3);
    round_trip(
        &mut p,
        2,
        vec![st(StageCommand::Mirror {
            props: vec![pr(PR1), pr(PR2)],
            plane: Plane::Yz,
        })],
    );
    for (i, mode) in [AlignMode::Left, AlignMode::CenterY, AlignMode::DistributeX]
        .into_iter()
        .enumerate()
    {
        let mut props: Vec<PropId> = p.doc().stage.props.keys().copied().collect();
        props.sort_unstable();
        round_trip(
            &mut p,
            3 + i as u64,
            vec![st(StageCommand::Align { props, mode })],
        );
    }
    round_trip(
        &mut p,
        10,
        vec![st(StageCommand::ConvertToPointCloud { prop: pr(PR1) })],
    );
    let n = match &p.doc().stage.props.get(&pr(PR1)).unwrap().model {
        lux_model::doc::stage::PropModel::PointCloud(pc) => match &pc.points {
            lux_model::doc::stage_models::PointData::Inline(v) => v.len(),
            lux_model::doc::stage_models::PointData::Asset(_) => 0,
        },
        _ => 0,
    };
    assert_eq!(n, 300);
    let out = round_trip(
        &mut p,
        11,
        vec![st(StageCommand::SetPixelPositions {
            prop: pr(PR1),
            positions: (0..300)
                .map(|i| Some([i as f32 * 0.01, 0.0, 0.0]))
                .collect(),
        })],
    );
    assert!(out.dirty.stage.is_geometry_only());
    let out = round_trip(
        &mut p,
        12,
        vec![st(StageCommand::SetPixelPositions {
            prop: pr(PR1),
            positions: vec![Some([0.0; 3]), None],
        })],
    );
    assert!(out.dirty.stage.topology);
    let out = round_trip(
        &mut p,
        13,
        vec![st(StageCommand::Import {
            format: ImportFormat::Points,
            data: "x,y,z\n0,0,0\n1,0,0\n2,0,0\n".into(),
        })],
    );
    assert_eq!(out.result.created.len(), 1);
    round_trip(
        &mut p,
        14,
        vec![st(StageCommand::ReorderEmitters {
            order: vec![EmitterId::Prop(pr(PR2)), EmitterId::Prop(pr(PR1))],
        })],
    );
    round_trip(
        &mut p,
        15,
        vec![st(StageCommand::SetHiddenNodes {
            prop: pr(PR2),
            hidden: NodeRangeSet(smallvec![3..9]),
        })],
    );
    round_trip(&mut p, 16, vec![add_view()]);
    round_trip(
        &mut p,
        17,
        vec![st(StageCommand::RemoveView {
            view: id::<lux_model::doc::stage_org::ViewKind>(VW1),
        })],
    );
    let _: ViewId = id(VW1);
}

#[test]
fn generic_set_on_m1e_anchors() {
    let mut p = processor();
    round_trip(&mut p, 1, vec![add_assembly(AS1, None, 0.0)]);
    round_trip(
        &mut p,
        2,
        vec![st(StageCommand::SetParent {
            target: TransformTarget::Prop(pr(PR2)),
            parent: Some(id(AS1)),
            keep_world: false,
        })],
    );
    let out = round_trip(
        &mut p,
        3,
        vec![cmd(serde_json::json!({"kind": "set", "args": {
            "path": format!("/stage/assemblies/{AS1}/transform/translation"),
            "value": [1.0, 2.0, 3.0]}}))],
    );
    assert!(out.dirty.stage.is_geometry_only(), "{:?}", out.dirty);
    assert!(out.dirty.stage.geometry.contains(&EmitterId::Prop(pr(PR2))));
    // Zero scale is rejected by the entity rules.
    let bad = apply_at(
        &mut p,
        1,
        4,
        vec![cmd(serde_json::json!({"kind": "set", "args": {
            "path": format!("/stage/assemblies/{AS1}/transform/scale"),
            "value": [0.0, 1.0, 1.0]}}))],
        Instant::now(),
    );
    assert!(bad.is_err());
}

/// A random M1e command against the demo doc and the fixed ids above (may be invalid in the
/// current state: rejected commands must leave the document untouched).
fn arb_m1e() -> impl Strategy<Value = Command> {
    let props = prop::sample::select(vec![PR1, PR2]);
    let small = -2.0f32..2.0;
    let gp1: GroupId = id(GP1);
    let se: SelectionId = id(SE1);
    let cv: CanvasId = id(CV1);
    prop_oneof![
        (props.clone(), small.clone(), small.clone()).prop_map(|(p, x, y)| st(
            StageCommand::NudgeTransform {
                props: vec![pr(p)],
                delta: [x, y, 0.0],
            }
        )),
        small.clone().prop_map(|x| add_assembly(AS1, None, x)),
        small.clone().prop_map(|x| add_assembly(AS2, Some(AS1), x)),
        Just(st(StageCommand::RemoveAssembly { assembly: id(AS1) })),
        Just(st(StageCommand::RemoveAssembly { assembly: id(AS2) })),
        (
            props.clone(),
            prop::sample::select(vec![None, Some(AS1), Some(AS2)]),
            any::<bool>()
        )
            .prop_map(|(p, a, k)| st(StageCommand::SetParent {
                target: TransformTarget::Prop(pr(p)),
                parent: a.map(asm),
                keep_world: k,
            })),
        Just(add_subprop(PR1)),
        Just(st(StageCommand::RemoveSubProp { subprop: id(SP1) })),
        props.clone().prop_map(|p| add_group(
            GP1,
            vec![GroupMember::Emitter {
                id: EmitterId::Prop(pr(p))
            }]
        )),
        Just(add_group(
            GP2,
            vec![
                GroupMember::Group { id: id(GP1) },
                GroupMember::SubProp {
                    prop: pr(PR1),
                    sub: id(SP1)
                }
            ]
        )),
        Just(st(StageCommand::RemoveGroup { group: id(GP1) })),
        Just(st(StageCommand::RemoveGroup { group: id(GP2) })),
        Just(save_selection(SelectionExpr::Or(vec![
            SelectionExpr::Group(gp1),
            SelectionExpr::SubProp(pr(PR1), id(SP1)),
            SelectionExpr::Strand(EmitterId::Prop(pr(PR2)), 1),
        ]))),
        Just(st(StageCommand::RemoveSelection { selection: se })),
        Just(add_canvas(SelectionExpr::Saved(se), Some(0))),
        Just(add_canvas(SelectionExpr::Group(gp1), None)),
        Just(st(StageCommand::RemoveCanvas { canvas: cv })),
        Just(st(StageCommand::FitCanvasToMembers { canvas: cv })),
        (props.clone(), any::<bool>()).prop_map(|(p, two)| st(StageCommand::SetTags {
            target: TaggableId::Prop(pr(p)),
            tags: if two {
                vec!["a".into(), "b/c".into()]
            } else {
                vec![]
            },
        })),
        Just(st(StageCommand::ReorderEmitters {
            order: vec![EmitterId::Prop(pr(PR2)), EmitterId::Prop(pr(PR1))],
        })),
        props
            .clone()
            .prop_map(|p| st(StageCommand::DuplicateEmitters {
                props: vec![pr(p)],
                offset: [0.5, 0.0, 0.0],
                ids: vec![],
            })),
        prop::sample::select(vec![Plane::Yz, Plane::Xz, Plane::Xy]).prop_map(|plane| st(
            StageCommand::Mirror {
                props: vec![pr(PR1), pr(PR2)],
                plane,
            }
        )),
        prop::sample::select(vec![AlignMode::Right, AlignMode::Top, AlignMode::CenterZ]).prop_map(
            |mode| st(StageCommand::Align {
                props: vec![pr(PR2), pr(PR1)],
                mode,
            })
        ),
        props
            .clone()
            .prop_map(|p| st(StageCommand::ConvertToPointCloud { prop: pr(p) })),
        small
            .clone()
            .prop_map(|x| st(StageCommand::SetPixelPositions {
                prop: pr(PR1),
                positions: vec![Some([x, 0.0, 0.0]); 300],
            })),
        (props.clone(), 0u32..50).prop_map(|(p, n)| st(StageCommand::SetHiddenNodes {
            prop: pr(p),
            hidden: NodeRangeSet(smallvec![n..n + 5]),
        })),
        Just(add_scenery(Some(AS1))),
        Just(st(StageCommand::RemoveScenery { scenery: id(SC1) })),
        Just(add_view()),
        Just(st(StageCommand::RemoveView { view: id(VW1) })),
        props.prop_map(|p| st(StageCommand::RemoveProp { prop: pr(p) })),
        Just(st(StageCommand::Import {
            format: ImportFormat::Points,
            data: "0,0,0\n0,1,0\n".into(),
        })),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// P-undo for the M1e stage commands.
    #[test]
    fn m1e_undo_all_restores_redo_all_replays(
        batches in prop::collection::vec(
            (prop::collection::vec(arb_m1e(), 1..3), 0u64..1500),
            1..20,
        )
    ) {
        let mut p = processor();
        let start = p.doc().clone();
        let mut mirror = view::snapshot(p.doc());
        let mut now = Instant::now();
        for (i, (cmds, dt)) in batches.into_iter().enumerate() {
            now += Duration::from_millis(dt);
            let before = p.doc().clone();
            match apply_at(&mut p, 1, i as u64 + 1, cmds, now) {
                Ok(out) => {
                    out.patch.unwrap().apply(&mut mirror).unwrap();
                    prop_assert_eq!(&mirror, &view::snapshot(p.doc()));
                }
                Err(_) => assert_same(p.doc(), &before),
            }
        }
        let end = p.doc().clone();
        let mut undone = 0;
        while p.history().can_undo() {
            let out = p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now).unwrap();
            out.patch.unwrap().apply(&mut mirror).unwrap();
            undone += 1;
        }
        assert_same(p.doc(), &start);
        prop_assert_eq!(&mirror, &view::snapshot(p.doc()));
        for _ in 0..undone {
            p.redo(&origin(1), &AnyCatalog, now).unwrap();
        }
        assert_same(p.doc(), &end);
    }
}
