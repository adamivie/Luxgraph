//! Full conversion matrix and auto-converters (02 §3.5, §3.6).
//!
//! [`plan_conversion`] is the single source of the 02 §3.5 matrix: it returns the chain of
//! [`AutoConverter`]s the compiler inserts on an edge as hidden nodes with derived ids
//! (`hash(edge, kind)`, so their state keys are stable across recompiles). Each converter is an
//! ordinary registered node type ([`AutoConverter::node_type`], `lux.conv.*@1`) with a CPU
//! reference and the shared IR lowering, so fusion treats inserted converters exactly like user
//! nodes. [`crate::types::conversion`] is the M0 summary view of the same matrix.
//!
//! **Texture.** `PortType::Texture` is an image in texel space (rgba16float on the GPU,
//! `lux_render::texture::CpuImage` f32 planes on the CPU). It only reaches pixels through
//! `Project` (UV mapping, 02 §3.6) and only comes from pixels through `FieldToTex`. `TexAsField`
//! samples it as a `Field(Color)`. Kernels that write textures are in the Texels domain (fusion
//! rule M6).
//!
//! **Editor glyphs.** [`AutoConverter::glyph`] / [`AutoConverter::label`] give the wire glyph
//! Studio draws for an inserted converter (07 node editor, `graph.types` consumers).

use lux_model::doc::graph::{Elem, PortType};
use smallvec::SmallVec;
use thiserror::Error;

use crate::types::{Rate, rate_of};

/// Hidden converter node inserted on an edge (02 §3.6). `Splat` is M2 and absent.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum AutoConverter {
    /// `Texture → Frame` via the stage UV projection (`conv.project`).
    Project,
    /// `Field(Color) | PixelSignal(Color) → Frame` (evaluate at every pixel).
    Rasterize,
    /// `Field(Color) → Texture` (evaluate on a texel grid through the inverse projection).
    FieldToTex,
    /// `Texture → Field(Color)`: bilinear sample at the projected UV, kept lazy.
    TexAsField,
    /// Control `Color | Scalar → Frame` constant fill.
    Fill,
    /// `Scalar → Color` grey (`[v, v, v, 0]`), element-wise also `Field(Scalar) → Field(Color)`.
    Gray,
    /// `Vec3 → Color` (and `Field(Vec3) → Field(Color)`): `[x, y, z, 0]`.
    VecToColor,
    /// `Scalar | Int | Bool → Trigger`: rising edge when crossing 0.5 (hysteresis 0.45/0.55).
    EdgeDetect,
    /// `Trigger → Scalar`: 1 on frames with at least one event, else 0.
    Pulse,
    /// `Selection → Frame`: white with α = 1 inside the selection, transparent outside.
    SelectionMask,
    /// `Selection → PixelSignal(Scalar)`: 1 inside, 0 outside (promotes freely to
    /// `Field(Scalar)`, 02 §3.5 footnote 8).
    SelectionField,
}

impl AutoConverter {
    /// Every converter, in a stable order (descriptor export, tests).
    pub const ALL: [Self; 11] = [
        Self::Project,
        Self::Rasterize,
        Self::FieldToTex,
        Self::TexAsField,
        Self::Fill,
        Self::Gray,
        Self::VecToColor,
        Self::EdgeDetect,
        Self::Pulse,
        Self::SelectionMask,
        Self::SelectionField,
    ];

