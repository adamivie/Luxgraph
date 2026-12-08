//! Mesh vertex loading for `Mesh` props in `Vertices` mode (03 §5.17): glTF 2.0 (`.glb`, and
//! `.gltf` with embedded `data:` buffers), OBJ and ASCII / binary PLY.
//!
//! All readers are hand-written (no new dependencies) and bounded: hostile input yields
//! [`MeshError`], never a panic or an unbounded allocation.
//!
//! - **glTF:** `meshes[index]`, every primitive's `POSITION` accessor (float VEC3, any
//!   `byteStride`), in primitive order. Node transforms are not applied: the prop's own
//!   transform places the mesh. External (`uri` file) buffers are unsupported (the asset store
//!   holds one file).
//! - **OBJ:** `v` lines; `o` starts a new mesh (vertices before the first `o` belong to mesh 0
//!   together with the first object). Faces are ignored.
//! - **PLY:** the `vertex` element's `x,y,z` properties, `ascii`, `binary_little_endian` and
//!   `binary_big_endian`; one mesh (index 0).
//!
//! Vertices are deduplicated by position within [`DEDUP_TOLERANCE`] **file units** (0.1 mm for
//! metre files such as glTF), keeping the first occurrence, so file order is preserved.
//!
//! **Texture coordinates** ([`load_mesh`], for `CustomUv { source: MeshUv }` canvases, 03
//! §10.2) use the OBJ convention: origin at the bottom-left of the image, `v` up.
//!
//! - **OBJ:** `vt u v` lines, attached to a vertex by the first face corner `f v/vt…` that
//!   names both (global, 1-based or negative relative indices).
//! - **PLY:** the vertex element's `u`/`v`, `s`/`t` or `texture_u`/`texture_v` properties.
//! - **glTF:** the primitive's `TEXCOORD_0` accessor: float, or normalized unsigned byte /
//!   short, `VEC2`; glTF's top-left origin is flipped (`v' = 1 − v`).
//!
//! A vertex without coordinates has `uv: None`. A deduplicated vertex keeps the coordinates
//! of its first occurrence that has some.

use std::collections::HashMap;

use thiserror::Error;

/// Mesh load errors.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum MeshError {
    /// Unknown or unsupported format.
    #[error("unsupported mesh format")]
    Format,
    /// Malformed file.
    #[error("malformed mesh: {0}")]
    Malformed(String),
    /// Mesh index out of range.
    #[error("mesh {0} not found")]
    NoMesh(u32),
}

/// Deduplication distance in file units.
pub const DEDUP_TOLERANCE: f32 = 1.0e-4;
/// Largest vertex count read from a file (before deduplication).
pub const MAX_MESH_VERTICES: usize = 1 << 22;

fn bad(msg: impl Into<String>) -> MeshError {
    MeshError::Malformed(msg.into())
}

/// One mesh vertex: position in file units and its texture coordinates, if the file has
/// them (OBJ convention, see the module docs).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MeshVertex {
    /// Position (file units).
    pub pos: [f32; 3],
    /// Texture coordinates.
    pub uv: Option<[f32; 2]>,
}

impl MeshVertex {
    const fn at(pos: [f32; 3]) -> Self {
        Self { pos, uv: None }
    }
}

/// Loads the deduplicated vertices of mesh `index` (file units; the caller applies
/// `unit_scale`).
///
/// # Errors
/// [`MeshError`].
pub fn load_vertices(bytes: &[u8], index: u32) -> Result<Vec<[f32; 3]>, MeshError> {
    Ok(load_mesh(bytes, index)?.iter().map(|v| v.pos).collect())
}

/// [`load_vertices`] with texture coordinates.
///
/// # Errors
/// [`MeshError`].
pub fn load_mesh(bytes: &[u8], index: u32) -> Result<Vec<MeshVertex>, MeshError> {
    let raw = if bytes.starts_with(b"glTF") {
        glb(bytes, index)?
    } else if bytes.starts_with(b"ply") {
        if index != 0 {
            return Err(MeshError::NoMesh(index));
        }
        ply(bytes)?
    } else {
        let text = std::str::from_utf8(bytes).map_err(|_| MeshError::Format)?;
        let t = text.trim_start_matches('\u{feff}').trim_start();
        if t.starts_with('{') {
            gltf_json(t, None, index)?
        } else if looks_like_obj(t) {
            obj(t, index)?
        } else {
            return Err(MeshError::Format);
        }
    };
    Ok(dedup(&raw))
}

