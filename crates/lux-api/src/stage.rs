//! Stage-mode wire types (M1c, `docs/dev/M1c-frontend.md` §5): the compiled emitter table,
//! selection resolution, compiled canvases, buffer-map previews (LXBM) and the `csv_points`
//! export (03 §20).
//!
//! | Method | Params | Result | Permission |
//! |---|---|---|---|
//! | `stage.emitters` | [`StageEmittersParams`] | [`StageEmittersResult`] | `read` |
//! | `stage.selection.resolve` | [`SelectionResolveParams`] | [`SelectionResolveResult`] | `read` |
//! | `stage.canvases` | — | [`StageCanvasesResult`] | `read` |
//! | `stage.buffer_map` | [`BufferMapParams`] | LXBM bytes ([`encode_lxbm`]; base64 over WS) | `read` |
//! | `stage.export_points` | — | [`StageExportPointsResult`] (also `GET /api/v1/stage/points.csv`) | `read` |
//!
//! Every answer comes from the installed show (the compiled stage of its epoch) and carries
//! that `epoch`, so a client can discard answers about an older stage.

use lux_core::id::{CanvasId, GroupId, PropId};
use lux_model::doc::stage_org::SubPropId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta_typescript::{Number, Unknown};

use crate::error::LuxError;
use crate::stream::Lxb1Error;

/// `stage.emitters` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct StageEmittersParams {
    /// Expected topology version (`Conflict` if different).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub topo: Option<u64>,
}

/// Kind of a compiled emitter.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StageEmitterKind {
    /// A prop.
    Prop,
    /// A fixture.
    Fixture,
}

/// One row of the compiled emitter table (index = LXPG emitter index).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StageEmitterInfo {
    /// Dense emitter index.
    pub index: u32,
    /// Kind.
    pub kind: StageEmitterKind,
    /// The prop for `kind = "prop"`.
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// First pixel.
    pub first: u32,
    /// Pixels.
    pub len: u32,
    /// Wire nodes including hidden ones.
    pub node_count: u32,
    /// First global strand.
    pub strand_first: u32,
    /// Strands.
    pub strand_count: u32,
    /// Native buffer `[w, h]`.
    pub native: [u32; 2],
    /// World bounds, minimum corner (finite; an emitter without pixels reports zeros).
    #[specta(type = [Number; 3])]
    pub bounds_min: [f32; 3],
    /// World bounds, maximum corner (finite).
    #[specta(type = [Number; 3])]
    pub bounds_max: [f32; 3],
}

/// `stage.emitters` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StageEmittersResult {
    /// Show epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Topology version of the table.
    #[specta(type = Number)]
    pub topo_version: u64,
    /// Geometry version of the table.
    #[specta(type = Number)]
    pub geom_version: u64,
    /// Emitters in table order.
    pub emitters: Vec<StageEmitterInfo>,
}

/// Default cap of `SelectionResolveResult.ranges`.
pub const DEFAULT_RANGES_LIMIT: u32 = 4096;

/// `stage.selection.resolve` params: exactly one of `text` (03 §7.4 query syntax) and `expr`
/// (a `SelectionExpr` as stored in the document).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SelectionResolveParams {
    /// Query text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Parsed expression (`SelectionExpr` JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub expr: Option<Value>,
    /// Cap of the returned ranges (default [`DEFAULT_RANGES_LIMIT`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranges_limit: Option<u32>,
}

impl SelectionResolveParams {
    /// Checks that exactly one of `text` and `expr` is given.
    ///
    /// # Errors
    /// [`LuxError::InvalidParams`].
    pub fn validate(&self) -> Result<(), LuxError> {
        if self.text.is_some() == self.expr.is_some() {
            return Err(LuxError::invalid_params(
                "give exactly one of `text` and `expr`",
            ));
        }
        Ok(())
    }
}

/// Where a selection query fails to parse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SelectionErrorInfo {
    /// Byte offset into the query text (the 03 parser's offset).
    pub offset: u32,
    /// Bytes to underline (0 at the end of the text).
    pub len: u32,
    /// The same position in characters (Unicode scalar values) from the start of the text:
    /// what a user counts, and what the Studio shows as the column (`char_offset + 1`).
    #[serde(default)]
    pub char_offset: u32,
    /// Characters to underline (0 at the end of the text).
    #[serde(default)]
    pub char_len: u32,
    /// Message.
    pub message: String,
}