    /// Registered node type implementing the converter (also usable as an explicit node).
    #[must_use]
    pub const fn node_type(self) -> &'static str {
        match self {
            Self::Project => "lux.conv.project@1",
            Self::Rasterize => "lux.conv.rasterize@1",
            Self::FieldToTex => "lux.conv.field_to_tex@1",
            Self::TexAsField => "lux.field.tex_as_field@1",
            Self::Fill => "lux.conv.fill@1",
            Self::Gray => "lux.conv.gray@1",
            Self::VecToColor => "lux.conv.vec_to_color@1",
            Self::EdgeDetect => "lux.conv.edge@1",
            Self::Pulse => "lux.conv.pulse@1",
            Self::SelectionMask => "lux.conv.selection_mask@1",
            Self::SelectionField => "lux.conv.selection_field@1",
        }
    }

    /// Stable small tag mixed into the derived node id `hash(edge, kind)` (never reorder).
    #[must_use]
    pub const fn tag(self) -> u8 {
        match self {
            Self::Project => 1,
            Self::Rasterize => 2,
            Self::FieldToTex => 3,
            Self::TexAsField => 4,
            Self::Fill => 5,
            Self::Gray => 6,
            Self::VecToColor => 7,
            Self::EdgeDetect => 8,
            Self::Pulse => 9,
            Self::SelectionMask => 10,
            Self::SelectionField => 11,
        }
    }

    /// Short glyph drawn on the wire by the node editor (07).
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Project => "⧉",
            Self::Rasterize => "▦",
            Self::FieldToTex => "▣",
            Self::TexAsField => "◫",
            Self::Fill => "■",
            Self::Gray => "◐",
            Self::VecToColor => "⬡",
            Self::EdgeDetect => "⎍",
            Self::Pulse => "⏉",
            Self::SelectionMask => "◩",
            Self::SelectionField => "◪",
        }
    }

    /// Human-readable label (tooltip of the glyph).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "Project texture onto pixels",
            Self::Rasterize => "Rasterize",
            Self::FieldToTex => "Field to texture",
            Self::TexAsField => "Texture as field",
            Self::Fill => "Fill",
            Self::Gray => "Grey",
            Self::VecToColor => "Vector to colour",
            Self::EdgeDetect => "Edge detect",
            Self::Pulse => "Pulse",
            Self::SelectionMask => "Selection mask",
            Self::SelectionField => "Selection field",
        }
    }

    /// Output type of the converter applied to a value of type `src` (`None` if it does not
    /// apply). Used by the compiler to type the hidden node's output.
    #[must_use]
    pub fn output(self, src: PortType) -> Option<PortType> {
        use PortType as T;
        Some(match (self, src) {
            (Self::Project, T::Texture) => T::Frame,
            (Self::TexAsField, T::Texture) => T::Field(Elem::Color),
            (Self::Rasterize, T::Field(Elem::Color) | T::PixelSignal(Elem::Color)) => T::Frame,
            (Self::FieldToTex, T::Field(Elem::Color)) => T::Texture,
            (Self::Fill, T::Scalar | T::Color) => T::Frame,
            (Self::Gray, T::Scalar) => T::Color,
            (Self::Gray, T::Field(Elem::Scalar)) => T::Field(Elem::Color),
            (Self::Gray, T::PixelSignal(Elem::Scalar)) => T::PixelSignal(Elem::Color),
            (Self::VecToColor, T::Vec3) => T::Color,
            (Self::VecToColor, T::Field(Elem::Vec3)) => T::Field(Elem::Color),
            (Self::VecToColor, T::PixelSignal(Elem::Vec3)) => T::PixelSignal(Elem::Color),
            (Self::EdgeDetect, T::Scalar | T::Int | T::Bool) => T::Trigger,
            (Self::Pulse, T::Trigger) => T::Scalar,
            (Self::SelectionMask, T::Selection) => T::Frame,
            (Self::SelectionField, T::Selection) => T::PixelSignal(Elem::Scalar),
            _ => return None,
        })
    }
}

/// Converter chain for one edge, in application order (empty = types already equal).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ConversionPlan {
    /// Converters to insert, source side first.
    pub chain: SmallVec<[AutoConverter; 2]>,
    /// After the chain, the value is promoted for free (rate lift / broadcast / PixelSignal →
    /// Field / Int ↔ Bool ↔ Scalar refinement): a lowering detail, no node.
    pub promote: bool,
}

impl ConversionPlan {
    /// Identity (same type).
    #[must_use]
    pub fn same() -> Self {
        Self::default()
    }

    fn promote() -> Self {
        Self {
            chain: SmallVec::new(),
            promote: true,
        }
    }

    fn via(chain: &[AutoConverter], promote: bool) -> Self {
        Self {
            chain: chain.iter().copied().collect(),
            promote,
        }
    }

    /// True when no converter node and no promotion is needed.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.chain.is_empty() && !self.promote
    }
}