/// Keeps the first of every cluster of vertices closer than [`DEDUP_TOLERANCE`]; a kept vertex
/// without texture coordinates takes those of the first later duplicate that has some.
fn dedup(v: &[MeshVertex]) -> Vec<MeshVertex> {
    let tol = f64::from(DEDUP_TOLERANCE);
    #[allow(clippy::cast_possible_truncation)] // quantised grid key
    let key = |p: [f32; 3]| p.map(|c| (f64::from(c) / tol).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut out: Vec<MeshVertex> = Vec::new();
    'outer: for &vert in v {
        let p = vert.pos;
        let k = key(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(list) = grid.get(&[
                        k[0].saturating_add(dx),
                        k[1].saturating_add(dy),
                        k[2].saturating_add(dz),
                    ]) else {
                        continue;
                    };
                    for &i in list {
                        let Some(kept) = out.get_mut(i as usize) else {
                            continue;
                        };
                        let q = kept.pos;
                        let d2: f64 = (0..3)
                            .map(|a| (f64::from(p[a]) - f64::from(q[a])).powi(2))
                            .sum();
                        if d2 <= tol * tol {
                            if kept.uv.is_none() {
                                kept.uv = vert.uv;
                            }
                            continue 'outer;
                        }
                    }
                }
            }
        }
        let i = u32::try_from(out.len()).unwrap_or(u32::MAX);
        grid.entry(k).or_default().push(i);
        out.push(vert);
    }
    out
}

fn check_uv(uv: [f32; 2]) -> Option<[f32; 2]> {
    uv.iter().all(|c| c.is_finite()).then_some(uv)
}

fn check_vertex(p: [f32; 3]) -> Result<[f32; 3], MeshError> {
    if p.iter().all(|c| c.is_finite()) {
        Ok(p)
    } else {
        Err(bad("non-finite vertex"))
    }
}

// ---------------------------------------------------------------- OBJ

fn looks_like_obj(t: &str) -> bool {
    t.lines().any(|l| {
        let l = l.trim_start();
        l.starts_with("v ") || l.starts_with("v\t")
    })
}

/// A 1-based (or negative, relative to the current count) OBJ index → 0-based.
fn obj_index(s: &str, count: usize) -> Option<usize> {
    let i: i64 = s.parse().ok()?;
    match i {
        0 => None,
        i if i > 0 => usize::try_from(i - 1).ok().filter(|&i| i < count),
        i => count.checked_sub(usize::try_from(i.unsigned_abs()).ok()?),
    }
}

fn obj(text: &str, index: u32) -> Result<Vec<MeshVertex>, MeshError> {
    let mut mesh = 0u32;
    let mut seen_object = false;
    // Every vertex of the file (face indices are global), with its mesh.
    let mut all: Vec<(u32, MeshVertex)> = Vec::new();
    let mut texcoords: Vec<[f32; 2]> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("o") => {
                if seen_object {
                    mesh += 1;
                }
                seen_object = true;
            }
            Some("v") => {
                let mut p = [0.0f32; 3];
                for c in &mut p {
                    *c = it
                        .next()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| bad(format!("line {}: bad vertex", n + 1)))?;
                }
                all.push((mesh, MeshVertex::at(check_vertex(p)?)));
                if all.len() > MAX_MESH_VERTICES {
                    return Err(bad("too many vertices"));
                }
            }
            Some("vt") => {
                let u = it.next().and_then(|s| s.parse().ok());
                let v = it.next().and_then(|s| s.parse().ok()).or(Some(0.0));
                let (Some(u), Some(v)) = (u, v) else {
                    return Err(bad(format!("line {}: bad texture coordinate", n + 1)));
                };
                texcoords.push([u, v]);
                if texcoords.len() > MAX_MESH_VERTICES {
                    return Err(bad("too many texture coordinates"));
                }
            }
            Some("f") => {
                for corner in it {
                    let mut parts = corner.split('/');
                    let vi = parts.next().and_then(|s| obj_index(s, all.len()));
                    let ti = parts
                        .next()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| obj_index(s, texcoords.len()));
                    if let (Some(vi), Some(ti)) = (vi, ti)
                        && let Some((_, vert)) = all.get_mut(vi)
                        && vert.uv.is_none()
                    {
                        vert.uv = texcoords.get(ti).copied().and_then(check_uv);
                    }
                }
            }
            _ => {}
        }
    }
    if index > mesh {
        return Err(MeshError::NoMesh(index));
    }
    Ok(all
        .into_iter()
        .filter(|(m, _)| *m == index)
        .map(|(_, v)| v)
        .collect())
}

// ---------------------------------------------------------------- PLY

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlyFormat {
    Ascii,
    Le,
    Be,
}

