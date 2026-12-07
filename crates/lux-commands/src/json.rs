//! Private JSON helpers shared by the view, the handlers and patch application: RFC 6901
//! navigation over [`serde_json::Value`] with [`Seg`]s, the "requested ⊆ stored" check of
//! generic writes, size accounting without allocation, and stable hashing.

use std::io;

use serde::Serialize;
use serde_json::Value;

use crate::path::Seg;

/// Resolve `seg` against an array of length `len` (`Append` is only valid for inserts and
/// resolves to `len`).
pub(crate) fn array_index(seg: &Seg, len: usize, allow_append: bool) -> Option<usize> {
    match seg {
        Seg::Index(i) => usize::try_from(*i).ok(),
        Seg::Append if allow_append => Some(len),
        Seg::Append => None,
        // RFC 6901: an array index is a decimal number without leading zeros; anything else
        // is not an index.
        Seg::Key(_) => None,
    }
}

/// Borrow the value at `segs` below `root`.
pub(crate) fn get<'a>(root: &'a Value, segs: &[Seg]) -> Option<&'a Value> {
    let mut cur = root;
    for seg in segs {
        cur = match cur {
            Value::Object(m) => m.get(seg.as_key().as_str())?,
            Value::Array(a) => a.get(array_index(seg, a.len(), false)?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Mutably borrow the value at `segs` below `root`.
pub(crate) fn get_mut<'a>(root: &'a mut Value, segs: &[Seg]) -> Option<&'a mut Value> {
    let mut cur = root;
    for seg in segs {
        cur = match cur {
            Value::Object(m) => m.get_mut(seg.as_key().as_str())?,
            Value::Array(a) => {
                let i = array_index(seg, a.len(), false)?;
                a.get_mut(i)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

/// `true` if every member/element present in `requested` is present in `stored` with an equal
/// value. Numbers compare with `f32` tolerance (document floats are `f32`; a requested `0.1`
/// is stored as `0.1f32`). Objects in `stored` may carry extra members (defaults filled by the
/// schema); arrays must have equal length.
pub(crate) fn subsumes(requested: &Value, stored: &Value) -> bool {
    match (requested, stored) {
        (Value::Object(r), Value::Object(s)) => r
            .iter()
            .all(|(k, rv)| s.get(k).is_some_and(|sv| subsumes(rv, sv))),
        (Value::Array(r), Value::Array(s)) => {
            r.len() == s.len() && r.iter().zip(s).all(|(a, b)| subsumes(a, b))
        }
        (Value::Number(r), Value::Number(s)) => match (r.as_f64(), s.as_f64()) {
            (Some(a), Some(b)) => numbers_match(a, b),
            _ => r == s,
        },
        // `Option` fields: a requested `null` is stored as `null`.
        (a, b) => a == b,
    }
}

/// Number equality up to the precision of an `f32` round trip.
fn numbers_match(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    // Both sides as f32: the document stores f32, so a requested f64 that rounds to the stored
    // f32 is a faithful write.
    #[allow(clippy::cast_possible_truncation)]
    let (fa, fb) = (a as f32, b as f32);
    fa == fb
}

/// A `Write` sink that only counts bytes (size accounting without allocating).
#[derive(Debug, Default)]
pub(crate) struct ByteCounter(pub(crate) usize);

impl io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serialized JSON size of `v` in bytes (`usize::MAX` if it cannot be serialized).
pub(crate) fn json_size<T: Serialize + ?Sized>(v: &T) -> usize {
    let mut c = ByteCounter::default();
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => c.0,
        Err(_) => usize::MAX,
    }
}

/// FNV-1a 64-bit (stable across runs and platforms; used for coalescing targets).
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Visit every string in `v` (keys excluded) and return the length of the longest one.
pub(crate) fn longest_string(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(longest_string).max().unwrap_or(0),
        Value::Object(m) => m.values().map(longest_string).max().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::path::DocPath;

    #[test]
    fn navigation() {
        let v = json!({"a": [1, {"b": 2}], "3": "x"});
        let p = DocPath::parse("/a/1/b").unwrap();
        assert_eq!(get(&v, p.segs()), Some(&json!(2)));
        // An index segment used on an object is a key.
        let p = DocPath::parse("/3").unwrap();
        assert_eq!(get(&v, p.segs()), Some(&json!("x")));
        assert_eq!(get(&v, DocPath::parse("/a/5").unwrap().segs()), None);
        assert_eq!(get(&v, DocPath::parse("/a/-").unwrap().segs()), None);
    }

    #[test]
    fn subsumption() {
        assert!(subsumes(
            &json!({"a": 0.1}),
            &json!({"a": f64::from(0.1f32), "b": 1})
        ));
        assert!(!subsumes(&json!({"a": 1, "zz": 2}), &json!({"a": 1})));
        assert!(!subsumes(&json!([1, 2]), &json!([1, 2, 3])));
        assert!(subsumes(&json!(null), &json!(null)));
        assert!(!subsumes(&json!(0.5), &json!(0.6)));
    }

    #[test]
    fn sizes_and_hash() {
        assert_eq!(json_size(&json!({"a": 1})), 7);
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(fnv1a64(b"a"), fnv1a64(b"b"));
        assert_eq!(longest_string(&json!({"k": ["abc", {"x": "hello"}]})), 5);
    }
}
