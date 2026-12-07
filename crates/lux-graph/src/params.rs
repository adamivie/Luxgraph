//! Node parameter values (02 §3.7, §5.2): decoding stored JSON values against a
//! [`ParamKind`], the 01 slot metadata of live params, and [`ParamRefs`], the per-node view the
//! compiler hands to node builders and kernel lowering.

use lux_model::ParamMetaRt;
use lux_model::ParamValueKind;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::registry::{ParamDescriptor, ParamKind};

/// Largest colour value a Frame may hold (02 §3.8 `FRAME_MAX`).
pub const FRAME_MAX: f32 = 64.0;

/// Largest seed value: seeds are stored in an `f32` slot, so they stay below 2^24 to remain
/// exact.
pub const SEED_MAX: u32 = (1 << 24) - 1;

/// A decoded parameter value.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamVal {
    /// Numeric value in the uniform `[f32; 4]` slot encoding (01 §5.3).
    Num([f32; 4]),
    /// Text (selection queries, tag patterns).
    Text(SmolStr),
}

impl ParamKind {
    /// Default value.
    #[must_use]
    pub fn default_value(&self) -> ParamVal {
        match self {
            Self::Float { default, .. } => ParamVal::Num([*default, 0.0, 0.0, 0.0]),
            Self::Int { default, .. } => ParamVal::Num([*default as f32, 0.0, 0.0, 0.0]),
            Self::Bool { default } => ParamVal::Num([f32::from(u8::from(*default)), 0.0, 0.0, 0.0]),
            Self::Enum { default, .. } => ParamVal::Num([*default as f32, 0.0, 0.0, 0.0]),
            Self::Color { default } => ParamVal::Num(default.to_rgbw()),
            Self::Vec { default, .. } => ParamVal::Num(*default),
            Self::Seed => ParamVal::Num([0.0; 4]),
            Self::Selection => ParamVal::Text(SmolStr::new_static("all")),
            Self::Text { default } => ParamVal::Text(SmolStr::new(default)),
        }
    }

    /// 01 slot metadata of a live param of this kind (`None` for text kinds).
    #[must_use]
    pub fn slot_meta(&self) -> Option<ParamMetaRt> {
        Some(match self {
            Self::Float { min, max, .. } => ParamMetaRt::scalar(*min, *max, 0.0),
            Self::Int { min, max, .. } => ParamMetaRt {
                kind: ParamValueKind::I32,
                min: *min as f32,
                max: *max as f32,
                smoothing_ms: 0.0,
            },
            Self::Bool { .. } => ParamMetaRt::boolean(),
            Self::Enum { options, .. } => {
                ParamMetaRt::enumeration(u16::try_from(options.len()).unwrap_or(u16::MAX))
            }
            Self::Color { .. } => ParamMetaRt {
                kind: ParamValueKind::Color,
                min: 0.0,
                max: FRAME_MAX,
                smoothing_ms: 0.0,
            },
            Self::Vec { n, .. } => ParamMetaRt {
                kind: match n {
                    2 => ParamValueKind::Vec2,
                    3 => ParamValueKind::Vec3,
                    _ => ParamValueKind::Vec4,
                },
                min: -1.0e6,
                max: 1.0e6,
                smoothing_ms: 0.0,
            },
            Self::Seed => ParamMetaRt {
                kind: ParamValueKind::I32,
                min: 0.0,
                max: SEED_MAX as f32,
                smoothing_ms: 0.0,
            },
            Self::Selection | Self::Text { .. } => return None,
        })
    }

    /// Clamps a numeric value to this kind's range (NaN → lower bound; ints/enums/bools
    /// rounded).
    #[must_use]
    pub fn clamp(&self, v: [f32; 4]) -> [f32; 4] {
        match self.slot_meta() {
            Some(m) => m.clamp(v),
            None => v,
        }
    }

