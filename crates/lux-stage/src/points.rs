//! Point-list import/export (03 §14.4, §5.16): CSV / JSON point lists into
//! [`PointCloudParams`], `.lxpts` asset decode (03 §19.3), and the `csv_points` exporter (one
//! row per pixel with its patch address).
//!
//! Import rules (03 §14.4):
//! - CSV: recognised columns (case-insensitive) `x,y,z` (required), `index` | `node` (wire
//!   index; default row order), `nx,ny,nz`. Other columns are ignored. A header row is
//!   expected; a file whose first row is entirely numeric is read as headerless `x,y,z[,nx,ny,nz]`.
//!   Units come from a `# units: <mm|cm|m|in|ft>` comment line (default metres). Missing wire
//!   indices become hidden nodes; for duplicate indices the first row wins.
//! - JSON: either a bare `[[x,y,z] | null, …]` array or the `luxgraph/points@1` document
//!   (`{"units":…, "props":[{"points":[…], "strands":[…]}]}`; the first prop is imported).
//! - More than [`MAX_INLINE_POINTS`](crate::models::MAX_INLINE_POINTS) nodes →
//!   [`PointImportError::TooMany`]: the caller stores a `.lxpts` asset instead.

use std::fmt::Write as _;

use thiserror::Error;

use crate::doc::{EmitterId, PointCloudParams, PointData, PointProvenance, Stage};
use crate::models::MAX_INLINE_POINTS;
use crate::pixel_table::PixelTable;

/// Import errors.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum PointImportError {
    /// Malformed row.
    #[error("line {line}: {message}")]
    Parse {
        /// 1-based line.
        line: usize,
        /// Message.
        message: String,
    },
    /// More than the inline limit; the caller stores an asset instead.
    #[error("{0} points exceed the inline limit")]
    TooMany(usize),
}

fn parse_err(line: usize, message: impl Into<String>) -> PointImportError {
    PointImportError::Parse {
        line,
        message: message.into(),
    }
}

/// Where a pixel lands, for the CSV exporter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixelAddress {
    /// Controller name.
    pub controller: String,
    /// Physical port.
    pub port: u16,
    /// Universe; `None` for byte-stream protocols (DDP).
    pub universe: Option<u16>,
    /// 1-based first channel in the universe, or 1-based first byte of the pixel in the
    /// device stream for byte-stream protocols.
    pub channel: u32,
}

/// Address of a pixel for the CSV exporter. The caller supplies it (typically
/// `lux_output::address::AddressMap` through `lux_output::address::CsvAddresses`), so
/// `lux-stage` does not depend on `lux-output`.
pub trait PixelAddressSource {
    /// Address of table pixel `px`, if patched.
    fn address(&self, px: u32) -> Option<PixelAddress>;
}

/// Largest wire index accepted from an `index` column (bounds memory on hostile input).
const MAX_INDEX: usize = 1 << 20;

/// Metres per unit for a `units` name.
fn unit_scale(name: &str) -> Option<f32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "m" | "metre" | "metres" | "meter" | "meters" => Some(1.0),
        "cm" => Some(0.01),
        "mm" => Some(0.001),
        "in" | "inch" | "inches" => Some(0.0254),
        "ft" | "foot" | "feet" => Some(0.3048),
        _ => None,
    }
}

/// Parses a CSV (`x,y,z[,nx,ny,nz]` per node, optional header) or JSON (`[[x,y,z], …]`) point
/// list.
///
/// # Errors
/// [`PointImportError`].
pub fn parse_points(text: &str) -> Result<PointCloudParams, PointImportError> {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let params = if trimmed.starts_with('[') || trimmed.starts_with('{') {
        parse_json(trimmed)?
    } else {
        parse_csv(text)?
    };
    let n = match &params.points {
        PointData::Inline(p) => p.len(),
        PointData::Asset(_) => 0,
    };
    if n > MAX_INLINE_POINTS {
        return Err(PointImportError::TooMany(n));
    }
    Ok(params)
}