/// A resolved selection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SelectionResolved {
    /// Always `true`.
    pub ok: bool,
    /// Canonical text (03 `render_selection`).
    pub canonical: String,
    /// The parsed expression, ready to be written into the document.
    #[specta(type = Unknown)]
    pub expr: Value,
    /// Matching pixels.
    pub count: u32,
    /// Emitters with at least one matching pixel.
    pub emitters: u32,
    /// Matching pixels as half-open `[first, end)` table ranges, ascending.
    pub ranges: Vec<[u32; 2]>,
    /// `ranges` was cut at `ranges_limit`.
    pub truncated: bool,
    /// The expression has dynamic atoms (globs, tags, model types, regions, saved and canvas
    /// references; 03 Q12): its pixels change when the stage does.
    pub dynamic: bool,
    /// Show epoch.
    #[specta(type = Number)]
    pub epoch: u64,
}

/// A selection query that does not parse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SelectionRejected {
    /// Always `false`.
    pub ok: bool,
    /// The error.
    pub error: SelectionErrorInfo,
}

/// `stage.selection.resolve` result (`ok` tells the two apart).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(untagged)]
pub enum SelectionResolveResult {
    /// Resolved.
    Ok(SelectionResolved),
    /// Syntax error, unknown or ambiguous name.
    Err(SelectionRejected),
}

/// One compiled canvas (03 §10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct CanvasInfo {
    /// Canvas.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub id: CanvasId,
    /// Texture-array slot.
    pub slot: u32,
    /// `CanvasProjection.kind`.
    pub projection: String,
    /// Texture size `[w, h]`.
    pub resolution: [u32; 2],
    /// Resolved projection-space bounds `[min, max]` (finite).
    #[specta(type = [[Number; 2]; 2])]
    pub bounds: [[f32; 2]; 2],
    /// Fit bounds (what `FitCanvasToMembers` freezes; finite).
    #[specta(type = [[Number; 2]; 2])]
    pub fit_bounds: [[f32; 2]; 2],
    /// Member pixels.
    pub members: u32,
    /// Members with an invalid projection (uv NaN).
    pub invalid: u32,
}

/// `stage.canvases` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StageCanvasesResult {
    /// Show epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Canvases in slot order.
    pub canvases: Vec<CanvasInfo>,
}

/// Target of a buffer-map preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BufferMapTarget {
    /// A prop.
    Prop(
        #[specta(type = String)]
        #[schemars(with = "String")]
        PropId,
    ),
    /// A group.
    Group(
        #[specta(type = String)]
        #[schemars(with = "String")]
        GroupId,
    ),
    /// A subprop (its prop is looked up).
    Subprop(
        #[specta(type = String)]
        #[schemars(with = "String")]
        SubPropId,
    ),
}

/// `stage.buffer_map` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct BufferMapParams {
    /// Target.
    pub target: BufferMapTarget,
    /// `BufferStyle` to preview (absent = the target's effective style).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub style: Option<Value>,
}

/// `stage.export_points` result: 03 §20 `csv_points`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StageExportPointsResult {
    /// Show epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// `name,node,x,y,z,strand,controller,port,universe,channel` rows (RFC 4180).
    pub csv: String,
}

/// Stage-mode requests answered on the Control thread from the installed show.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum StageRequest {
    /// `stage.emitters`.
    Emitters(StageEmittersParams),
    /// `stage.selection.resolve`.
    SelectionResolve(SelectionResolveParams),
    /// `stage.canvases`.
    Canvases,
    /// `stage.buffer_map`.
    BufferMap(BufferMapParams),
    /// `stage.export_points`.
    ExportPoints,
}

/// LXBM magic.
pub const LXBM_MAGIC: [u8; 4] = *b"LXBM";
/// LXBM header length: magic, `u32 w`, `u32 h`, `u32 count`.
pub const LXBM_HEADER_LEN: usize = 16;
/// Bytes per LXBM entry: `u32 pixel`, `u16 x`, `u16 y`.
pub const LXBM_ENTRY_LEN: usize = 8;

/// A decoded buffer map: the buffer size and each member pixel's cell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BufferMap {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// `(pixel, x, y)` per member, in buffer member order.
    pub cells: Vec<(u32, u16, u16)>,
}

/// Encodes an LXBM blob (little-endian): `"LXBM"`, `u32 w`, `u32 h`, `u32 count`, then
/// `count × (u32 pixel, u16 x, u16 y)`. Cells beyond `u16` are clamped (buffers that large
/// are refused by 03's buffer limits before they get here).
#[must_use]
pub fn encode_lxbm(w: u32, h: u32, cells: &[(u32, [u32; 2])]) -> Vec<u8> {
    let mut out = Vec::with_capacity(LXBM_HEADER_LEN + cells.len() * LXBM_ENTRY_LEN);
    out.extend_from_slice(&LXBM_MAGIC);
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    out.extend_from_slice(&u32::try_from(cells.len()).unwrap_or(u32::MAX).to_le_bytes());
    for (px, [x, y]) in cells {
        out.extend_from_slice(&px.to_le_bytes());
        out.extend_from_slice(&u16::try_from(*x).unwrap_or(u16::MAX).to_le_bytes());
        out.extend_from_slice(&u16::try_from(*y).unwrap_or(u16::MAX).to_le_bytes());
    }
    out
}

