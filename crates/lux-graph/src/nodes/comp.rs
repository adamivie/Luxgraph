//! Compositing and selection (02 §15.4/§15.6, M0 subset): `comp.blend`,
//! `comp.selection_mask`, `sel.by_tag`.

use std::borrow::Cow;

use lux_core::Diagnostic;
use lux_model::doc::graph::{ErrorPolicy, PortType, TypeClass};
use lux_stage::PixelSet;
use lux_stage::doc::SelectionExpr;

use crate::ir::IrBuilder;
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, BuiltinOp, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};

use super::common::{Def, Kern, boolean, enumeration, float, port, pv, text, var_port};

/// `comp.blend` type ref.
pub const BLEND: &str = "lux.comp.blend@1";
/// `comp.selection_mask` type ref.
pub const SELECTION_MASK: &str = "lux.comp.selection_mask@1";
/// `sel.by_tag` type ref.
pub const BY_TAG: &str = "lux.sel.by_tag@1";

/// Blend mode options in `BlendMode::index()` order (M0 set).
pub const BLEND_MODES: &[(&str, &str)] = &[
    ("normal", "Normal"),
    ("add", "Add"),
    ("multiply", "Multiply"),
    ("screen", "Screen"),
    ("max", "Max"),
];

const BLEND_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "mode",
        "Mode",
        BLEND_MODES,
        0,
        true,
        "Blend mode (02 §5.5).",
    ),
    float(
        "opacity",
        "Opacity",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "Layer opacity.",
    ),
];

const BLEND_IN: &[PortDescriptor] = &[
    var_port("a", "Base", TypeClass::Spatial, true),
    var_port("b", "Layer", TypeClass::Spatial, false),
];
const BLEND_OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Spatial, false)];

static BLEND_DESC: NodeDescriptor = NodeDescriptor {
    ty: BLEND,
    category: Category::Composite,
    label: "Blend",
    doc: "Composites layer `b` over base `a` with a premultiplied linear-light blend mode.",
    inputs: Cow::Borrowed(BLEND_IN),
    outputs: Cow::Borrowed(BLEND_OUT),
    params: Cow::Borrowed(BLEND_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

const MASK_PARAMS: &[ParamDescriptor] = &[boolean(
    "invert",
    "Invert",
    false,
    true,
    "Keep the pixels outside the selection instead.",
)];

const MASK_IN: &[PortDescriptor] = &[
    var_port("in", "In", TypeClass::Spatial, true),
    port("selection", "Selection", PortType::Selection, true),
];
const MASK_OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Spatial, false)];

static MASK_DESC: NodeDescriptor = NodeDescriptor {
    ty: SELECTION_MASK,
    category: Category::Composite,
    label: "Selection mask",
    doc: "Keeps its input inside a selection and makes it transparent black outside.",
    inputs: Cow::Borrowed(MASK_IN),
    outputs: Cow::Borrowed(MASK_OUT),
    params: Cow::Borrowed(MASK_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

const TAG_PARAMS: &[ParamDescriptor] =
    &[text("tag", "Tag", "", "Prop tag to select (structural).")];
const TAG_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Selection, false)];

static TAG_DESC: NodeDescriptor = NodeDescriptor {
    ty: BY_TAG,
    category: Category::Selection,
    label: "Select by tag",
    doc: "All pixels of props carrying `tag` (resolved at compile time).",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(TAG_OUT),
    params: Cow::Borrowed(TAG_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

/// Dense 0/1 mask of `set` over `n` pixels.
#[must_use]
pub fn mask_of(set: &PixelSet, n: u32) -> Box<[f32]> {
    let mut m = vec![0.0f32; n as usize];
    for r in set.iter_ranges() {
        let s = (r.start as usize).min(m.len());
        let e = (r.start as usize + r.len as usize).min(m.len());
        m[s..e].fill(1.0);
    }
    m.into_boxed_slice()
}

/// Build-time mask of a `comp.selection_mask` node.
struct MaskCfg(Box<[f32]>);

fn lower_mask(b: &mut IrBuilder, p: &ParamRefs, mask: &MaskCfg) -> Result<(), Diagnostic> {
    let m = b.mask(mask.0.clone());
    let inv = pv(b, p, "invert");
    let one = b.konst(1.0);
    let nm = b.sub(one, m);
    let k = b.mix(m, nm, inv);
    let c = b.input_rgbwa(0);
    let out = c.map(|v| b.mul(v, k));
    b.output(out);
    Ok(())
}

fn build_mask(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let n = req.stage.table().len;
    let mask = match req.selections.get(1).copied().flatten() {
        Some(set) => mask_of(set, n),
        None => vec![0.0; n as usize].into_boxed_slice(),
    };
    Ok(Kern::built(MaskCfg(mask), lower_mask))
}

fn build_tag(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let tag = req.params.text("tag").unwrap_or("").trim();
    if tag.is_empty() {
        return Ok(BuiltNode::Selection(PixelSet::Empty));
    }
    let expr = SelectionExpr::Tag(tag.into());
    Ok(BuiltNode::Selection(lux_stage::resolve(
        &expr,
        req.doc_stage,
        req.stage.table(),
    )))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &BLEND_DESC,
            build: |_| Ok(BuiltNode::Builtin(BuiltinOp::Blend)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &MASK_DESC,
            build: build_mask,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TAG_DESC,
            build: build_tag,
            state: None,
        }
    );
}