fn finite3(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn parse_json(text: &str) -> Result<PointCloudParams, PointImportError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| parse_err(e.line(), e.to_string()))?;
    let (scale, points, strands) = match &value {
        serde_json::Value::Array(a) => (1.0, a.as_slice(), None),
        serde_json::Value::Object(o) => {
            if let Some(schema) = o.get("schema").and_then(|s| s.as_str())
                && schema != "luxgraph/points@1"
            {
                return Err(parse_err(1, format!("unknown schema {schema:?}")));
            }
            let scale = match o.get("units") {
                None | Some(serde_json::Value::Null) => 1.0,
                Some(serde_json::Value::String(u)) => {
                    unit_scale(u).ok_or_else(|| parse_err(1, format!("unknown units {u:?}")))?
                }
                Some(_) => return Err(parse_err(1, "units must be a string")),
            };
            let prop = o
                .get("props")
                .and_then(|p| p.as_array())
                .and_then(|p| p.first())
                .ok_or_else(|| parse_err(1, "expected a non-empty \"props\" array"))?;
            let points = prop
                .get("points")
                .and_then(|p| p.as_array())
                .ok_or_else(|| parse_err(1, "prop has no \"points\" array"))?;
            let strands = match prop.get("strands") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::Array(s)) => Some(
                    s.iter()
                        .map(|v| {
                            v.as_u64()
                                .and_then(|n| u32::try_from(n).ok())
                                .ok_or_else(|| parse_err(1, "strand lengths must be u32"))
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                Some(_) => return Err(parse_err(1, "\"strands\" must be an array")),
            };
            (scale, points.as_slice(), strands)
        }
        _ => return Err(parse_err(1, "expected an array or an object")),
    };
    if points.len() > MAX_INLINE_POINTS {
        return Err(PointImportError::TooMany(points.len()));
    }
    let mut out = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        let node = match p {
            serde_json::Value::Null => None,
            serde_json::Value::Array(c) if c.len() == 3 => {
                let mut v = [0.0_f32; 3];
                for (slot, c) in v.iter_mut().zip(c) {
                    #[allow(clippy::cast_possible_truncation)] // f64 → f32 coordinate
                    let f = c
                        .as_f64()
                        .ok_or_else(|| parse_err(1, format!("point {i}: non-numeric coordinate")))?
                        as f32;
                    *slot = f * scale;
                }
                if !finite3(v) {
                    return Err(parse_err(1, format!("point {i}: non-finite coordinate")));
                }
                Some(v)
            }
            _ => return Err(parse_err(1, format!("point {i}: expected [x,y,z] or null"))),
        };
        out.push(node);
    }
    Ok(PointCloudParams {
        points: PointData::Inline(out),
        strands,
        provenance: PointProvenance::Csv,
        ..PointCloudParams::default()
    })
}

#[derive(Default)]
struct Columns {
    x: usize,
    y: usize,
    z: usize,
    index: Option<usize>,
    normal: Option<[usize; 3]>,
}

fn header_columns(cells: &[&str], line: usize) -> Result<Columns, PointImportError> {
    let find = |names: &[&str]| {
        cells
            .iter()
            .position(|c| names.iter().any(|n| c.trim().eq_ignore_ascii_case(n)))
    };
    let req = |name: &str| {
        find(&[name]).ok_or_else(|| parse_err(line, format!("missing column {name:?}")))
    };
    let normal = match (find(&["nx"]), find(&["ny"]), find(&["nz"])) {
        (Some(a), Some(b), Some(c)) => Some([a, b, c]),
        _ => None,
    };
    Ok(Columns {
        x: req("x")?,
        y: req("y")?,
        z: req("z")?,
        index: find(&["index", "node"]),
        normal,
    })
}

fn cell_f32(cells: &[&str], i: usize, line: usize) -> Result<f32, PointImportError> {
    let s = cells
        .get(i)
        .ok_or_else(|| parse_err(line, format!("missing column {}", i + 1)))?
        .trim();
    let v: f32 = s
        .parse()
        .map_err(|_| parse_err(line, format!("not a number: {s:?}")))?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(parse_err(line, format!("not finite: {s:?}")))
    }
}

