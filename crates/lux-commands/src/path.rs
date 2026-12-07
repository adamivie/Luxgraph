//! [`DocPath`]: an RFC 6901 JSON Pointer into the canonical JSON view of the Document
//! (01 §5.2, §10.5).
//!
//! Maps keyed by id appear as objects whose keys are the ULID text; ordered collections appear
//! as arrays. `"-"` addresses the append position of an array (RFC 6902 `add`).

use std::fmt;
use std::str::FromStr;

use compact_str::CompactString;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One segment of a [`DocPath`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Seg {
    /// Object member (unescaped).
    Key(CompactString),
    /// Array index.
    Index(u32),
    /// `-`: one past the last array element (append).
    Append,
}

impl Seg {
    /// Text of the segment as it would appear in an object key (indices rendered in decimal).
    #[must_use]
    pub fn as_key(&self) -> CompactString {
        match self {
            Self::Key(k) => k.clone(),
            Self::Index(i) => compact_str::format_compact!("{i}"),
            Self::Append => CompactString::const_new("-"),
        }
    }
}

/// A path into the canonical document view, e.g. `/stage/props/01J…/name`.
///
/// The empty path (`""`) is the document root. Parsing classifies all-digit segments
/// (without leading zeros) as [`Seg::Index`]; whether a segment is used as an index or an
/// object key is ultimately decided by the value it is applied to (see [`Seg::as_key`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocPath(Vec<Seg>);

/// Invalid JSON Pointer text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DocPathError {
    /// Non-empty pointer that does not start with `/`.
    #[error("document path {0:?} must be empty or start with '/'")]
    NoLeadingSlash(String),
    /// `~` not followed by `0` or `1`.
    #[error("document path {0:?} has an invalid '~' escape")]
    BadEscape(String),
}

impl DocPath {
    /// The root path.
    #[must_use]
    pub const fn root() -> Self {
        Self(Vec::new())
    }

    /// Build from segments.
    #[must_use]
    pub fn from_segs(segs: Vec<Seg>) -> Self {
        Self(segs)
    }

    /// Segments.
    #[must_use]
    pub fn segs(&self) -> &[Seg] {
        &self.0
    }

    /// `true` for the root path.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Append an object key (builder style).
    #[must_use]
    pub fn key(mut self, k: impl Into<CompactString>) -> Self {
        self.0.push(Seg::Key(k.into()));
        self
    }

    /// Append an array index (builder style).
    #[must_use]
    pub fn index(mut self, i: u32) -> Self {
        self.0.push(Seg::Index(i));
        self
    }

    /// Parent path (`None` for the root).
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        let (_, head) = self.0.split_last()?;
        Some(Self(head.to_vec()))
    }

    /// Last segment (`None` for the root).
    #[must_use]
    pub fn last(&self) -> Option<&Seg> {
        self.0.last()
    }

    /// `true` if `self` equals `prefix` or lies below it (used by patch filters, 01 §10.5).
    #[must_use]
    pub fn starts_with(&self, prefix: &Self) -> bool {
        self.0.len() >= prefix.0.len()
            && self
                .0
                .iter()
                .zip(prefix.0.iter())
                .all(|(a, b)| a.as_key() == b.as_key())
    }

    /// Parse JSON Pointer text (RFC 6901).
    ///
    /// # Errors
    /// [`DocPathError`] on a missing leading `/` or an invalid `~` escape.
    pub fn parse(s: &str) -> Result<Self, DocPathError> {
        if s.is_empty() {
            return Ok(Self::root());
        }
        let Some(rest) = s.strip_prefix('/') else {
            return Err(DocPathError::NoLeadingSlash(s.to_owned()));
        };
        let mut segs = Vec::new();
        for raw in rest.split('/') {
            segs.push(parse_seg(raw).ok_or_else(|| DocPathError::BadEscape(s.to_owned()))?);
        }
        Ok(Self(segs))
    }
}

fn parse_seg(raw: &str) -> Option<Seg> {
    if raw == "-" {
        return Some(Seg::Append);
    }
    let is_index = !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && (raw == "0" || !raw.starts_with('0'));
    if is_index && let Ok(i) = raw.parse::<u32>() {
        return Some(Seg::Index(i));
    }
    let mut out = CompactString::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '~' {
            match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(Seg::Key(out))
}

impl fmt::Display for DocPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for seg in &self.0 {
            f.write_str("/")?;
            match seg {
                Seg::Key(k) => {
                    for c in k.chars() {
                        match c {
                            '~' => f.write_str("~0")?,
                            '/' => f.write_str("~1")?,
                            c => fmt::Write::write_char(f, c)?,
                        }
                    }
                }
                Seg::Index(i) => write!(f, "{i}")?,
                Seg::Append => f.write_str("-")?,
            }
        }
        Ok(())
    }
}

impl FromStr for DocPath {
    type Err = DocPathError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for DocPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for DocPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_rfc6901_escapes() {
        let p = DocPath::parse("/stage/props/a~1b~0c/3/-").unwrap();
        assert_eq!(
            p.segs(),
            &[
                Seg::Key("stage".into()),
                Seg::Key("props".into()),
                Seg::Key("a/b~c".into()),
                Seg::Index(3),
                Seg::Append
            ]
        );
        assert_eq!(p.to_string(), "/stage/props/a~1b~0c/3/-");
        assert!(DocPath::parse("stage").is_err());
        assert!(DocPath::parse("/a~2").is_err());
        assert_eq!(
            DocPath::parse("/01").unwrap().segs(),
            &[Seg::Key("01".into())]
        );
    }

    #[test]
    fn prefix_matching() {
        let p = DocPath::parse("/stage/props/X/name").unwrap();
        assert!(p.starts_with(&DocPath::parse("/stage").unwrap()));
        assert!(p.starts_with(&DocPath::root()));
        assert!(!p.starts_with(&DocPath::parse("/mixer").unwrap()));
    }
}