    /// Decodes a stored JSON value (02 §4.1 `ParamValue`).
    ///
    /// Accepted shapes: numbers for Float/Int/Seed; bools or 0/1 for Bool; option key, label
    /// or index for Enum; `[r, g, b(, w)]` or `{r, g, b, w?}` for Color; arrays for Vec;
    /// strings for Selection/Text. Numeric values are clamped to the kind's range.
    ///
    /// # Errors
    /// A message describing the expected shape.
    pub fn decode(&self, v: &serde_json::Value) -> Result<ParamVal, String> {
        use serde_json::Value as J;
        let num = |v: &J| v.as_f64().map(|f| f as f32);
        let raw = match self {
            Self::Float { .. } | Self::Int { .. } | Self::Seed => {
                [num(v).ok_or("expected a number")?, 0.0, 0.0, 0.0]
            }
            Self::Bool { .. } => match v {
                J::Bool(b) => [f32::from(u8::from(*b)), 0.0, 0.0, 0.0],
                J::Number(_) => [
                    f32::from(u8::from(num(v).unwrap_or(0.0) > 0.5)),
                    0.0,
                    0.0,
                    0.0,
                ],
                _ => return Err("expected a boolean".into()),
            },
            Self::Enum { options, .. } => match v {
                J::String(s) => {
                    let i = options
                        .iter()
                        .position(|(k, l)| k.eq_ignore_ascii_case(s) || l.eq_ignore_ascii_case(s))
                        .ok_or_else(|| {
                            let keys: Vec<&str> = options.iter().map(|(k, _)| *k).collect();
                            format!("unknown option {s:?} (expected one of {keys:?})")
                        })?;
                    [i as f32, 0.0, 0.0, 0.0]
                }
                J::Number(_) => {
                    let i = num(v).unwrap_or(-1.0);
                    if i < 0.0 || i.fract() != 0.0 || i as usize >= options.len() {
                        return Err(format!("option index {i} out of range"));
                    }
                    [i, 0.0, 0.0, 0.0]
                }
                _ => return Err("expected an option name".into()),
            },
            Self::Color { .. } => match v {
                J::Array(a) if (3..=4).contains(&a.len()) => {
                    let mut out = [0.0; 4];
                    for (o, x) in out.iter_mut().zip(a) {
                        *o = num(x).ok_or("colour components must be numbers")?;
                    }
                    out
                }
                J::Object(o) => {
                    let c = |k: &str| o.get(k).map_or(Some(0.0), num);
                    [
                        c("r").ok_or("bad r")?,
                        c("g").ok_or("bad g")?,
                        c("b").ok_or("bad b")?,
                        c("w").ok_or("bad w")?,
                    ]
                }
                _ => return Err("expected [r, g, b(, w)] or {r, g, b, w}".into()),
            },
            Self::Vec { n, .. } => match v {
                J::Array(a) if a.len() == usize::from(*n) => {
                    let mut out = [0.0; 4];
                    for (o, x) in out.iter_mut().zip(a) {
                        *o = num(x).ok_or("vector components must be numbers")?;
                    }
                    out
                }
                J::Number(_) => {
                    let x = num(v).unwrap_or(0.0);
                    [x; 4]
                }
                _ => return Err(format!("expected an array of {n} numbers")),
            },
            Self::Selection | Self::Text { .. } => {
                return v
                    .as_str()
                    .map(|s| ParamVal::Text(SmolStr::new(s)))
                    .ok_or_else(|| "expected a string".to_owned());
            }
        };
        if raw.iter().any(|x| !x.is_finite()) {
            return Err("value is not finite".into());
        }
        Ok(ParamVal::Num(self.clamp(raw)))
    }
}

/// One resolved param of a node instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamRef {
    /// Key.
    pub key: &'static str,
    /// Offset relative to the node's first param-block value.
    pub offset: u32,
    /// Length in `f32`s (0 for text params).
    pub len: u32,
    /// Compile-time value (document value or default).
    pub value: ParamVal,
    /// Has a live 01 slot (modulatable).
    pub live: bool,
    /// Driven by an in-graph wire (02 §3.7 "driven").
    pub wired: bool,
}

/// All params of one node instance, in descriptor order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamRefs {
    entries: SmallVec<[ParamRef; 8]>,
}