/// Why an edge cannot be converted (diagnostic `E0302`, 02 §19).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ConversionError {
    /// No row of the 02 §3.5 matrix connects the two types.
    #[error("cannot connect {src} to {dst}")]
    Incompatible {
        /// Source port type.
        src: PortType,
        /// Destination port type.
        dst: PortType,
    },
    /// Higher-rate value into a lower-rate port (e.g. `Frame → Scalar` without `Readback`).
    #[error("rate mismatch: {src} cannot feed {dst}; insert a reduction node (Average/Probe)")]
    RateMismatch {
        /// Source port type.
        src: PortType,
        /// Destination port type.
        dst: PortType,
    },
    /// The converter exists but not in M1 (e.g. `Splat`).
    #[error("conversion {src} -> {dst} needs {what}, not available in this milestone")]
    NotInMilestone {
        /// Source port type.
        src: PortType,
        /// Destination port type.
        dst: PortType,
        /// Missing converter name.
        what: &'static str,
    },
}

impl ConversionError {
    /// Diagnostic code (02 §6.17): `E0301` for rate errors, `E0201` for type mismatches,
    /// `E0202` for converters outside the milestone.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::RateMismatch { .. } => "E0301",
            Self::Incompatible { .. } => "E0201",
            Self::NotInMilestone { .. } => "E0202",
        }
    }
}

/// Element of a lazy per-pixel type (`Frame` counts as `Color`).
#[must_use]
pub const fn elem_of(t: PortType) -> Option<Elem> {
    match t {
        PortType::Field(e) | PortType::PixelSignal(e) => Some(e),
        PortType::Frame => Some(Elem::Color),
        _ => None,
    }
}

/// The control type matching an element (`Scalar → Scalar`, `Color → Color`, …).
#[must_use]
pub const fn control_of(e: Elem) -> PortType {
    match e {
        Elem::Scalar => PortType::Scalar,
        Elem::Vec2 => PortType::Vec2,
        Elem::Vec3 => PortType::Vec3,
        Elem::Color => PortType::Color,
    }
}

/// Element of a control type (`Scalar | Int | Bool → Scalar`, `Vec2`, `Vec3`, `Color`).
#[must_use]
pub const fn control_elem(t: PortType) -> Option<Elem> {
    match t {
        PortType::Scalar | PortType::Int | PortType::Bool => Some(Elem::Scalar),
        PortType::Vec2 => Some(Elem::Vec2),
        PortType::Vec3 => Some(Elem::Vec3),
        PortType::Color => Some(Elem::Color),
        _ => None,
    }
}

/// The 02 §3.5 matrix: the converter chain for `src → dst` (phase 5 of 02 §6.1).
///
/// # Errors
/// [`ConversionError`] when the matrix has no entry (the compiler reports it with a quick-fix
/// from [`crate::quickfix`]).
pub fn plan_conversion(src: PortType, dst: PortType) -> Result<ConversionPlan, ConversionError> {
    use AutoConverter as A;
    use PortType as T;
    if src == dst {
        return Ok(ConversionPlan::same());
    }
    let incompatible = Err(ConversionError::Incompatible { src, dst });
    // R2: Render → Control needs an explicit reduction node.
    if rate_of(src) == Rate::Render && matches!(rate_of(dst), Rate::Control | Rate::Compile) {
        return Err(ConversionError::RateMismatch { src, dst });
    }
    match (src, dst) {
        // Frame row.
        (T::Frame, T::Texture) => Err(ConversionError::NotInMilestone {
            src,
            dst,
            what: "Splat (Frame → Texture)",
        }),
        // Texture row.
        (T::Texture, T::Frame) => Ok(ConversionPlan::via(&[A::Project], false)),
        (T::Texture, T::Field(Elem::Color)) => Ok(ConversionPlan::via(&[A::TexAsField], false)),
        // Lazy per-pixel rows (Field and PixelSignal share the IR).
        (T::Field(e) | T::PixelSignal(e), _) if elem_of(dst).is_some() || dst == T::Texture => {
            lazy_to(src, e, dst)
        }
        // Control rows.
        (T::Scalar, T::Frame) => Ok(ConversionPlan::via(&[A::Fill], false)),
        (T::Color, T::Frame) => Ok(ConversionPlan::via(&[A::Fill], false)),
        (T::Scalar, T::Field(_) | T::PixelSignal(_)) => Ok(ConversionPlan::promote()),
        (T::Color, T::Field(Elem::Color) | T::PixelSignal(Elem::Color)) => {
            Ok(ConversionPlan::promote())
        }
        (T::Vec2, T::Field(Elem::Vec2) | T::PixelSignal(Elem::Vec2)) => {
            Ok(ConversionPlan::promote())
        }
        (T::Vec3, T::Field(Elem::Vec3) | T::PixelSignal(Elem::Vec3)) => {
            Ok(ConversionPlan::promote())
        }
        (T::Vec3, T::Field(Elem::Color) | T::PixelSignal(Elem::Color)) => {
            Ok(ConversionPlan::via(&[A::VecToColor], true))
        }
        (T::Scalar | T::Int | T::Bool, T::Scalar | T::Int | T::Bool) => {
            Ok(ConversionPlan::promote())
        }
        (T::Scalar | T::Int | T::Bool, T::Vec2 | T::Vec3 | T::Vec4) => {
            Ok(ConversionPlan::promote())
        }
        (T::Scalar, T::Color) => Ok(ConversionPlan::via(&[A::Gray], false)),
        (T::Scalar | T::Int | T::Bool, T::Trigger) => {
            Ok(ConversionPlan::via(&[A::EdgeDetect], false))
        }
        (T::Vec3, T::Color) => Ok(ConversionPlan::via(&[A::VecToColor], false)),
        (T::Trigger, T::Scalar) => Ok(ConversionPlan::via(&[A::Pulse], false)),
        (T::Trigger, T::Bool | T::Int) => Ok(ConversionPlan::via(&[A::Pulse], true)),
        // Selection row.
        (T::Selection, T::Frame) => Ok(ConversionPlan::via(&[A::SelectionMask], false)),
        (T::Selection, T::Field(Elem::Scalar)) => {
            Ok(ConversionPlan::via(&[A::SelectionField], true))
        }
        (T::Selection, T::PixelSignal(Elem::Scalar)) => {
            Ok(ConversionPlan::via(&[A::SelectionField], false))
        }
        (T::Selection, T::Field(Elem::Color)) => {
            Ok(ConversionPlan::via(&[A::SelectionField, A::Gray], true))
        }
        (T::Selection, T::PixelSignal(Elem::Color)) => {
            Ok(ConversionPlan::via(&[A::SelectionField, A::Gray], false))
        }
        _ => incompatible,
    }
}