#[derive(Clone, Copy)]
enum PlyType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl PlyType {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn read(self, b: &[u8], be: bool) -> f64 {
        macro_rules! rd {
            ($t:ty, $n:expr) => {{
                let mut a = [0u8; $n];
                a.copy_from_slice(&b[..$n]);
                if be {
                    <$t>::from_be_bytes(a)
                } else {
                    <$t>::from_le_bytes(a)
                }
            }};
        }
        match self {
            Self::I8 => f64::from(rd!(i8, 1)),
            Self::U8 => f64::from(rd!(u8, 1)),
            Self::I16 => f64::from(rd!(i16, 2)),
            Self::U16 => f64::from(rd!(u16, 2)),
            Self::I32 => f64::from(rd!(i32, 4)),
            Self::U32 => f64::from(rd!(u32, 4)),
            Self::F32 => f64::from(rd!(f32, 4)),
            Self::F64 => rd!(f64, 8),
        }
    }
}

struct PlyElement {
    name: String,
    count: usize,
    /// `(name, type)`; list properties are rejected before the vertex element.
    props: Vec<(String, PlyType)>,
    has_list: bool,
}

fn ply(bytes: &[u8]) -> Result<Vec<MeshVertex>, MeshError> {
    // Header is ASCII up to and including "end_header\n".
    let end = bytes
        .windows(10)
        .position(|w| w == b"end_header")
        .ok_or_else(|| bad("no end_header"))?;
    let mut body = end + 10;
    if bytes.get(body) == Some(&b'\r') {
        body += 1;
    }
    if bytes.get(body) == Some(&b'\n') {
        body += 1;
    }
    let header = std::str::from_utf8(&bytes[..end]).map_err(|_| bad("non-ASCII header"))?;
    let mut format = None;
    let mut elements: Vec<PlyElement> = Vec::new();
    for line in header.lines().skip(1) {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["format", f, ..] => {
                format = Some(match *f {
                    "ascii" => PlyFormat::Ascii,
                    "binary_little_endian" => PlyFormat::Le,
                    "binary_big_endian" => PlyFormat::Be,
                    _ => return Err(MeshError::Format),
                });
            }
            ["element", name, count] => elements.push(PlyElement {
                name: (*name).to_owned(),
                count: count.parse().map_err(|_| bad("bad element count"))?,
                props: Vec::new(),
                has_list: false,
            }),
            ["property", "list", ..] => {
                elements
                    .last_mut()
                    .ok_or_else(|| bad("property before element"))?
                    .has_list = true;
            }
            ["property", ty, name] => {
                let ty = PlyType::parse(ty).ok_or_else(|| bad(format!("unknown type {ty}")))?;
                elements
                    .last_mut()
                    .ok_or_else(|| bad("property before element"))?
                    .props
                    .push(((*name).to_owned(), ty));
            }
            _ => {}
        }
    }
    let format = format.ok_or_else(|| bad("no format line"))?;
    let vi = elements
        .iter()
        .position(|e| e.name == "vertex")
        .ok_or_else(|| bad("no vertex element"))?;
    // Binary elements before the vertex element must have a fixed size to be skipped.
    let mut skip_lines = 0usize;
    let mut skip_bytes = 0usize;
    for e in &elements[..vi] {
        if e.has_list && format != PlyFormat::Ascii {
            return Err(bad("list element before vertices"));
        }
        skip_lines = skip_lines.saturating_add(e.count);
        let row: usize = e.props.iter().map(|p| p.1.size()).sum();
        skip_bytes = skip_bytes.saturating_add(row.saturating_mul(e.count));
    }
    let ve = &elements[vi];
    if ve.has_list {
        return Err(bad("list property in vertex element"));
    }
    if ve.count > MAX_MESH_VERTICES {
        return Err(bad("too many vertices"));
    }
    let find = |n: &str| {
        ve.props
            .iter()
            .position(|p| p.0 == n)
            .ok_or_else(|| bad(format!("vertex has no {n}")))
    };
    let axes = [find("x")?, find("y")?, find("z")?];
    let uv_axes = [("u", "v"), ("s", "t"), ("texture_u", "texture_v")]
        .iter()
        .find_map(|(u, v)| {
            let at = |n: &str| ve.props.iter().position(|p| p.0 == n);
            Some([at(u)?, at(v)?])
        });
    let mut out = Vec::with_capacity(ve.count);
    #[allow(clippy::cast_possible_truncation)] // file values → f32 positions
    match format {
        PlyFormat::Ascii => {
            let text = std::str::from_utf8(&bytes[body..]).map_err(|_| bad("non-ASCII body"))?;
            let mut lines = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .skip(skip_lines);
            for _ in 0..ve.count {
                let line = lines.next().ok_or_else(|| bad("truncated vertex list"))?;
                let vals: Vec<f64> = line
                    .split_whitespace()
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .map_err(|_| bad("bad vertex value"))?;
                let get = |i: usize| vals.get(i).copied().ok_or_else(|| bad("short vertex row"));
                let pos = check_vertex([
                    get(axes[0])? as f32,
                    get(axes[1])? as f32,
                    get(axes[2])? as f32,
                ])?;
                let uv = match uv_axes {
                    Some([u, v]) => check_uv([get(u)? as f32, get(v)? as f32]),
                    None => None,
                };
                out.push(MeshVertex { pos, uv });
            }
        }
        PlyFormat::Le | PlyFormat::Be => {
            let be = format == PlyFormat::Be;
            let offsets: Vec<usize> = ve
                .props
                .iter()
                .scan(0usize, |o, p| {
                    let at = *o;
                    *o += p.1.size();
                    Some(at)
                })
                .collect();
            let row: usize = ve.props.iter().map(|p| p.1.size()).sum();
            let start = body.saturating_add(skip_bytes);
            let need = start.saturating_add(row.saturating_mul(ve.count));
            if bytes.len() < need {
                return Err(bad("truncated binary body"));
            }
            for r in 0..ve.count {
                let base = start + r * row;
                let read = |a: usize| {
                    let o = base + offsets[a];
                    ve.props[a].1.read(&bytes[o..], be) as f32
                };
                let pos = check_vertex(axes.map(read))?;
                let uv = uv_axes.and_then(|uv| check_uv(uv.map(read)));
                out.push(MeshVertex { pos, uv });
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- glTF

fn le_u32(b: &[u8], at: usize) -> Result<u32, MeshError> {
    let s = b.get(at..at + 4).ok_or_else(|| bad("truncated GLB"))?;
    let mut a = [0u8; 4];
    a.copy_from_slice(s);
    Ok(u32::from_le_bytes(a))
}

fn glb(bytes: &[u8], index: u32) -> Result<Vec<MeshVertex>, MeshError> {
    if le_u32(bytes, 4)? != 2 {
        return Err(MeshError::Format);
    }
    let total = (le_u32(bytes, 8)? as usize).min(bytes.len());
    let mut at = 12usize;
    let mut json = None;
    let mut bin = None;
    while at + 8 <= total {
        let len = le_u32(bytes, at)? as usize;
        let ty = le_u32(bytes, at + 4)?;
        let data = bytes
            .get(at + 8..(at + 8).saturating_add(len))
            .ok_or_else(|| bad("truncated GLB chunk"))?;
        match ty {
            0x4E4F_534A => json = Some(data),
            0x004E_4942 => bin = Some(data),
            _ => {}
        }
        at = at + 8 + len.next_multiple_of(4);
    }
    let json = json.ok_or_else(|| bad("GLB has no JSON chunk"))?;
    let text = std::str::from_utf8(json).map_err(|_| bad("GLB JSON is not UTF-8"))?;
    gltf_json(text, bin, index)
}

fn as_usize(v: Option<&serde_json::Value>, what: &str) -> Result<usize, MeshError> {
    v.and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| bad(format!("missing or bad {what}")))
}

fn opt_usize(v: Option<&serde_json::Value>, what: &str) -> Result<usize, MeshError> {
    match v {
        None => Ok(0),
        some => as_usize(some, what),
    }
}

/// Buffer access of one glTF document (decoded `data:` buffers are cached).
struct GltfBuffers<'a> {
    accessors: &'a [serde_json::Value],
    views: &'a [serde_json::Value],
    buffers: &'a [serde_json::Value],
    glb_bin: Option<&'a [u8]>,
    decoded: HashMap<usize, Vec<u8>>,
}

impl GltfBuffers<'_> {
    /// Reads accessor `ai` as `N` components per element, normalised to `f32`: `FLOAT`, and
    /// with `allow_normalized` also normalized `UNSIGNED_BYTE` / `UNSIGNED_SHORT`
    /// (glTF 2.0 §3.11). `None` elements are absent (no buffer view: all zeros).
    fn read<const N: usize>(
        &mut self,
        ai: usize,
        ty: &str,
        allow_normalized: bool,
        limit: usize,
    ) -> Result<Vec<[f32; N]>, MeshError> {
        let acc = self
            .accessors
            .get(ai)
            .ok_or_else(|| bad("accessor out of range"))?;
        if acc.get("type").and_then(serde_json::Value::as_str) != Some(ty) {
            return Err(bad(format!("accessor {ai} must be {ty}")));
        }
        let normalized = acc
            .get("normalized")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let (comp, scale) = match acc.get("componentType").and_then(serde_json::Value::as_u64) {
            Some(5126) => (4usize, None),
            Some(5121) if allow_normalized && normalized => (1, Some(255.0f32)),
            Some(5123) if allow_normalized && normalized => (2, Some(65_535.0f32)),
            _ => {
                return Err(bad(format!(
                    "accessor {ai} has an unsupported component type"
                )));
            }
        };
        let count = as_usize(acc.get("count"), "accessor count")?;
        if count > limit {
            return Err(bad("too many vertices"));
        }
        let Some(vi) = acc.get("bufferView") else {
            // No buffer view: all zeros (glTF 2.0 §3.6.2.3).
            return Ok(vec![[0.0f32; N]; count]);
        };
        let vi = as_usize(Some(vi), "bufferView")?;
        let view = self
            .views
            .get(vi)
            .ok_or_else(|| bad("bufferView out of range"))?;
        let bi = as_usize(view.get("buffer"), "buffer")?;
        let view_off = opt_usize(view.get("byteOffset"), "byteOffset")?;
        let view_len = as_usize(view.get("byteLength"), "byteLength")?;
        let elem = comp * N;
        // Vertex attribute elements are 4-byte aligned (glTF 2.0 §3.6.2.4).
        let stride = match opt_usize(view.get("byteStride"), "byteStride")? {
            0 => elem.next_multiple_of(4),
            s => s,
        };
        if stride < elem {
            return Err(bad("byteStride below the element size"));
        }
        let acc_off = opt_usize(acc.get("byteOffset"), "accessor byteOffset")?;
        let glb = self
            .glb_bin
            .filter(|_| bi == 0 && self.buffers.first().and_then(|b| b.get("uri")).is_none());
        let buffer: &[u8] = match glb {
            Some(b) => b,
            None => {
                if let std::collections::hash_map::Entry::Vacant(e) = self.decoded.entry(bi) {
                    let uri = self
                        .buffers
                        .get(bi)
                        .and_then(|b| b.get("uri"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| bad("buffer has no uri"))?;
                    e.insert(data_uri(uri)?);
                }
                self.decoded.get(&bi).map(Vec::as_slice).unwrap_or_default()
            }
        };
        let view_bytes = buffer
            .get(view_off..view_off.saturating_add(view_len))
            .ok_or_else(|| bad("bufferView exceeds buffer"))?;
        let mut out = Vec::with_capacity(count);
        for k in 0..count {
            let o = acc_off.saturating_add(k.saturating_mul(stride));
            let e = view_bytes
                .get(o..o.saturating_add(elem))
                .ok_or_else(|| bad("accessor exceeds bufferView"))?;
            let mut v = [0.0f32; N];
            for (c, slot) in v.iter_mut().enumerate() {
                let b = e
                    .get(c * comp..(c + 1) * comp)
                    .ok_or_else(|| bad("accessor exceeds bufferView"))?;
                *slot = match (comp, scale) {
                    (1, Some(s)) => f32::from(b[0]) / s,
                    (2, Some(s)) => f32::from(u16::from_le_bytes([b[0], b[1]])) / s,
                    _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                };
            }
            out.push(v);
        }
        Ok(out)
    }
}

fn gltf_json(text: &str, glb_bin: Option<&[u8]>, index: u32) -> Result<Vec<MeshVertex>, MeshError> {
    let doc: serde_json::Value =
        serde_json::from_str(text).map_err(|e| bad(format!("glTF JSON: {e}")))?;
    let list = |k: &str| doc.get(k).and_then(serde_json::Value::as_array);
    let meshes = list("meshes").ok_or(MeshError::NoMesh(index))?;
    let mesh = meshes.get(index as usize).ok_or(MeshError::NoMesh(index))?;
    let mut bufs = GltfBuffers {
        accessors: list("accessors").ok_or_else(|| bad("no accessors"))?,
        views: list("bufferViews").ok_or_else(|| bad("no bufferViews"))?,
        buffers: list("buffers").ok_or_else(|| bad("no buffers"))?,
        glb_bin,
        decoded: HashMap::new(),
    };
    let mut out: Vec<MeshVertex> = Vec::new();
    let prims = mesh
        .get("primitives")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| bad("mesh has no primitives"))?;
    for prim in prims {
        let attrs = prim.get("attributes");
        let ai = as_usize(attrs.and_then(|a| a.get("POSITION")), "POSITION")?;
        let acc = bufs
            .accessors
            .get(ai)
            .ok_or_else(|| bad("accessor out of range"))?;
        if acc.get("componentType").and_then(serde_json::Value::as_u64) != Some(5126)
            || acc.get("type").and_then(serde_json::Value::as_str) != Some("VEC3")
        {
            return Err(bad("POSITION must be float VEC3"));
        }
        let limit = MAX_MESH_VERTICES.saturating_sub(out.len());
        let pos = bufs.read::<3>(ai, "VEC3", false, limit)?;
        let uv = match attrs.and_then(|a| a.get("TEXCOORD_0")) {
            Some(t) => {
                let ti = as_usize(Some(t), "TEXCOORD_0")?;
                let uv = bufs.read::<2>(ti, "VEC2", true, MAX_MESH_VERTICES)?;
                if uv.len() != pos.len() {
                    return Err(bad("TEXCOORD_0 and POSITION counts differ"));
                }
                Some(uv)
            }
            None => None,
        };
        for (k, p) in pos.into_iter().enumerate() {
            let uv = uv
                .as_ref()
                .and_then(|t| t.get(k))
                .and_then(|t| check_uv([t[0], 1.0 - t[1]]));
            out.push(MeshVertex {
                pos: check_vertex(p)?,
                uv,
            });
        }
    }
    Ok(out)
}