fn parse_csv(text: &str) -> Result<PointCloudParams, PointImportError> {
    let mut scale = 1.0_f32;
    let mut cols: Option<Columns> = None;
    // (wire index, position, normal)
    let mut rows: Vec<(usize, [f32; 3], Option<[f32; 3]>)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let l = raw.trim().trim_start_matches('\u{feff}');
        if l.is_empty() {
            continue;
        }
        if let Some(comment) = l.strip_prefix('#') {
            if let Some((k, v)) = comment.split_once(':')
                && k.trim().eq_ignore_ascii_case("units")
            {
                scale = unit_scale(v)
                    .ok_or_else(|| parse_err(line, format!("unknown units {:?}", v.trim())))?;
            }
            continue;
        }
        let cells: Vec<&str> = l.split(',').collect();
        let c = match &cols {
            Some(c) => c,
            None => {
                let numeric = cells.iter().all(|c| c.trim().parse::<f64>().is_ok());
                let parsed = if numeric {
                    if cells.len() < 3 {
                        return Err(parse_err(line, "expected x,y,z"));
                    }
                    Columns {
                        x: 0,
                        y: 1,
                        z: 2,
                        index: None,
                        normal: (cells.len() >= 6).then_some([3, 4, 5]),
                    }
                } else {
                    header_columns(&cells, line)?
                };
                cols = Some(parsed);
                if !numeric {
                    continue;
                }
                cols.as_ref()
                    .ok_or_else(|| parse_err(line, "internal: no columns"))?
            }
        };
        let pos = [
            cell_f32(&cells, c.x, line)? * scale,
            cell_f32(&cells, c.y, line)? * scale,
            cell_f32(&cells, c.z, line)? * scale,
        ];
        let normal = match c.normal {
            Some([a, b, d]) => Some([
                cell_f32(&cells, a, line)?,
                cell_f32(&cells, b, line)?,
                cell_f32(&cells, d, line)?,
            ]),
            None => None,
        };
        let index = match c.index {
            Some(ix) => {
                let s = cells.get(ix).map_or("", |s| s.trim());
                let v: usize = s
                    .parse()
                    .map_err(|_| parse_err(line, format!("bad index {s:?}")))?;
                if v >= MAX_INDEX {
                    return Err(PointImportError::TooMany(v + 1));
                }
                v
            }
            None => rows.len(),
        };
        rows.push((index, pos, normal));
        if rows.len() > MAX_INLINE_POINTS {
            return Err(PointImportError::TooMany(rows.len()));
        }
    }
    let n = rows.iter().map(|r| r.0 + 1).max().unwrap_or(0);
    if n > MAX_INLINE_POINTS {
        return Err(PointImportError::TooMany(n));
    }
    let mut points: Vec<Option<[f32; 3]>> = vec![None; n];
    let has_normals = rows.iter().any(|r| r.2.is_some());
    let mut normals = vec![[0.0, 0.0, 1.0]; if has_normals { n } else { 0 }];
    for (ix, pos, normal) in rows {
        let slot = &mut points[ix];
        if slot.is_none() {
            *slot = Some(pos);
            if let (Some(nrm), Some(dst)) = (normal, normals.get_mut(ix)) {
                *dst = nrm;
            }
        }
    }
    Ok(PointCloudParams {
        points: PointData::Inline(points),
        normals: has_normals.then_some(normals),
        provenance: PointProvenance::Csv,
        ..PointCloudParams::default()
    })
}

/// `.lxpts` magic (03 §19.3).
pub const LXPTS_MAGIC: [u8; 8] = *b"LXPTS\0\0\x01";
/// Largest point count accepted from an asset header (bounds memory on hostile input).
pub const MAX_ASSET_POINTS: u32 = 1 << 24;

/// Decodes a `.lxpts` asset (03 §19.3). NaN positions become `None` (hidden nodes).
///
/// # Errors
/// [`PointImportError::Parse`] on a bad header or length.
pub fn decode_lxpts(bytes: &[u8]) -> Result<Vec<Option<[f32; 3]>>, PointImportError> {
    let header = bytes
        .first_chunk::<16>()
        .ok_or_else(|| parse_err(1, "truncated header"))?;
    let (magic, rest) = header.split_at(8);
    if magic != LXPTS_MAGIC {
        return Err(parse_err(1, "bad magic"));
    }
    let word = |o: usize| {
        let mut w = [0u8; 4];
        w.copy_from_slice(&rest[o..o + 4]);
        u32::from_le_bytes(w)
    };
    let count = word(0);
    let flags = word(4);
    if count > MAX_ASSET_POINTS {
        return Err(parse_err(
            1,
            format!("{count} points exceed the asset limit"),
        ));
    }
    let n = count as usize;
    let mut need = 16 + 12 * n;
    if flags & 1 != 0 {
        need += 12 * n;
    }
    if flags & 2 != 0 {
        need += 4 * n;
    }
    if flags & 4 != 0 {
        need += 8 * n;
    }
    if bytes.len() != need {
        return Err(parse_err(
            1,
            format!(
                "length {} does not match header (expected {need})",
                bytes.len()
            ),
        ));
    }
    let (body, _) = bytes[16..16 + 12 * n].as_chunks::<12>();
    Ok(body
        .iter()
        .map(|c| {
            let (f, _) = c.as_chunks::<4>();
            let v = [
                f32::from_le_bytes(f[0]),
                f32::from_le_bytes(f[1]),
                f32::from_le_bytes(f[2]),
            ];
            finite3(v).then_some(v)
        })
        .collect())
}

