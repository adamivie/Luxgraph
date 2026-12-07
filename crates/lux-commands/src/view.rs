//! The canonical JSON view of a [`Document`] (01 §10.5): one tree rooted at `/`, the same
//! logical content as the project files, ids as object keys for maps, arrays for ordered
//! collections.
//!
//! Top-level members: `/project`, `/stage`, `/graphs/{id}`, `/mixer`, `/assets/{id}`.
//! Later waves add `/arrangement`, `/session`, … as the model grows.

use lux_model::Document;
use serde_json::Value;

use crate::handler::ValidationReason;
use crate::path::DocPath;

/// Serialize the whole document (`doc.snapshot`).
#[must_use]
pub fn snapshot(doc: &Document) -> Value {
    let _ = doc;
    unimplemented!("owner: commands agent")
}

/// Serialize the value at `path` (`doc.get`; `Upsert` patch values). `depth` limits nesting
/// (deeper objects/arrays are replaced by `{"$truncated": len}`); `None` = unlimited.
///
/// # Errors
/// [`ValidationReason::NoSuchPath`].
pub fn get(doc: &Document, path: &DocPath, depth: Option<u32>) -> Result<Value, ValidationReason> {
    let _ = (doc, path, depth);
    unimplemented!("owner: commands agent")
}

/// Write `value` at `path` through the property schema (the dispatch target of
/// [`SetProperty`](crate::SetProperty)); returns the old value.
///
/// # Errors
/// [`ValidationReason`] (no such path, type mismatch, read-only).
pub fn set(doc: &mut Document, path: &DocPath, value: Value) -> Result<Value, ValidationReason> {
    let _ = (doc, path, value);
    unimplemented!("owner: commands agent")
}
