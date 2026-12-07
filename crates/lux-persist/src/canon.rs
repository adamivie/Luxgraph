//! Canonical serialization (06 §16.6, rules C-1..C-9) and content digests.
//!
//! The writer is a custom [`serde::Serializer`] that builds a small value tree ([`Node`]) and
//! then prints it. A tree (rather than streaming through `serde_json`) is needed because:
//!
//! * `f32` and `f64` must stay distinguishable (C-4: `f32` prints as the shortest `f32`
//!   representation, so `0.3f32` stays `0.3`); `serde_json::Value` widens everything to `f64`;
//! * scalar arrays print inline only when they fit in 120 columns (C-7), which needs lookahead;
//! * non-finite floats are rejected with the JSON pointer of the offending value (`E0803`)
//!   instead of being written as `null`.
//!
//! # Rules implemented
//!
//! | Rule | Implementation |
//! |---|---|
//! | C-1 | UTF-8, no BOM, `\n` line endings, 2-space indent, trailing newline |
//! | C-2 | struct fields in declaration order (serde order); map entries in the order the map type yields them: `IdMap`/`BTreeMap` are sorted by key, `HashMap` is forbidden in persisted types |
//! | C-3 | `IndexMap` order (02 nodes and edges) is preserved as stored, which follows from C-2's "as yielded" rule |
//! | C-4 | `f32` via `ryu` as `f32`, `f64` via `ryu` as `f64`; `-0.0` → `0.0`; integral floats keep `.0`; NaN/±Inf → [`CanonError::NonFinite`] |
//! | C-5 | integers are written as exact JSON integers (up to 128 bits) |
//! | C-6 | omission of default fields is decided by each type's serde attributes |
//! | C-7 | arrays whose elements are all scalars print inline (`[1.0, 2.0]`) when the whole line, including indentation, key and trailing comma, is ≤ 120 columns; otherwise and for any array containing objects or arrays, one element per line |
//! | C-8 | strings as-is: only `"`, `\` and control characters are escaped; non-ASCII stays literal |
//! | C-9 | [`file_digest`] = sha256 of the canonical bytes; [`project_digest`] over sorted `(path, digest)` pairs |
//!
//! The compact form ([`to_canonical_line`]) applies the same value rules without any whitespace;
//! it is used for single-line records (journal NDJSON, 06 §19.2).
//!
//! Property P-C1: for every persisted type, `canon(de(canon(x))) == canon(x)` (tested here and
//! in the store's document round-trip tests).

use std::fmt::Write as _;

use serde::Serialize;
use serde::ser::{self, Impossible};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

use lux_model::doc::asset::Sha256;

/// A sha256 digest of canonical bytes (C-9). Same representation as asset hashes.
pub type Digest = Sha256;

/// Maximum line width for inline scalar arrays (C-7).
pub const MAX_INLINE_WIDTH: usize = 120;

/// Canonical serialization failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CanonError {
    /// NaN / ±Inf reached the writer (`E0803`; D4 should prevent it).
    #[error("non-finite float at {pointer}")]
    NonFinite {
        /// JSON pointer of the value.
        pointer: String,
    },
    /// serde failure.
    #[error("serialization failed: {0}")]
    Serde(#[from] serde_json::Error),
    /// A type produced something JSON cannot represent (non-string map key, custom error).
    #[error("serialization failed: {0}")]
    Custom(String),
}

impl ser::Error for CanonError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Self::Custom(msg.to_string())
    }
}

/// Serialize `value` to canonical bytes: UTF-8, LF, 2-space indent, trailing newline,
/// declaration-order fields, map entries in map order, f32 printed as f32, `-0.0` → `0.0`,
/// integral floats as `1.0`, inline scalar arrays ≤ 120 columns (C-1..C-8).
///
/// # Errors
/// [`CanonError::NonFinite`] for NaN/±Inf, [`CanonError::Custom`] for values JSON cannot
/// represent.
pub fn to_canonical_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonError> {
    let node = to_node(value)?;
    let mut w = Writer::default();
    w.pretty(&node, 0, 0)?;
    w.out.push('\n');
    Ok(w.out.into_bytes())
}

