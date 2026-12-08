//! Texture nodes (02 §3.5–3.6, §7.1, §15.8): `conv.field_to_tex`, `conv.project`,
//! `field.tex_as_field`.
//!
//! **Model.** A texture is a premultiplied linear RGBA image (no W plane; W reads 0) in a
//! texture register of the program. `conv.field_to_tex` is a *Texels-domain* kernel: the
//! compiler re-lowers it together with every upstream field kernel into one program evaluated
//! over the texture's texel grid (`Step::TexelKernel`), each texel at its centre mapped through
//! the inverse of the default planar canvas projection (texture u → stage X, v → stage Y over
//! the stage bounds), then refreshes the mip chain. `conv.project` / `field.tex_as_field` sample
//! a texture at each pixel's canvas UV (the normalised stage XY) with `SampleTex`; projection
//! filtering is bilinear, or trilinear at a mip level for `conv.project`'s `mip` filter.
//!
//! Stage canvases (per-prop projections) are M1e: until they land, every texture uses the one
//! default planar canvas, which is exactly invertible, so `project(field_to_tex(f)) ≈ f` up to
//! texel resolution.

use lux_core::Diagnostic;
use lux_model::doc::graph::{Elem, PortType};

use crate::ir::{Channel, IrBuilder, PixelAttr};
use crate::params::ParamRefs;
use crate::registry::{
    Category, NodeDescriptor, NodeRegistry, ParamDescriptor, PortDescriptor, Unit,
};

use super::common::{Def, Kern, desc, enumeration, float, int, port, pv};

/// `conv.field_to_tex` type ref.
pub const FIELD_TO_TEX: &str = "lux.conv.field_to_tex@1";
/// `conv.project` type ref.
pub const PROJECT: &str = "lux.conv.project@1";
/// `field.tex_as_field` type ref.
pub const TEX_AS_FIELD: &str = "lux.field.tex_as_field@1";

const TEX_IN: &[PortDescriptor] = &[port("in", "Texture", PortType::Texture, true)];

const F2T_PARAMS: &[ParamDescriptor] = &[
    int(
        "width",
        "Width",
        1,
        4096,
        128,
        "Texture width in texels (structural).",
    ),
    int(
        "height",
        "Height",
        1,
        4096,
        64,
        "Texture height in texels (structural).",
    ),
];

static F2T_DESC: NodeDescriptor = desc(
    FIELD_TO_TEX,
    Category::Conversion,
    "Field to texture",
    "Evaluates a colour field over a texture's texel grid through the inverse canvas \
     projection (Texels domain) and builds its mip chain. The field must be pure (no \
     materialized frames, masks or per-pixel state upstream). Inserted on `Field → Texture` \
     edges.",
    &[port("in", "Field", PortType::Field(Elem::Color), true)],
    &[port("out", "Texture", PortType::Texture, false)],
    F2T_PARAMS,
);

fn lower_pass(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let c = b.input_rgbwa(0);
    b.output(c);
    Ok(())
}

const FILTERS: &[(&str, &str)] = &[
    ("bilinear", "Bilinear"),
    ("mip", "Trilinear at a mip level"),
];

const PROJECT_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "filter",
        "Filter",
        FILTERS,
        0,
        false,
        "Sampling filter (structural).",
    ),
    float(
        "lod",
        "Mip level",
        0.0,
        12.0,
        1.0,
        Unit::None,
        "Mip level of the `mip` filter (0 = full resolution; each level halves it).",
    ),
];

static PROJECT_DESC: NodeDescriptor = desc(
    PROJECT,
    Category::Conversion,
    "Project",
    "Samples a texture at every pixel's canvas UV (the default planar projection of the \
     normalised stage XY): bilinear, or trilinear at a mip level. Inserted on `Texture → \
     Frame` edges.",
    TEX_IN,
    &[port("out", "Out", PortType::Frame, false)],
    PROJECT_PARAMS,
);

static TAF_DESC: NodeDescriptor = desc(
    TEX_AS_FIELD,
    Category::Field,
    "Texture as field",
    "A texture read as a lazy colour field (bilinear sample at the pixel's canvas UV); fuses \
     into downstream kernels. Inserted on `Texture → Field(Color)` edges.",
    TEX_IN,
    &[port("out", "Out", PortType::Field(Elem::Color), false)],
    &[],
);

/// Samples input texture 0 at the canvas UV of the pixel at mip level `lod`.
fn lower_sample(b: &mut IrBuilder, p: &ParamRefs, mip: &bool) -> Result<(), Diagnostic> {
    let u = b.attr(PixelAttr::PosNormX);
    let v = b.attr(PixelAttr::PosNormY);
    let lod = if *mip { pv(b, p, "lod") } else { b.konst(0.0) };
    let [r, g, bl, a] =
        [Channel::R, Channel::G, Channel::B, Channel::A].map(|c| b.sample_tex(0, c, u, v, lod));
    let zero = b.konst(0.0);
    b.output([r, g, bl, zero, a]);
    Ok(())
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &F2T_DESC,
            build: |_| Ok(Kern::built((), lower_pass)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PROJECT_DESC,
            build: |q| Ok(Kern::built(q.params.index("filter") == 1, lower_sample)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TAF_DESC,
            build: |_| Ok(Kern::built(false, lower_sample)),
            state: None,
        }
    );
}