/// `Field(e) | PixelSignal(e) → dst` where `dst` is per-pixel or `Texture`.
fn lazy_to(src: PortType, e: Elem, dst: PortType) -> Result<ConversionPlan, ConversionError> {
    use AutoConverter as A;
    use PortType as T;
    let to_color: SmallVec<[AutoConverter; 2]> = match lift_elem(e, Elem::Color) {
        Some(c) => smallvec::smallvec![c],
        None if e == Elem::Color => SmallVec::new(),
        None => return Err(ConversionError::Incompatible { src, dst }),
    };
    let src_is_signal = matches!(src, T::PixelSignal(_));
    match dst {
        T::Frame => {
            let mut chain = to_color;
            chain.push(A::Rasterize);
            Ok(ConversionPlan {
                chain,
                promote: false,
            })
        }
        T::Texture => {
            if src_is_signal {
                // PixelSignal → Texture goes through Frame (Splat, M2).
                return Err(ConversionError::NotInMilestone {
                    src,
                    dst,
                    what: "Splat (PixelSignal → Frame → Texture)",
                });
            }
            let mut chain = to_color;
            chain.push(A::FieldToTex);
            Ok(ConversionPlan {
                chain,
                promote: false,
            })
        }
        T::Field(d) | T::PixelSignal(d) => {
            // Field → PixelSignal is not free (a Field reads position).
            if !src_is_signal && matches!(dst, T::PixelSignal(_)) {
                return Err(ConversionError::Incompatible { src, dst });
            }
            let category_change = src_is_signal && matches!(dst, T::Field(_));
            if d == e {
                return Ok(ConversionPlan {
                    chain: SmallVec::new(),
                    promote: category_change,
                });
            }
            match lift_elem(e, d) {
                Some(c) => Ok(ConversionPlan {
                    chain: smallvec::smallvec![c],
                    promote: category_change,
                }),
                None => Err(ConversionError::Incompatible { src, dst }),
            }
        }
        _ => Err(ConversionError::Incompatible { src, dst }),
    }
}

/// Element-wise lift of a converter (`Vec3 → Color` also converts `Field(Vec3) →
/// Field(Color)`). `None` when the elements are equal or no implicit converter exists.
#[must_use]
pub fn lift_elem(src: Elem, dst: Elem) -> Option<AutoConverter> {
    match (src, dst) {
        (Elem::Scalar, Elem::Color) => Some(AutoConverter::Gray),
        (Elem::Vec3, Elem::Color) => Some(AutoConverter::VecToColor),
        _ => None,
    }
}