/// Serialize `value` to a single canonical line (no whitespace, no trailing newline). Same
/// value rules as [`to_canonical_bytes`].
///
/// # Errors
/// As [`to_canonical_bytes`].
pub fn to_canonical_line<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, CanonError> {
    let node = to_node(value)?;
    let mut w = Writer::default();
    w.compact(&node)?;
    Ok(w.out.into_bytes())
}

/// `sha256(bytes)` (C-9 file digest).
#[must_use]
pub fn file_digest(bytes: &[u8]) -> Digest {
    let out = Sha256Hasher::digest(bytes);
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    Sha256(d)
}

/// C-9 project digest: sha256 over the `(relative_path, file_digest)` pairs sorted by path.
/// Each pair contributes `path`, `0x00`, the 64-character hex digest and `\n`, so the digest is
/// unambiguous and can be recomputed with standard tools.
pub fn project_digest<'a, I>(files: I) -> Digest
where
    I: IntoIterator<Item = (&'a str, &'a Digest)>,
{
    let mut pairs: Vec<(&str, &Digest)> = files.into_iter().collect();
    pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut h = Sha256Hasher::new();
    for (path, d) in pairs {
        h.update(path.as_bytes());
        h.update([0u8]);
        h.update(d.to_hex().as_bytes());
        h.update(b"\n");
    }
    let out = h.finalize();
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    Sha256(d)
}

// ---------------------------------------------------------------------------------------------
// Value tree
// ---------------------------------------------------------------------------------------------

/// Intermediate value tree of the canonical writer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Null,
    Bool(bool),
    /// Signed integer.
    Int(i128),
    /// Unsigned integer (kept separate so `u128::MAX` survives).
    UInt(u128),
    F32(f32),
    F64(f64),
    Str(String),
    Seq(Vec<Node>),
    /// Members in emission order.
    Map(Vec<(String, Node)>),
}

impl Node {
    fn is_scalar(&self) -> bool {
        !matches!(self, Self::Seq(_) | Self::Map(_))
    }

    /// Removes and returns the member `key` of a map node.
    pub(crate) fn remove_member(&mut self, key: &str) -> Option<Node> {
        let Self::Map(members) = self else {
            return None;
        };
        let pos = members.iter().position(|(k, _)| k == key)?;
        Some(members.remove(pos).1)
    }

    /// Appends a member to a map node (no-op for other nodes).
    pub(crate) fn push_member(&mut self, key: &str, value: Node) {
        if let Self::Map(members) = self {
            members.push((key.to_owned(), value));
        }
    }
}

/// Serializes any value into a [`Node`].
pub(crate) fn to_node<T: Serialize + ?Sized>(value: &T) -> Result<Node, CanonError> {
    value.serialize(NodeSer)
}

/// Prints a node in compact form.
pub(crate) fn node_to_line(node: &Node) -> Result<Vec<u8>, CanonError> {
    let mut w = Writer::default();
    w.compact(node)?;
    Ok(w.out.into_bytes())
}

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Writer {
    out: String,
    /// JSON pointer segments of the value being written (for `NonFinite`).
    path: Vec<String>,
}

impl Writer {
    fn pointer(&self) -> String {
        let mut p = String::new();
        for seg in &self.path {
            p.push('/');
            p.push_str(&seg.replace('~', "~0").replace('/', "~1"));
        }
        p
    }

    fn scalar(&mut self, node: &Node) -> Result<(), CanonError> {
        match node {
            Node::Null => self.out.push_str("null"),
            Node::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            Node::Int(i) => {
                let _ = write!(self.out, "{i}");
            }
            Node::UInt(u) => {
                let _ = write!(self.out, "{u}");
            }
            Node::F32(f) => {
                if !f.is_finite() {
                    return Err(CanonError::NonFinite {
                        pointer: self.pointer(),
                    });
                }
                if *f == 0.0 {
                    self.out.push_str("0.0");
                } else {
                    self.out.push_str(ryu::Buffer::new().format_finite(*f));
                }
            }
            Node::F64(f) => {
                if !f.is_finite() {
                    return Err(CanonError::NonFinite {
                        pointer: self.pointer(),
                    });
                }
                if *f == 0.0 {
                    self.out.push_str("0.0");
                } else {
                    self.out.push_str(ryu::Buffer::new().format_finite(*f));
                }
            }
            Node::Str(s) => write_json_string(&mut self.out, s),
            Node::Seq(_) | Node::Map(_) => {
                return Err(CanonError::Custom("internal: container in scalar".into()));
            }
        }
        Ok(())
    }

