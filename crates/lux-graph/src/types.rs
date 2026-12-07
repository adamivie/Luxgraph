//! Port types (02 §3), the M0 implicit-conversion rule set, rates and the domain join used by
//! type inference.

pub use lux_model::doc::graph::{Elem, PortType, PortTypeSpec, TypeClass, VarId};

/// Evaluation rate of a value (02 §3.2). Ordered: `Compile < Control < Render`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rate {
    /// Fixed for the life of a program (Selection, Geometry, structural params).
    Compile,
    /// Once per render tick (Scalar, Vec, Color, …).
    Control,
    /// Per pixel (Frame, Texture, Field, PixelSignal).
    Render,
}

/// Rate of a port type (02 §3.1). `Trigger` is event-rate and delivered at control rate.
#[must_use]
pub const fn rate_of(t: PortType) -> Rate {
    match t {
        PortType::Frame | PortType::Texture | PortType::Field(_) | PortType::PixelSignal(_) => {
            Rate::Render
        }
        PortType::Selection | PortType::Geometry => Rate::Compile,
        PortType::Scalar
        | PortType::Int
        | PortType::Bool
        | PortType::Vec2
        | PortType::Vec3
        | PortType::Vec4
        | PortType::Color
        | PortType::Trigger
        | PortType::AudioFeatures => Rate::Control,
    }
}

/// True for the per-pixel types the CPU Pixel VM materialises as frame registers
/// (`Frame`, `Field<_>`, `PixelSignal<_>`).
#[must_use]
pub const fn is_pointwise(t: PortType) -> bool {
    matches!(
        t,
        PortType::Frame | PortType::Field(_) | PortType::PixelSignal(_)
    )
}

/// True for control-rate values held in control registers (`[f32; 4]`).
#[must_use]
pub const fn is_control(t: PortType) -> bool {
    matches!(rate_of(t), Rate::Control)
}

/// How a value of type `src` reaches an input of type `dst` (02 §3.5, M0 subset).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Conversion {
    /// Identical type.
    Same,
    /// Free promotion (rate lift / constant broadcast / PixelSignal → Field), no node.
    Promote,
    /// Auto-inserted `Rasterize` (Field/PixelSignal → Frame); the only M0 auto-converter.
    Rasterize,
    /// Incompatible (or needs a converter that is not available in M0).
    Incompatible,
}

/// M0 compatibility matrix (02 §3.5 restricted to the M0 port types; errata M0 scope).
#[must_use]
pub fn conversion(src: PortType, dst: PortType) -> Conversion {
    use PortType as T;
    if src == dst {
        return Conversion::Same;
    }
    match (src, dst) {
        (T::Field(Elem::Color) | T::PixelSignal(Elem::Color), T::Frame) => Conversion::Rasterize,
        // 02 §3.5 footnote 5: PixelSignal → Field is the same IR, different UI category.
        (T::PixelSignal(a), T::Field(b)) if a == b => Conversion::Promote,
        (T::Scalar | T::Int | T::Bool, T::Scalar | T::Int | T::Bool) => Conversion::Promote,
        (T::Scalar, T::Color | T::Vec2 | T::Vec3 | T::Vec4) => Conversion::Promote,
        (T::Scalar | T::Color, T::Field(Elem::Color) | T::PixelSignal(Elem::Color)) => {
            Conversion::Promote
        }
        _ => Conversion::Incompatible,
    }
}

/// Class membership of a concrete type (02 §3.4).
#[must_use]
pub fn class_contains(class: TypeClass, t: PortType) -> bool {
    use PortType as T;
    match class {
        TypeClass::Numeric => matches!(
            t,
            T::Scalar | T::Int | T::Vec2 | T::Vec3 | T::Vec4 | T::Color
        ),
        TypeClass::Elem => matches!(t, T::Scalar | T::Vec2 | T::Vec3 | T::Color),
        TypeClass::Spatial => matches!(
            t,
            T::Frame | T::Texture | T::Field(Elem::Color) | T::PixelSignal(Elem::Color)
        ),
        TypeClass::Pointwise => is_pointwise(t),
        TypeClass::ControlAny => is_control(t),
        TypeClass::Any => true,
    }
}