/// Applies a chain to `src` and returns the resulting type (before the final promotion), or
/// `None` if a converter does not apply (a matrix bug; tested exhaustively).
#[must_use]
pub fn chain_output(src: PortType, chain: &[AutoConverter]) -> Option<PortType> {
    chain.iter().try_fold(src, |t, c| c.output(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TYPES: [PortType; 22] = [
        PortType::Frame,
        PortType::Texture,
        PortType::Field(Elem::Scalar),
        PortType::Field(Elem::Vec2),
        PortType::Field(Elem::Vec3),
        PortType::Field(Elem::Color),
        PortType::PixelSignal(Elem::Scalar),
        PortType::PixelSignal(Elem::Vec2),
        PortType::PixelSignal(Elem::Vec3),
        PortType::PixelSignal(Elem::Color),
        PortType::Scalar,
        PortType::Int,
        PortType::Bool,
        PortType::Vec2,
        PortType::Vec3,
        PortType::Vec4,
        PortType::Color,
        PortType::Trigger,
        PortType::AudioFeatures,
        PortType::Selection,
        PortType::Geometry,
        PortType::Field(Elem::Color),
    ];

    fn ok(src: PortType, dst: PortType) -> ConversionPlan {
        plan_conversion(src, dst).unwrap_or_else(|e| panic!("{src} -> {dst}: {e}"))
    }

    /// The 02 §3.5 table, row by row (A = auto chain, ↑ = promote, ✗ = error).
    #[test]
    fn matrix_table() {
        use AutoConverter as A;
        use PortType as T;
        let fc = T::Field(Elem::Color);
        let fs = T::Field(Elem::Scalar);
        let pc = T::PixelSignal(Elem::Color);
        // Frame.
        assert!(matches!(
            plan_conversion(T::Frame, T::Texture),
            Err(ConversionError::NotInMilestone { .. })
        ));
        assert!(matches!(
            plan_conversion(T::Frame, T::Scalar),
            Err(ConversionError::RateMismatch { .. })
        ));
        assert!(plan_conversion(T::Frame, fc).is_err());
        assert!(plan_conversion(T::Frame, T::Selection).is_err());
        // Texture.
        assert_eq!(&*ok(T::Texture, T::Frame).chain, &[A::Project]);
        assert_eq!(&*ok(T::Texture, fc).chain, &[A::TexAsField]);
        assert!(plan_conversion(T::Texture, pc).is_err());
        // Field·C.
        assert_eq!(&*ok(fc, T::Frame).chain, &[A::Rasterize]);
        assert_eq!(&*ok(fc, T::Texture).chain, &[A::FieldToTex]);
        assert!(plan_conversion(fc, pc).is_err());
        // PixelSignal·C.
        assert_eq!(&*ok(pc, T::Frame).chain, &[A::Rasterize]);
        assert!(ok(pc, fc).promote && ok(pc, fc).chain.is_empty());
        assert!(plan_conversion(pc, T::Texture).is_err());
        // Field·Scalar.
        assert_eq!(&*ok(fs, T::Frame).chain, &[A::Gray, A::Rasterize]);
        assert_eq!(&*ok(fs, T::Texture).chain, &[A::Gray, A::FieldToTex]);
        assert_eq!(&*ok(fs, fc).chain, &[A::Gray]);
        // Scalar.
        assert_eq!(&*ok(T::Scalar, T::Frame).chain, &[A::Fill]);
        assert!(ok(T::Scalar, fc).promote);
        assert!(ok(T::Scalar, pc).promote);
        assert!(ok(T::Scalar, T::Vec3).promote);
        assert_eq!(&*ok(T::Scalar, T::Color).chain, &[A::Gray]);
        assert_eq!(&*ok(T::Scalar, T::Trigger).chain, &[A::EdgeDetect]);
        assert!(plan_conversion(T::Scalar, T::Texture).is_err());
        // Int / Bool.
        assert!(ok(T::Int, T::Scalar).promote && ok(T::Bool, T::Scalar).promote);
        assert!(ok(T::Int, T::Vec2).promote);
        assert!(plan_conversion(T::Int, T::Color).is_err());
        assert!(plan_conversion(T::Bool, T::Frame).is_err());
        assert_eq!(&*ok(T::Bool, T::Trigger).chain, &[A::EdgeDetect]);
        // Vec3.
        assert_eq!(&*ok(T::Vec3, T::Color).chain, &[A::VecToColor]);
        assert!(ok(T::Vec3, T::Field(Elem::Vec3)).promote);
        assert!(plan_conversion(T::Vec3, T::Vec2).is_err());
        assert!(plan_conversion(T::Vec3, T::Vec4).is_err());
        assert!(plan_conversion(T::Vec3, T::Scalar).is_err());
        // Color.
        assert_eq!(&*ok(T::Color, T::Frame).chain, &[A::Fill]);
        assert!(ok(T::Color, fc).promote);
        assert!(plan_conversion(T::Color, T::Scalar).is_err());
        assert!(plan_conversion(T::Color, T::Vec4).is_err());
        // Trigger.
        assert_eq!(&*ok(T::Trigger, T::Scalar).chain, &[A::Pulse]);
        assert!(plan_conversion(T::Trigger, T::Frame).is_err());
        // AudioFeatures and Geometry: explicit only.
        for d in ALL_TYPES {
            if d != T::AudioFeatures {
                assert!(plan_conversion(T::AudioFeatures, d).is_err());
            }
            if d != T::Geometry {
                assert!(plan_conversion(T::Geometry, d).is_err());
            }
        }
        // Selection.
        assert_eq!(&*ok(T::Selection, T::Frame).chain, &[A::SelectionMask]);
        assert_eq!(&*ok(T::Selection, fs).chain, &[A::SelectionField]);
        assert_eq!(&*ok(T::Selection, fc).chain, &[A::SelectionField, A::Gray]);
        assert!(plan_conversion(T::Selection, T::Scalar).is_err());
        // Vec* never pad/truncate.
        assert!(plan_conversion(T::Vec2, T::Vec3).is_err());
        assert!(plan_conversion(T::Vec4, T::Vec2).is_err());
    }

    /// Every chain the matrix returns type-checks converter by converter and ends at the
    /// destination (up to the free promotion).
    #[test]
    fn chains_type_check() {
        for src in ALL_TYPES {
            for dst in ALL_TYPES {
                let Ok(plan) = plan_conversion(src, dst) else {
                    continue;
                };
                let out = chain_output(src, &plan.chain)
                    .unwrap_or_else(|| panic!("{src} -> {dst}: {:?} does not apply", plan.chain));
                if plan.promote {
                    assert_ne!(out, dst, "{src} -> {dst}: promote flag on an exact chain");
                    // The promotion itself must be a chain-free matrix entry.
                    let p = plan_conversion(out, dst).expect("promotion step exists");
                    assert!(p.chain.is_empty() && p.promote, "{out} -> {dst}");
                } else {
                    assert_eq!(out, dst, "{src} -> {dst}: chain {:?}", plan.chain);
                }
            }
        }
    }

    #[test]
    fn errors_have_codes() {
        let e = plan_conversion(PortType::Frame, PortType::Scalar).unwrap_err();
        assert_eq!(e.code(), "E0301");
        let e = plan_conversion(PortType::Selection, PortType::Scalar).unwrap_err();
        assert_eq!(e.code(), "E0201");
        let e = plan_conversion(PortType::Frame, PortType::Texture).unwrap_err();
        assert_eq!(e.code(), "E0202");
    }

    #[test]
    fn converter_metadata_is_unique() {
        let mut tags: Vec<u8> = AutoConverter::ALL.iter().map(|c| c.tag()).collect();
        tags.sort_unstable();
        tags.dedup();
        assert_eq!(tags.len(), AutoConverter::ALL.len());
        let mut tys: Vec<&str> = AutoConverter::ALL.iter().map(|c| c.node_type()).collect();
        tys.sort_unstable();
        tys.dedup();
        assert_eq!(tys.len(), AutoConverter::ALL.len());
        for c in AutoConverter::ALL {
            assert!(!c.glyph().is_empty() && !c.label().is_empty());
        }
    }

    #[test]
    fn lift() {
        assert_eq!(
            lift_elem(Elem::Vec3, Elem::Color),
            Some(AutoConverter::VecToColor)
        );
        assert_eq!(
            lift_elem(Elem::Scalar, Elem::Color),
            Some(AutoConverter::Gray)
        );
        assert_eq!(lift_elem(Elem::Color, Elem::Color), None);
        assert_eq!(lift_elem(Elem::Color, Elem::Scalar), None);
    }
}