impl ParamRefs {
    /// Builds the refs from descriptor + decoded values (descriptor order, contiguous offsets).
    #[must_use]
    pub fn new(descs: &[ParamDescriptor], values: Vec<ParamVal>, wired: &[bool]) -> Self {
        let mut off = 0;
        let entries = descs
            .iter()
            .zip(values)
            .enumerate()
            .map(|(i, (d, value))| {
                let len = d.kind.slot_len();
                let r = ParamRef {
                    key: d.key,
                    offset: off,
                    len,
                    value,
                    live: d.modulatable && d.kind.slot_meta().is_some(),
                    wired: wired.get(i).copied().unwrap_or(false),
                };
                off += len;
                r
            })
            .collect();
        Self { entries }
    }

    /// Entries in descriptor order.
    #[must_use]
    pub fn entries(&self) -> &[ParamRef] {
        &self.entries
    }

    /// Entry by key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&ParamRef> {
        self.entries.iter().find(|e| e.key == key)
    }

    /// Node-local param-block offset of `key` (for [`IrBuilder::param`](crate::ir::IrBuilder::param)).
    #[must_use]
    pub fn offset(&self, key: &str) -> Option<u32> {
        self.get(key).filter(|e| e.len > 0).map(|e| e.offset)
    }

    /// Total `f32` length.
    #[must_use]
    pub fn block_len(&self) -> u32 {
        self.entries.iter().map(|e| e.len).sum()
    }

    /// Compile-time numeric value of `key` (zeros if missing or text).
    #[must_use]
    pub fn num(&self, key: &str) -> [f32; 4] {
        match self.get(key).map(|e| &e.value) {
            Some(ParamVal::Num(v)) => *v,
            _ => [0.0; 4],
        }
    }

    /// Compile-time scalar value of `key`.
    #[must_use]
    pub fn scalar(&self, key: &str) -> f32 {
        self.num(key)[0]
    }

    /// Compile-time enum index of `key`.
    #[must_use]
    pub fn index(&self, key: &str) -> u32 {
        let v = self.scalar(key);
        if v.is_finite() && v >= 0.0 {
            v as u32
        } else {
            0
        }
    }

    /// Text value of `key`.
    #[must_use]
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key).map(|e| &e.value) {
            Some(ParamVal::Text(t)) => Some(t.as_str()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use lux_core::LinColor;
    use serde_json::json;

    use super::*;
    use crate::registry::Unit;

    #[test]
    fn decode_shapes() {
        let f = ParamKind::Float {
            min: 0.0,
            max: 2.0,
            default: 1.0,
            unit: Unit::None,
        };
        assert_eq!(f.decode(&json!(5)), Ok(ParamVal::Num([2.0, 0.0, 0.0, 0.0])));
        assert!(f.decode(&json!("x")).is_err());
        let e = ParamKind::Enum {
            options: &[("sine", "Sine"), ("saw", "Saw up")],
            default: 0,
        };
        assert_eq!(
            e.decode(&json!("Saw")),
            Ok(ParamVal::Num([1.0, 0.0, 0.0, 0.0]))
        );
        assert_eq!(e.decode(&json!(1)), Ok(ParamVal::Num([1.0, 0.0, 0.0, 0.0])));
        assert!(e.decode(&json!(2)).is_err());
        assert!(e.decode(&json!("nope")).is_err());
        let c = ParamKind::Color {
            default: LinColor::WHITE,
        };
        assert_eq!(
            c.decode(&json!([1, 0.5, 0])),
            Ok(ParamVal::Num([1.0, 0.5, 0.0, 0.0]))
        );
        assert_eq!(
            c.decode(&json!({"r": 1, "b": 2, "w": 100})),
            Ok(ParamVal::Num([1.0, 0.0, 2.0, FRAME_MAX]))
        );
        assert!(c.decode(&json!([1])).is_err());
        let b = ParamKind::Bool { default: false };
        assert_eq!(
            b.decode(&json!(true)),
            Ok(ParamVal::Num([1.0, 0.0, 0.0, 0.0]))
        );
        let t = ParamKind::Text { default: "" };
        assert_eq!(t.decode(&json!("roof")), Ok(ParamVal::Text("roof".into())));
        assert!(t.decode(&json!(3)).is_err());
        assert!(f.decode(&json!(f64::MAX)).is_err()); // overflows f32
    }
}