    fn compact(&mut self, node: &Node) -> Result<(), CanonError> {
        match node {
            Node::Seq(items) => {
                self.out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    self.path.push(i.to_string());
                    self.compact(item)?;
                    self.path.pop();
                }
                self.out.push(']');
            }
            Node::Map(members) => {
                self.out.push('{');
                for (i, (k, v)) in members.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    write_json_string(&mut self.out, k);
                    self.out.push(':');
                    self.path.push(k.clone());
                    self.compact(v)?;
                    self.path.pop();
                }
                self.out.push('}');
            }
            scalar => self.scalar(scalar)?,
        }
        Ok(())
    }

    /// Writes `node` at the current position. `indent` is the indentation (in spaces) of the
    /// line the value starts on; `col` is the column at which the value starts.
    fn pretty(&mut self, node: &Node, indent: usize, col: usize) -> Result<(), CanonError> {
        match node {
            Node::Map(members) if members.is_empty() => self.out.push_str("{}"),
            Node::Map(members) => {
                self.out.push_str("{\n");
                let inner = indent + 2;
                let last = members.len() - 1;
                for (i, (k, v)) in members.iter().enumerate() {
                    push_spaces(&mut self.out, inner);
                    let key_start = self.out.len();
                    write_json_string(&mut self.out, k);
                    self.out.push_str(": ");
                    let key_cols = self.out[key_start..].chars().count();
                    self.path.push(k.clone());
                    self.pretty_member(v, inner, inner + key_cols, i != last)?;
                    self.path.pop();
                    if i != last {
                        self.out.push(',');
                    }
                    self.out.push('\n');
                }
                push_spaces(&mut self.out, indent);
                self.out.push('}');
            }
            Node::Seq(items) => self.pretty_seq(items, indent, col, false)?,
            scalar => self.scalar(scalar)?,
        }
        Ok(())
    }

    fn pretty_member(
        &mut self,
        v: &Node,
        indent: usize,
        col: usize,
        trailing_comma: bool,
    ) -> Result<(), CanonError> {
        match v {
            Node::Seq(items) => self.pretty_seq(items, indent, col, trailing_comma),
            other => self.pretty(other, indent, col),
        }
    }

    fn pretty_seq(
        &mut self,
        items: &[Node],
        indent: usize,
        col: usize,
        trailing_comma: bool,
    ) -> Result<(), CanonError> {
        if items.is_empty() {
            self.out.push_str("[]");
            return Ok(());
        }
        if items.iter().all(Node::is_scalar) {
            // Try inline: render into a scratch buffer and measure.
            let mut scratch = Writer {
                out: String::new(),
                path: std::mem::take(&mut self.path),
            };
            scratch.out.push('[');
            let mut res = Ok(());
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    scratch.out.push_str(", ");
                }
                scratch.path.push(i.to_string());
                res = scratch.scalar(item);
                scratch.path.pop();
                if res.is_err() {
                    break;
                }
            }
            scratch.out.push(']');
            self.path = std::mem::take(&mut scratch.path);
            res?;
            let width = col + scratch.out.chars().count() + usize::from(trailing_comma);
            if width <= MAX_INLINE_WIDTH {
                self.out.push_str(&scratch.out);
                return Ok(());
            }
        }
        self.out.push_str("[\n");
        let inner = indent + 2;
        let last = items.len() - 1;
        for (i, item) in items.iter().enumerate() {
            push_spaces(&mut self.out, inner);
            self.path.push(i.to_string());
            self.pretty_member(item, inner, inner, i != last)?;
            self.path.pop();
            if i != last {
                self.out.push(',');
            }
            self.out.push('\n');
        }
        push_spaces(&mut self.out, indent);
        self.out.push(']');
        Ok(())
    }
}