/// Decodes an LXBM blob.
///
/// # Errors
/// [`Lxb1Error::Short`], [`Lxb1Error::BadMagic`] or [`Lxb1Error::Payload`] for a length that
/// does not match the header.
pub fn decode_lxbm(b: &[u8]) -> Result<BufferMap, Lxb1Error> {
    let h = b.get(..LXBM_HEADER_LEN).ok_or(Lxb1Error::Short)?;
    if h.get(..4) != Some(&LXBM_MAGIC[..]) {
        return Err(Lxb1Error::BadMagic);
    }
    let u32_at = |at: usize| -> Result<u32, Lxb1Error> {
        b.get(at..at + 4)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or(Lxb1Error::Short)
    };
    let u16_at = |at: usize| -> Result<u16, Lxb1Error> {
        b.get(at..at + 2)
            .and_then(|s| s.try_into().ok())
            .map(u16::from_le_bytes)
            .ok_or(Lxb1Error::Short)
    };
    let (w, hh, count) = (u32_at(4)?, u32_at(8)?, u32_at(12)? as usize);
    let need = count
        .checked_mul(LXBM_ENTRY_LEN)
        .and_then(|n| n.checked_add(LXBM_HEADER_LEN))
        .ok_or(Lxb1Error::Payload("LXBM size overflow"))?;
    if b.len() != need {
        return Err(Lxb1Error::Payload("LXBM length does not match its header"));
    }
    let cells = (0..count)
        .map(|i| {
            let at = LXBM_HEADER_LEN + i * LXBM_ENTRY_LEN;
            Ok((u32_at(at)?, u16_at(at + 4)?, u16_at(at + 6)?))
        })
        .collect::<Result<_, Lxb1Error>>()?;
    Ok(BufferMap { w, h: hh, cells })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn lxbm_golden_and_round_trip() {
        let b = encode_lxbm(4, 2, &[(7, [3, 1]), (2, [0, 0])]);
        assert_eq!(&b[..4], b"LXBM");
        assert_eq!(&b[4..8], &4u32.to_le_bytes());
        assert_eq!(&b[8..12], &2u32.to_le_bytes());
        assert_eq!(&b[12..16], &2u32.to_le_bytes());
        assert_eq!(&b[16..20], &7u32.to_le_bytes());
        assert_eq!(&b[20..24], &[3, 0, 1, 0]);
        assert_eq!(b.len(), 16 + 2 * 8);
        let m = decode_lxbm(&b).unwrap();
        assert_eq!((m.w, m.h), (4, 2));
        assert_eq!(m.cells, vec![(7, 3, 1), (2, 0, 0)]);
        assert_eq!(decode_lxbm(&b[..10]), Err(Lxb1Error::Short));
        assert!(decode_lxbm(&b[..b.len() - 1]).is_err());
        let mut bad = b;
        bad[0] = b'X';
        assert_eq!(decode_lxbm(&bad), Err(Lxb1Error::BadMagic));
    }

    #[test]
    fn wire_shapes() {
        let t: BufferMapTarget =
            serde_json::from_value(json!({"prop": "01J0000000000000000000000A"})).unwrap();
        assert!(matches!(t, BufferMapTarget::Prop(_)));
        assert!(
            serde_json::from_value::<BufferMapTarget>(
                json!({"subprop": "01J0000000000000000000000A"})
            )
            .is_ok()
        );
        let p: SelectionResolveParams = serde_json::from_value(json!({"text": "all"})).unwrap();
        assert!(p.validate().is_ok());
        assert!(SelectionResolveParams::default().validate().is_err());
        let both = SelectionResolveParams {
            text: Some("all".into()),
            expr: Some(json!("all")),
            ranges_limit: None,
        };
        assert!(both.validate().is_err());
        let r = SelectionResolveResult::Err(SelectionRejected {
            ok: false,
            error: SelectionErrorInfo {
                offset: 3,
                len: 1,
                char_offset: 2,
                char_len: 1,
                message: "x".into(),
            },
        });
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({"ok": false, "error": {"offset": 3, "len": 1, "char_offset": 2, "char_len": 1, "message": "x"}})
        );
    }
}
