//! Resolution of `--set PATH=VALUE` against a compiled show (01 §5.2; errata M0: `--set` goes
//! to `ControlEvent::SetSlot` via Control).

use lux_core::rt::{ControlEvent, SlotId, SourceTag};
use lux_graph::model::BlendMode;
use lux_graph::params::ParamVal;
use lux_model::ParamPath;

use crate::cli::SetArg;
use crate::show::CompiledShow;

/// Why a `--set` was rejected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SetError {
    /// Not a syntactically valid parameter path.
    #[error("invalid parameter path: {0}")]
    BadPath(String),
    /// No live parameter has this path in the compiled show.
    #[error(
        "no live parameter has this path (list them with `lux-engine validate --project <dir> --list-params`)"
    )]
    Unknown,
    /// The value does not fit the parameter's kind.
    #[error("value does not fit the parameter: {0}")]
    BadValue(String),
}

/// Resolves one `--set` to `(slot, value)` in the slot encoding, clamped to the parameter's
/// range.
///
/// Values are interpreted like document values: graph params accept their node's shapes
/// (enum option keys or labels, `[r, g, b(, w)]` colours, …); `/…/mixer/blend` accepts the
/// blend mode names (`"Add"`, `"screen"`, …); other params accept numbers, booleans and arrays.
///
/// # Errors
/// [`SetError`].
pub fn resolve_set(show: &CompiledShow, set: &SetArg) -> Result<(SlotId, [f32; 4]), SetError> {
    let path = ParamPath::new(&set.path).map_err(|e| SetError::BadPath(e.to_string()))?;
    resolve_value(show, &path, &set.value)
}

/// Resolves a live value for `path` (canonical document JSON, `live.set` values, document
/// value-only updates) to `(slot, value)` in the slot encoding, clamped to the parameter's
/// range. See [`resolve_set`] for the accepted shapes.
///
/// # Errors
/// [`SetError::Unknown`] if the show has no slot for `path`, [`SetError::BadValue`] if the
/// value does not fit.
pub fn resolve_value(
    show: &CompiledShow,
    path: &ParamPath,
    value: &serde_json::Value,
) -> Result<(SlotId, [f32; 4]), SetError> {
    let slot = show.params.slot(path).ok_or(SetError::Unknown)?;
    let meta = show.params.meta(slot).ok_or(SetError::Unknown)?;

    // Graph params know their full kind (enum options, colours).
    for g in show.graphs.iter() {
        if let Some(i) = g.params.slot_ids.iter().position(|s| *s == Some(slot))
            && let Some(info) = g.params.slots.get(i)
        {
            return match info.kind.decode(value) {
                Ok(ParamVal::Num(v)) => Ok((slot, meta.clamp(v))),
                Ok(ParamVal::Text(_)) => Err(SetError::BadValue(
                    "text parameters are structural and cannot be set live".to_owned(),
                )),
                Err(e) => Err(SetError::BadValue(e)),
            };
        }
    }

    // Mixer blend mode by name (documents carry the index already).
    if path.as_str().ends_with("/mixer/blend")
        && let serde_json::Value::String(name) = value
    {
        let mode = BlendMode::M0
            .iter()
            .find(|m| format!("{m:?}").eq_ignore_ascii_case(name))
            .ok_or_else(|| {
                SetError::BadValue(format!(
                    "unknown blend mode {name:?} (expected one of {})",
                    BlendMode::M0
                        .iter()
                        .map(|m| format!("{m:?}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        return Ok((slot, meta.clamp([f32::from(mode.index()), 0.0, 0.0, 0.0])));
    }

    meta.encode_json(value).map(|v| (slot, v)).ok_or_else(|| {
        SetError::BadValue(format!(
            "expected a value of kind {:?}, got {value}",
            meta.kind
        ))
    })
}

/// The `ControlEvent` for a resolved `--set` (live override from a script, jump, epoch of the
/// show it was resolved against).
#[must_use]
pub fn set_event(show: &CompiledShow, slot: SlotId, value: [f32; 4]) -> ControlEvent {
    ControlEvent::SetSlot {
        slot,
        value,
        smoothing_ms: 0.0,
        source: SourceTag::Script,
        epoch: show.epoch,
    }
}

/// Every live parameter path of the show with its kind and document value, in slot order.
#[must_use]
pub fn list_params(show: &CompiledShow) -> Vec<String> {
    (0..show.params.len())
        .filter_map(|i| {
            let slot = SlotId(u32::try_from(i).ok()?);
            let path = show.params.path(slot)?;
            let meta = show.params.meta(slot)?;
            let doc = show.params.doc_value(slot)?;
            Some(format!(
                "{path}  {:?} [{}, {}]  = {}",
                meta.kind,
                meta.min,
                meta.max,
                format_value(doc, meta.kind)
            ))
        })
        .collect()
}

fn format_value(v: [f32; 4], kind: lux_model::ParamValueKind) -> String {
    use lux_model::ParamValueKind as K;
    match kind {
        K::Color | K::Vec4 => format!("[{}, {}, {}, {}]", v[0], v[1], v[2], v[3]),
        K::Vec3 => format!("[{}, {}, {}]", v[0], v[1], v[2]),
        K::Vec2 => format!("[{}, {}]", v[0], v[1]),
        _ => format!("{}", v[0]),
    }
}