fn push_spaces(out: &mut String, n: usize) {
    out.extend(std::iter::repeat_n(' ', n));
}

/// C-8 string escaping: `"`, `\` and C0 control characters only.
fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------------------------------
// Serializer → Node (serde_json's externally tagged data model)
// ---------------------------------------------------------------------------------------------

struct NodeSer;

impl ser::Serializer for NodeSer {
    type Ok = Node;
    type Error = CanonError;
    type SerializeSeq = SeqSer;
    type SerializeTuple = SeqSer;
    type SerializeTupleStruct = SeqSer;
    type SerializeTupleVariant = VariantSeqSer;
    type SerializeMap = MapSer;
    type SerializeStruct = MapSer;
    type SerializeStructVariant = VariantMapSer;

    fn serialize_bool(self, v: bool) -> Result<Node, CanonError> {
        Ok(Node::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<Node, CanonError> {
        Ok(Node::Int(i128::from(v)))
    }
    fn serialize_i16(self, v: i16) -> Result<Node, CanonError> {
        Ok(Node::Int(i128::from(v)))
    }
    fn serialize_i32(self, v: i32) -> Result<Node, CanonError> {
        Ok(Node::Int(i128::from(v)))
    }
    fn serialize_i64(self, v: i64) -> Result<Node, CanonError> {
        Ok(Node::Int(i128::from(v)))
    }
    fn serialize_i128(self, v: i128) -> Result<Node, CanonError> {
        Ok(Node::Int(v))
    }
    fn serialize_u8(self, v: u8) -> Result<Node, CanonError> {
        Ok(Node::UInt(u128::from(v)))
    }
    fn serialize_u16(self, v: u16) -> Result<Node, CanonError> {
        Ok(Node::UInt(u128::from(v)))
    }
    fn serialize_u32(self, v: u32) -> Result<Node, CanonError> {
        Ok(Node::UInt(u128::from(v)))
    }
    fn serialize_u64(self, v: u64) -> Result<Node, CanonError> {
        Ok(Node::UInt(u128::from(v)))
    }
    fn serialize_u128(self, v: u128) -> Result<Node, CanonError> {
        Ok(Node::UInt(v))
    }
    fn serialize_f32(self, v: f32) -> Result<Node, CanonError> {
        Ok(Node::F32(v))
    }
    fn serialize_f64(self, v: f64) -> Result<Node, CanonError> {
        Ok(Node::F64(v))
    }
    fn serialize_char(self, v: char) -> Result<Node, CanonError> {
        Ok(Node::Str(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<Node, CanonError> {
        Ok(Node::Str(v.to_owned()))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Node, CanonError> {
        Ok(Node::Seq(
            v.iter().map(|b| Node::UInt(u128::from(*b))).collect(),
        ))
    }
    fn serialize_none(self) -> Result<Node, CanonError> {
        Ok(Node::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Node, CanonError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Node, CanonError> {
        Ok(Node::Null)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Node, CanonError> {
        Ok(Node::Null)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Node, CanonError> {
        Ok(Node::Str(variant.to_owned()))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Node, CanonError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Node, CanonError> {
        Ok(Node::Map(vec![(
            variant.to_owned(),
            value.serialize(self)?,
        )]))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<SeqSer, CanonError> {
        Ok(SeqSer(Vec::with_capacity(len.unwrap_or(0))))
    }
    fn serialize_tuple(self, len: usize) -> Result<SeqSer, CanonError> {
        Ok(SeqSer(Vec::with_capacity(len)))
    }
    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqSer, CanonError> {
        Ok(SeqSer(Vec::with_capacity(len)))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantSeqSer, CanonError> {
        Ok(VariantSeqSer {
            variant,
            items: Vec::with_capacity(len),
        })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<MapSer, CanonError> {
        Ok(MapSer {
            members: Vec::with_capacity(len.unwrap_or(0)),
            key: None,
        })
    }
    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<MapSer, CanonError> {
        Ok(MapSer {
            members: Vec::with_capacity(len),
            key: None,
        })
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantMapSer, CanonError> {
        Ok(VariantMapSer {
            variant,
            members: Vec::with_capacity(len),
        })
    }
}

struct SeqSer(Vec<Node>);

impl ser::SerializeSeq for SeqSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonError> {
        self.0.push(value.serialize(NodeSer)?);
        Ok(())
    }
    fn end(self) -> Result<Node, CanonError> {
        Ok(Node::Seq(self.0))
    }
}

impl ser::SerializeTuple for SeqSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonError> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Node, CanonError> {
        ser::SerializeSeq::end(self)
    }
}

impl ser::SerializeTupleStruct for SeqSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonError> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Node, CanonError> {
        ser::SerializeSeq::end(self)
    }
}

struct VariantSeqSer {
    variant: &'static str,
    items: Vec<Node>,
}

impl ser::SerializeTupleVariant for VariantSeqSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonError> {
        self.items.push(value.serialize(NodeSer)?);
        Ok(())
    }
    fn end(self) -> Result<Node, CanonError> {
        Ok(Node::Map(vec![(
            self.variant.to_owned(),
            Node::Seq(self.items),
        )]))
    }
}

struct MapSer {
    members: Vec<(String, Node)>,
    key: Option<String>,
}

impl ser::SerializeMap for MapSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), CanonError> {
        self.key = Some(key.serialize(KeySer)?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), CanonError> {
        let key = self
            .key
            .take()
            .ok_or_else(|| CanonError::Custom("map value without a key".into()))?;
        self.members.push((key, value.serialize(NodeSer)?));
        Ok(())
    }
    fn end(self) -> Result<Node, CanonError> {
        Ok(Node::Map(self.members))
    }
}

impl ser::SerializeStruct for MapSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), CanonError> {
        self.members
            .push((key.to_owned(), value.serialize(NodeSer)?));
        Ok(())
    }
    fn end(self) -> Result<Node, CanonError> {
        Ok(Node::Map(self.members))
    }
}

struct VariantMapSer {
    variant: &'static str,
    members: Vec<(String, Node)>,
}

impl ser::SerializeStructVariant for VariantMapSer {
    type Ok = Node;
    type Error = CanonError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), CanonError> {
        self.members
            .push((key.to_owned(), value.serialize(NodeSer)?));
        Ok(())
    }
    fn end(self) -> Result<Node, CanonError> {
        Ok(Node::Map(vec![(
            self.variant.to_owned(),
            Node::Map(self.members),
        )]))
    }
}

/// Map-key serializer: JSON object keys are strings; integers, chars, bools and unit variants
/// are stringified like `serde_json` does.
struct KeySer;

fn key_error() -> CanonError {
    CanonError::Custom("map key must be a string, integer, bool, char or unit variant".into())
}

impl ser::Serializer for KeySer {
    type Ok = String;
    type Error = CanonError;
    type SerializeSeq = Impossible<String, CanonError>;
    type SerializeTuple = Impossible<String, CanonError>;
    type SerializeTupleStruct = Impossible<String, CanonError>;
    type SerializeTupleVariant = Impossible<String, CanonError>;
    type SerializeMap = Impossible<String, CanonError>;
    type SerializeStruct = Impossible<String, CanonError>;
    type SerializeStructVariant = Impossible<String, CanonError>;

    fn serialize_bool(self, v: bool) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_i8(self, v: i8) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_i16(self, v: i16) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_i32(self, v: i32) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_i64(self, v: i64) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_i128(self, v: i128) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_u8(self, v: u8) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_u16(self, v: u16) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_u32(self, v: u32) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_u64(self, v: u64) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_u128(self, v: u128) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_f32(self, _v: f32) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_f64(self, _v: f64) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_char(self, v: char) -> Result<String, CanonError> {
        Ok(v.to_string())
    }
    fn serialize_str(self, v: &str) -> Result<String, CanonError> {
        Ok(v.to_owned())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_none(self) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_unit(self) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<String, CanonError> {
        Ok(variant.to_owned())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String, CanonError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String, CanonError> {
        Err(key_error())
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, CanonError> {
        Err(key_error())
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, CanonError> {
        Err(key_error())
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, CanonError> {
        Err(key_error())
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, CanonError> {
        Err(key_error())
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, CanonError> {
        Err(key_error())
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, CanonError> {
        Err(key_error())
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, CanonError> {
        Err(key_error())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;
    use serde::Deserialize;

    use super::*;

    fn canon<T: Serialize>(v: &T) -> String {
        String::from_utf8(to_canonical_bytes(v).unwrap()).unwrap()
    }

    #[test]
    fn digest_of_empty_is_the_sha256_constant() {
        assert_eq!(
            file_digest(b"").to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn floats_follow_c4() {
        assert_eq!(canon(&0.1f32), "0.1\n");
        assert_eq!(canon(&0.3f32), "0.3\n");
        assert_eq!(canon(&1e-7f32), "1e-7\n");
        assert_eq!(canon(&-0.0f32), "0.0\n");
        assert_eq!(canon(&-0.0f64), "0.0\n");
        assert_eq!(canon(&1.0f32), "1.0\n");
        assert_eq!(canon(&1.0f64), "1.0\n");
        assert_eq!(canon(&0.3f64), "0.3\n");
        assert_eq!(canon(&f64::from(0.3f32)), "0.30000001192092896\n");
        assert_eq!(canon(&-2.5f64), "-2.5\n");
        assert!(matches!(
            to_canonical_bytes(&vec![1.0f32, f32::NAN]),
            Err(CanonError::NonFinite { pointer }) if pointer == "/1"
        ));
        assert!(matches!(
            to_canonical_bytes(&f64::INFINITY),
            Err(CanonError::NonFinite { .. })
        ));
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Sample {
        schema: String,
        zeta: u32,
        alpha: Vec<f32>,
        tags: Vec<String>,
        map: BTreeMap<String, i64>,
        nested: Vec<Inner>,
        empty: Vec<u8>,
        empty_map: BTreeMap<String, u8>,
        e: E,
        opt: Option<u8>,
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Inner {
        id: u64,
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    enum E {
        Unit,
        New(u8),
        Tuple(u8, u8),
        Struct { a: u8 },
    }

    #[test]
    fn golden_layout() {
        let mut map = BTreeMap::new();
        map.insert("b".to_owned(), 2);
        map.insert("a".to_owned(), 1);
        let s = Sample {
            schema: "luxgraph/test@1.0.0".into(),
            zeta: 7,
            alpha: vec![0.0, 1.5, -2.0],
            tags: vec!["ünïcode".into(), "q\"uote\n".into()],
            map,
            nested: vec![Inner { id: 1 }, Inner { id: u64::MAX }],
            empty: vec![],
            empty_map: BTreeMap::new(),
            e: E::Struct { a: 3 },
            opt: None,
        };
        let expected = r#"{
  "schema": "luxgraph/test@1.0.0",
  "zeta": 7,
  "alpha": [0.0, 1.5, -2.0],
  "tags": ["ünïcode", "q\"uote\n"],
  "map": {
    "a": 1,
    "b": 2
  },
  "nested": [
    {
      "id": 1
    },
    {
      "id": 18446744073709551615
    }
  ],
  "empty": [],
  "empty_map": {},
  "e": {
    "Struct": {
      "a": 3
    }
  },
  "opt": null
}
"#;
        assert_eq!(canon(&s), expected);
        let back: Sample = serde_json::from_str(expected).unwrap();
        assert_eq!(back, s);
        assert_eq!(canon(&E::Unit), "\"Unit\"\n");
        assert_eq!(canon(&E::New(1)), "{\n  \"New\": 1\n}\n");
        assert_eq!(canon(&E::Tuple(1, 2)), "{\n  \"Tuple\": [1, 2]\n}\n");
    }

    #[test]
    fn long_scalar_arrays_wrap_at_120_columns() {
        #[derive(Serialize)]
        struct W {
            v: Vec<u32>,
        }
        // `  "v": [` is 8 columns; 22 numbers of 4 digits + separators exceed 120.
        let short = W { v: vec![1000; 10] };
        assert!(canon(&short).contains("\"v\": [1000, "));
        let long = W { v: vec![1000; 30] };
        let text = canon(&long);
        assert!(text.contains("\"v\": [\n    1000,\n"), "{text}");
        // Exactly at the boundary: width == 120 is inline.
        let mut fits = 0;
        for n in 1..40 {
            let w = W { v: vec![7; n] };
            let line_len = 8 + (n * 3 - 2) + 1; // `  "v": ` + `[7, 7…]`
            let t = canon(&w);
            if line_len <= MAX_INLINE_WIDTH {
                assert!(t.contains("[7"), "n={n}");
                fits = n;
            } else {
                assert!(t.contains("[\n"), "n={n}");
            }
        }
        assert!(fits > 30);
    }

    #[test]
    fn non_string_keys_and_compact_lines() {
        let mut m = BTreeMap::new();
        m.insert(10u32, "x");
        m.insert(2u32, "y");
        assert_eq!(
            String::from_utf8(to_canonical_line(&m).unwrap()).unwrap(),
            r#"{"2":"y","10":"x"}"#
        );
        let mut bad = BTreeMap::new();
        bad.insert(vec![1u8], 1u8);
        assert!(matches!(
            to_canonical_bytes(&bad),
            Err(CanonError::Custom(_))
        ));
    }

    #[test]
    fn control_characters_are_escaped_minimally() {
        assert_eq!(canon(&"a\u{1}b/é"), "\"a\\u0001b/é\"\n");
    }

    #[test]
    fn project_digest_is_order_independent() {
        let a = file_digest(b"a");
        let b = file_digest(b"b");
        let d1 = project_digest([("x.json", &a), ("y.json", &b)]);
        let d2 = project_digest([("y.json", &b), ("x.json", &a)]);
        assert_eq!(d1, d2);
        let d3 = project_digest([("x.json", &b), ("y.json", &a)]);
        assert_ne!(d1, d3);
    }

    #[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
    struct Prop32 {
        a: f32,
        b: f64,
        v: Vec<f32>,
        s: String,
        m: BTreeMap<String, Vec<i64>>,
        j: serde_json::Value,
    }

    fn arb_json() -> impl Strategy<Value = serde_json::Value> {
        let leaf = prop_oneof![
            Just(serde_json::Value::Null),
            any::<bool>().prop_map(serde_json::Value::Bool),
            any::<i64>().prop_map(|i| serde_json::json!(i)),
            (-1e12f64..1e12).prop_map(|f| serde_json::json!(f)),
            ".{0,12}".prop_map(serde_json::Value::String),
        ];
        leaf.prop_recursive(3, 24, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..6).prop_map(serde_json::Value::Array),
                prop::collection::btree_map("[a-z]{1,6}", inner, 0..6)
                    .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
            ]
        })
    }

    proptest! {
        /// P-C1 on a mixed type: canon(de(canon(x))) == canon(x), and the value round-trips.
        #[test]
        fn canonical_round_trip(
            a in any::<f32>().prop_filter("finite", |f| f.is_finite()),
            b in any::<f64>().prop_filter("finite", |f| f.is_finite()),
            v in prop::collection::vec(any::<f32>().prop_filter("finite", |f| f.is_finite()), 0..40),
            s in ".{0,40}",
            m in prop::collection::btree_map(".{0,8}", prop::collection::vec(any::<i64>(), 0..30), 0..5),
            j in arb_json(),
        ) {
            let x = Prop32 { a, b, v, s, m, j };
            let bytes = to_canonical_bytes(&x).unwrap();
            let back: Prop32 = serde_json::from_slice(&bytes).unwrap();
            let again = to_canonical_bytes(&back).unwrap();
            prop_assert_eq!(&bytes, &again);
            // Floats are exact (bitwise, modulo -0.0 normalization).
            prop_assert_eq!(back.a, if x.a == 0.0 { 0.0 } else { x.a });
            prop_assert_eq!(back.b, if x.b == 0.0 { 0.0 } else { x.b });
            for (p, q) in back.v.iter().zip(&x.v) {
                prop_assert!(p == q);
            }
            // Compact line form parses to the same value.
            let line = to_canonical_line(&x).unwrap();
            prop_assert!(!line.contains(&b'\n'));
            let from_line: Prop32 = serde_json::from_slice(&line).unwrap();
            prop_assert_eq!(to_canonical_bytes(&from_line).unwrap(), bytes);
        }
    }
}