/// Decodes a base64 `data:` URI; other URIs are unsupported.
fn data_uri(uri: &str) -> Result<Vec<u8>, MeshError> {
    let rest = uri.strip_prefix("data:").ok_or(MeshError::Format)?;
    let (_, b64) = rest
        .split_once(";base64,")
        .ok_or_else(|| bad("data URI is not base64"))?;
    base64(b64).ok_or_else(|| bad("bad base64"))
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        }))
    };
    let data: Vec<u8> = s
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (quads, tail) = data.as_chunks::<4>();
    for q in quads {
        let n = (val(q[0])? << 18) | (val(q[1])? << 12) | (val(q[2])? << 6) | val(q[3])?;
        out.extend_from_slice(&n.to_be_bytes()[1..]);
    }
    match *tail {
        [] => {}
        [a, b] => {
            let n = (val(a)? << 18) | (val(b)? << 12);
            out.push(n.to_be_bytes()[1]);
        }
        [a, b, c] => {
            let n = (val(a)? << 18) | (val(b)? << 12) | (val(c)? << 6);
            out.extend_from_slice(&n.to_be_bytes()[1..3]);
        }
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;

    use super::*;

    const TRI: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

    #[test]
    fn obj_objects_and_dedup() {
        let text = "# cube\nv 0 0 0\nv 1 0 0\nv 0.00005 0 0\nf 1 2 3\no second\nv 0 1 0\no third\nv 5 5 5\nv 6 6 6\n";
        assert_eq!(
            load_vertices(text.as_bytes(), 0).unwrap(),
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        );
        assert_eq!(
            load_vertices(text.as_bytes(), 1).unwrap(),
            vec![[5.0, 5.0, 5.0], [6.0, 6.0, 6.0]]
        );
        assert_eq!(load_vertices(text.as_bytes(), 2), Err(MeshError::NoMesh(2)));
        assert_eq!(load_vertices(b"\x00\x01", 0), Err(MeshError::Format));
    }

    #[test]
    fn ply_ascii_and_binary() {
        let ascii = "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0 255\n1 0 0 0\n0 1 0 9\n3 0 1 2\n";
        assert_eq!(load_vertices(ascii.as_bytes(), 0).unwrap(), TRI.to_vec());
        for (fmt, be) in [("binary_little_endian", false), ("binary_big_endian", true)] {
            let mut b = format!(
                "ply\nformat {fmt} 1.0\nelement vertex 3\nproperty double x\nproperty float y\nproperty float z\nend_header\n"
            )
            .into_bytes();
            for p in TRI {
                let x = f64::from(p[0]);
                b.extend_from_slice(&if be { x.to_be_bytes() } else { x.to_le_bytes() });
                for c in &p[1..] {
                    b.extend_from_slice(&if be { c.to_be_bytes() } else { c.to_le_bytes() });
                }
            }
            assert_eq!(load_vertices(&b, 0).unwrap(), TRI.to_vec(), "{fmt}");
            b.pop();
            assert!(load_vertices(&b, 0).is_err());
        }
    }

    fn tri_bin(stride_pad: usize) -> Vec<u8> {
        let mut bin = Vec::new();
        for p in TRI {
            for c in p {
                bin.extend_from_slice(&c.to_le_bytes());
            }
            bin.extend(std::iter::repeat_n(0u8, stride_pad));
        }
        bin
    }

    fn gltf_doc(uri: Option<&str>, len: usize, stride: usize) -> String {
        let buffer = match uri {
            Some(u) => format!(r#"{{"uri":"{u}","byteLength":{len}}}"#),
            None => format!(r#"{{"byteLength":{len}}}"#),
        };
        format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{buffer}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{len},"byteStride":{stride}}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}]}}"#
        )
    }

    fn encode64(b: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in b.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for k in 0..=c.len() {
                s.push(char::from(A[(n >> (18 - 6 * k)) as usize & 63]));
            }
        }
        s
    }

    #[test]
    fn gltf_embedded_and_glb() {
        let bin = tri_bin(4);
        let uri = format!("data:application/octet-stream;base64,{}", encode64(&bin));
        let doc = gltf_doc(Some(&uri), bin.len(), 16);
        assert_eq!(load_vertices(doc.as_bytes(), 0).unwrap(), TRI.to_vec());
        assert_eq!(load_vertices(doc.as_bytes(), 1), Err(MeshError::NoMesh(1)));

        let bin = tri_bin(0);
        let mut json = gltf_doc(None, bin.len(), 12).into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut glb = Vec::new();
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
        glb.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&u32::try_from(bin.len()).unwrap().to_le_bytes());
        glb.extend_from_slice(b"BIN\0");
        glb.extend_from_slice(&bin);
        assert_eq!(load_vertices(&glb, 0).unwrap(), TRI.to_vec());
        glb.truncate(glb.len() - 4);
        assert!(load_vertices(&glb, 0).is_err());
    }

    fn uvs(v: &[MeshVertex]) -> Vec<Option<[f32; 2]>> {
        v.iter().map(|v| v.uv).collect()
    }

    #[test]
    fn obj_texture_coordinates_follow_face_corners() {
        // Vertex 3 is named by a face corner without a vt; vertex 4 only by a negative index.
        let text = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\nvt 0.25 0.5\nvt 0.75 1\nvt 0.1 0.2\n\
                    f 1/1 2/2/1 3\nf -1/-1 1/3\nv 0.00001 0 0\nf 5/3 2 3\n";
        let m = load_mesh(text.as_bytes(), 0).unwrap();
        // The duplicate of vertex 1 is merged; vertex 1 keeps its first coordinates.
        assert_eq!(m.len(), 4);
        assert_eq!(
            uvs(&m),
            vec![Some([0.25, 0.5]), Some([0.75, 1.0]), None, Some([0.1, 0.2])]
        );
        // Global indices across objects: the face of object 1 names vertices of object 0.
        let two = "o a\nv 0 0 0\nvt 0.5 0.5\no b\nv 3 3 3\nf 2/1 1/1\n";
        assert_eq!(
            uvs(&load_mesh(two.as_bytes(), 1).unwrap()),
            vec![Some([0.5, 0.5])]
        );
        assert_eq!(
            uvs(&load_mesh(two.as_bytes(), 0).unwrap()),
            vec![Some([0.5, 0.5])]
        );
        // Out-of-range and zero indices are ignored, never a panic.
        let odd = "v 0 0 0\nvt 1 1\nf 0/1 9/1 1/9 -5/-5\n";
        assert_eq!(uvs(&load_mesh(odd.as_bytes(), 0).unwrap()), vec![None]);
        assert!(load_mesh(b"v 0 0 0\nvt x\n", 0).is_err());
    }

    #[test]
    fn ply_texture_coordinates() {
        for (u, v) in [("u", "v"), ("s", "t"), ("texture_u", "texture_v")] {
            let ascii = format!(
                "ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty float {u}\nproperty float {v}\nend_header\n0 0 0 0 0\n1 0 0 1 0\n0 1 0 0 1\n"
            );
            let m = load_mesh(ascii.as_bytes(), 0).unwrap();
            assert_eq!(
                uvs(&m),
                vec![Some([0.0, 0.0]), Some([1.0, 0.0]), Some([0.0, 1.0])],
                "{u}/{v}"
            );
        }
        let mut b = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nproperty ushort s\nproperty ushort t\nend_header\n".to_vec();
        for c in [1.0f32, 2.0, 3.0] {
            b.extend_from_slice(&c.to_le_bytes());
        }
        b.extend_from_slice(&3u16.to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        let m = load_mesh(&b, 0).unwrap();
        assert_eq!(
            m,
            vec![MeshVertex {
                pos: [1.0, 2.0, 3.0],
                uv: Some([3.0, 4.0])
            }]
        );
        // No coordinates: `None`, positions unchanged.
        let plain = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n1 2 3\n";
        assert_eq!(uvs(&load_mesh(plain.as_bytes(), 0).unwrap()), vec![None]);
    }

    /// A glTF document: positions (float VEC3) then texture coordinates as `uv_type`
    /// (5126 float, 5123 normalized ushort, 5121 normalized ubyte) in one data-URI buffer.
    fn gltf_uv_doc(uv_type: u32, uv: &[[f32; 2]]) -> String {
        let mut bin = tri_bin(0);
        let pos_len = bin.len();
        let (comp, stride) = match uv_type {
            5126 => (4, 8),
            5123 => (2, 4),
            _ => (1, 4),
        };
        for t in uv {
            let start = bin.len();
            for c in t {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                match comp {
                    4 => bin.extend_from_slice(&c.to_le_bytes()),
                    2 => bin.extend_from_slice(&((c * 65_535.0).round() as u16).to_le_bytes()),
                    _ => bin.push((c * 255.0).round() as u8),
                }
            }
            bin.resize(start + stride, 0);
        }
        let len = bin.len();
        let uri = format!("data:application/octet-stream;base64,{}", encode64(&bin));
        let uv_len = len - pos_len;
        let norm = if uv_type == 5126 {
            ""
        } else {
            r#","normalized":true"#
        };
        format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"uri":"{uri}","byteLength":{len}}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":{pos_len}}},
                           {{"buffer":0,"byteOffset":{pos_len},"byteLength":{uv_len},"byteStride":{stride}}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":{uv_type},"count":{n},"type":"VEC2"{norm}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1}}}}]}}]}}"#,
            n = uv.len()
        )
    }

    #[test]
    fn gltf_texcoord_0_is_flipped_to_bottom_left() {
        let uv = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        // glTF (0, 0) is the top-left corner: v' = 1 − v.
        let want = vec![Some([0.0, 1.0]), Some([1.0, 1.0]), Some([0.0, 0.0])];
        for ty in [5126, 5123, 5121] {
            let doc = gltf_uv_doc(ty, &uv);
            let m = load_mesh(doc.as_bytes(), 0).unwrap();
            assert_eq!(uvs(&m), want, "component type {ty}");
            assert_eq!(m.iter().map(|v| v.pos).collect::<Vec<_>>(), TRI.to_vec());
        }
        // A count mismatch is malformed; a non-normalized integer type is unsupported.
        let doc = gltf_uv_doc(5126, &uv[..2]);
        assert!(load_mesh(doc.as_bytes(), 0).is_err());
        let doc = gltf_uv_doc(5123, &uv).replace(r#","normalized":true"#, "");
        assert!(load_mesh(doc.as_bytes(), 0).is_err());
        // Without TEXCOORD_0 every vertex has `None`.
        let bin = tri_bin(0);
        let uri = format!("data:application/octet-stream;base64,{}", encode64(&bin));
        let plain = gltf_doc(Some(&uri), bin.len(), 12);
        assert_eq!(uvs(&load_mesh(plain.as_bytes(), 0).unwrap()), vec![None; 3]);
    }

    #[test]
    fn base64_round_trip() {
        for n in 0..10u8 {
            let b: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(base64(&encode64(&b)).unwrap(), b);
        }
    }

    proptest! {
        #[test]
        fn loaders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..256), idx in 0u32..3) {
            let _ = load_vertices(&bytes, idx);
            let mut p = b"ply\nformat binary_little_endian 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nend_header\n".to_vec();
            p.extend_from_slice(&bytes);
            let _ = load_vertices(&p, 0);
            let mut g = b"glTF\x02\0\0\0".to_vec();
            g.extend_from_slice(&bytes);
            let _ = load_vertices(&g, idx);
        }

        #[test]
        fn dedup_keeps_first_and_separates(points in prop::collection::vec(
            prop::array::uniform3(-10i32..10), 0..60)) {
            let v: Vec<MeshVertex> = points
                .iter()
                .map(|p| MeshVertex::at(p.map(|c| c as f32 * 0.01)))
                .collect();
            let d: Vec<[f32; 3]> = dedup(&v).iter().map(|v| v.pos).collect();
            for (i, a) in d.iter().enumerate() {
                for b in &d[i + 1..] {
                    prop_assert!(a != b);
                }
            }
            for p in &v {
                prop_assert!(d.contains(&p.pos));
            }
        }
    }
}