/// Encodes positions as a `.lxpts` asset (no normals / confidence / uv); `None` → NaN.
#[must_use]
pub fn encode_lxpts(points: &[Option<[f32; 3]>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 12 * points.len());
    out.extend_from_slice(&LXPTS_MAGIC);
    let n = u32::try_from(points.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for p in points.iter().take(n as usize) {
        for c in p.unwrap_or([f32::NAN; 3]) {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }
    out
}

/// Quotes a CSV field when needed (RFC 4180).
fn csv_field(out: &mut String, s: &str) {
    if s.contains([',', '"', '\n', '\r']) {
        out.push('"');
        out.push_str(&s.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(s);
    }
}

/// Exports every pixel as `name,node,x,y,z,strand,controller,port,universe,channel` (03 §20
/// `csv_points`: emitter name, wire index, world metres, the strand index within the emitter,
/// address). Pixels without a strand leave `strand` empty; unpatched pixels leave the address
/// columns empty; byte-stream (DDP) pixels leave `universe` empty and give the 1-based stream
/// byte in `channel`.
#[must_use]
pub fn csv_points(stage: &Stage, table: &PixelTable, addr: &dyn PixelAddressSource) -> String {
    let mut out = String::from("name,node,x,y,z,strand,controller,port,universe,channel\n");
    for px in 0..table.len {
        let i = px as usize;
        let (Some(id), Some(p)) = (table.identity.get(i), table.pos.get(i)) else {
            continue;
        };
        let name = match table.emitter_ids.get(id.emitter as usize) {
            Some(EmitterId::Prop(pid)) => stage.props.get(pid).map_or("", |p| p.name.as_str()),
            _ => "",
        };
        csv_field(&mut out, name);
        let _ = write!(out, ",{},{},{},{},", id.wire, p[0], p[1], p[2]);
        // Strand index within the emitter: global strand minus the emitter's first strand.
        let strand = table.topo.get(i).and_then(|t| {
            let first = table.emitters.get(t[0] as usize)?.strand_first;
            (t[2] != crate::pixel_table::STRAND_NONE)
                .then(|| t[2].checked_sub(first))
                .flatten()
        });
        if let Some(k) = strand {
            let _ = write!(out, "{k}");
        }
        out.push(',');
        if let Some(a) = addr.address(px) {
            csv_field(&mut out, &a.controller);
            let _ = write!(out, ",{},", a.port);
            if let Some(u) = a.universe {
                let _ = write!(out, "{u}");
            }
            let _ = write!(out, ",{}", a.channel);
        } else {
            out.push_str(",,,");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;

    use super::*;

    fn inline(p: &PointCloudParams) -> &[Option<[f32; 3]>] {
        match &p.points {
            PointData::Inline(v) => v,
            PointData::Asset(_) => panic!("asset"),
        }
    }

    #[test]
    fn csv_with_header_index_units_and_duplicates() {
        let text = "# units: mm\nNode,X,Y,Z,extra\n2,1000,0,0,a\n0,0,0,0,b\n2,5,5,5,c\n";
        let p = parse_points(text).unwrap();
        assert_eq!(
            inline(&p),
            &[Some([0.0, 0.0, 0.0]), None, Some([1.0, 0.0, 0.0])]
        );
        assert_eq!(p.provenance, PointProvenance::Csv);
        assert!(p.normals.is_none());
    }

    #[test]
    fn headerless_csv_with_normals() {
        let p = parse_points("0,0,0,0,0,1\n1,2,3,1,0,0\n").unwrap();
        assert_eq!(inline(&p), &[Some([0.0; 3]), Some([1.0, 2.0, 3.0])]);
        assert_eq!(p.normals.unwrap(), vec![[0.0, 0.0, 1.0], [1.0, 0.0, 0.0]]);
    }

    #[test]
    fn csv_errors_carry_the_line() {
        assert_eq!(
            parse_points("x,y,z\n1,2,oops\n"),
            Err(parse_err(2, "not a number: \"oops\""))
        );
        assert!(matches!(
            parse_points("a,b\n1,2\n"),
            Err(PointImportError::Parse { line: 1, .. })
        ));
    }

    #[test]
    fn json_forms() {
        let p = parse_points("[[0,0,0], null, [1,2,3]]").unwrap();
        assert_eq!(inline(&p), &[Some([0.0; 3]), None, Some([1.0, 2.0, 3.0])]);
        let doc = r#"{ "schema": "luxgraph/points@1", "units": "cm",
            "props": [ { "name": "S", "points": [[100,0,0], null], "strands": [2] } ] }"#;
        let p = parse_points(doc).unwrap();
        assert_eq!(inline(&p), &[Some([1.0, 0.0, 0.0]), None]);
        assert_eq!(p.strands, Some(vec![2]));
        assert!(parse_points("[[0,0]]").is_err());
    }

    /// `csv_points` golden: name (quoted when needed), wire node, world position, strand index
    /// within the emitter and the address columns (empty when unpatched).
    #[test]
    fn csv_points_golden() {
        use std::collections::HashMap;
        use std::sync::Arc;

        struct FirstTwo;
        impl PixelAddressSource for FirstTwo {
            fn address(&self, px: u32) -> Option<PixelAddress> {
                (px < 3).then(|| PixelAddress {
                    controller: if px < 2 { "Yard, east" } else { "DDP" }.to_owned(),
                    port: 1,
                    universe: (px < 2).then_some(7),
                    channel: if px < 2 { 1 + 3 * px } else { 70_001 },
                })
            }
        }
        let stage = crate::test_util::stage(vec![crate::test_util::line(1, "Roof", 4, 2, &[])]);
        let geometry: HashMap<_, _> = stage
            .props
            .values()
            .map(|p| {
                (
                    EmitterId::Prop(p.id),
                    Arc::new(crate::prop_geometry(p).unwrap()),
                )
            })
            .collect();
        let (table, _) = crate::pixel_table::compile_pixel_table(&stage, &geometry);
        let csv = csv_points(&stage, &table, &FirstTwo);
        assert_eq!(
            csv,
            "name,node,x,y,z,strand,controller,port,universe,channel\n\
             Roof,0,-0.375,1,0,0,\"Yard, east\",1,7,1\n\
             Roof,1,-0.125,1,0,0,\"Yard, east\",1,7,4\n\
             Roof,2,0.125,1,0,1,DDP,1,,70001\n\
             Roof,3,0.375,1,0,1,,,,\n"
        );
    }

    #[test]
    fn too_many_points_ask_for_an_asset() {
        let text: String = (0..=MAX_INLINE_POINTS)
            .map(|i| format!("{i},0,0\n"))
            .collect();
        assert_eq!(
            parse_points(&text),
            Err(PointImportError::TooMany(MAX_INLINE_POINTS + 1))
        );
    }

    #[test]
    fn lxpts_rejects_bad_headers() {
        assert!(decode_lxpts(b"LXPTS").is_err());
        let mut b = encode_lxpts(&[Some([1.0, 2.0, 3.0])]);
        b[0] = b'X';
        assert!(decode_lxpts(&b).is_err());
        let mut b = encode_lxpts(&[Some([1.0, 2.0, 3.0])]);
        b.pop();
        assert!(decode_lxpts(&b).is_err());
        // Optional sections count towards the expected length.
        let mut b = encode_lxpts(&[None]);
        b[12] = 2; // has_confidence
        assert!(decode_lxpts(&b).is_err());
        b.extend_from_slice(&1.0f32.to_le_bytes());
        assert_eq!(decode_lxpts(&b).unwrap(), vec![None]);
    }

    proptest! {
        #[test]
        fn lxpts_round_trips(points in prop::collection::vec(
            prop::option::of(prop::array::uniform3(-1.0e4f32..1.0e4)), 0..64)) {
            prop_assert_eq!(decode_lxpts(&encode_lxpts(&points)).unwrap(), points);
        }

        #[test]
        fn parsers_never_panic(text in "\\PC{0,200}") {
            let _ = parse_points(&text);
            let _ = decode_lxpts(text.as_bytes());
        }
    }
}