/// Default binding of an unconstrained type variable (02 §6.3 step 4).
#[must_use]
pub const fn class_default(class: TypeClass) -> PortType {
    match class {
        TypeClass::Numeric | TypeClass::Elem | TypeClass::ControlAny => PortType::Scalar,
        TypeClass::Spatial | TypeClass::Pointwise | TypeClass::Any => PortType::Field(Elem::Color),
    }
}

/// Domain level of a value for the lifted-node domain join (02 §3.4 table).
const fn domain_level(t: PortType) -> u8 {
    match t {
        PortType::Frame => 3,
        PortType::Field(_) => 2,
        PortType::PixelSignal(_) => 1,
        _ => 0,
    }
}

/// Domain join of two types bound to the same `Pointwise`/`Spatial` variable (02 §3.4):
/// `Control ⊔ X = X`, `Field ⊔ PixelSignal = Field`, anything ⊔ `Frame` = `Frame`. Element
/// types must agree; `None` means the two cannot be joined.
#[must_use]
pub fn domain_join(a: PortType, b: PortType) -> Option<PortType> {
    let (la, lb) = (domain_level(a), domain_level(b));
    let elem = |t: PortType| match t {
        PortType::Field(e) | PortType::PixelSignal(e) => Some(e),
        PortType::Frame => Some(Elem::Color),
        _ => None,
    };
    match (la, lb) {
        (0, 0) => (a == b).then_some(a),
        (0, _) => Some(b),
        (_, 0) => Some(a),
        _ => {
            if elem(a) != elem(b) {
                return None;
            }
            match la.max(lb) {
                3 => Some(PortType::Frame),
                2 => Some(PortType::Field(elem(a).unwrap_or(Elem::Color))),
                _ => Some(a),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterize_is_the_auto_converter() {
        assert_eq!(
            conversion(PortType::Field(Elem::Color), PortType::Frame),
            Conversion::Rasterize
        );
        assert_eq!(
            conversion(PortType::PixelSignal(Elem::Color), PortType::Frame),
            Conversion::Rasterize
        );
        assert_eq!(
            conversion(PortType::Frame, PortType::Field(Elem::Color)),
            Conversion::Incompatible
        );
        assert_eq!(
            conversion(PortType::Scalar, PortType::Scalar),
            Conversion::Same
        );
        assert_eq!(
            conversion(PortType::Frame, PortType::Selection),
            Conversion::Incompatible
        );
        assert_eq!(
            conversion(
                PortType::PixelSignal(Elem::Color),
                PortType::Field(Elem::Color)
            ),
            Conversion::Promote
        );
        assert_eq!(
            conversion(PortType::Color, PortType::Field(Elem::Color)),
            Conversion::Promote
        );
        assert_eq!(
            conversion(PortType::Color, PortType::Frame),
            Conversion::Incompatible
        );
        assert_eq!(
            conversion(PortType::Frame, PortType::Scalar),
            Conversion::Incompatible
        );
    }

    #[test]
    fn rates() {
        assert_eq!(rate_of(PortType::Frame), Rate::Render);
        assert_eq!(rate_of(PortType::Color), Rate::Control);
        assert_eq!(rate_of(PortType::Selection), Rate::Compile);
        assert!(Rate::Compile < Rate::Control && Rate::Control < Rate::Render);
    }

    #[test]
    fn join_table() {
        let f = PortType::Field(Elem::Color);
        let p = PortType::PixelSignal(Elem::Color);
        let fr = PortType::Frame;
        let c = PortType::Color;
        assert_eq!(domain_join(c, f), Some(f));
        assert_eq!(domain_join(f, p), Some(f));
        assert_eq!(domain_join(p, p), Some(p));
        assert_eq!(domain_join(p, fr), Some(fr));
        assert_eq!(domain_join(fr, c), Some(fr));
        assert_eq!(domain_join(c, PortType::Scalar), None);
        assert_eq!(
            domain_join(PortType::Field(Elem::Scalar), PortType::Field(Elem::Color)),
            None
        );
    }

    #[test]
    fn classes() {
        assert!(class_contains(TypeClass::Pointwise, PortType::Frame));
        assert!(!class_contains(TypeClass::Pointwise, PortType::Color));
        assert!(class_contains(TypeClass::ControlAny, PortType::Color));
        assert_eq!(
            class_default(TypeClass::Pointwise),
            PortType::Field(Elem::Color)
        );
    }
}
