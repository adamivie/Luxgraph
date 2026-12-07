//! Schema tags (06 §17): every versioned JSON file starts with
//! `"schema": "luxgraph/<kind>@<major>.<minor>.<patch>"`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Parsed schema tag, e.g. `luxgraph/graph@1.0.0`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SchemaTag {
    /// Kind name, e.g. `"luxgraph/graph"`.
    pub kind: String,
    /// Major version (breaking).
    pub major: u32,
    /// Minor version (additive).
    pub minor: u32,
    /// Patch version.
    pub patch: u32,
}

/// Schema tag parse / compatibility error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// Not of the form `kind@M.m.p`.
    #[error("malformed schema tag {0:?}")]
    Malformed(String),
    /// Different kind than expected.
    #[error("expected schema kind {expected:?}, found {found:?}")]
    WrongKind {
        /// Expected kind.
        expected: String,
        /// Found kind.
        found: String,
    },
    /// Major version newer (06 `E0822`) or older (no migration path in M0, 06 `E0823`) than
    /// supported.
    #[error(
        "{kind} major version {found} is not supported (this build reads major {supported}{hint})",
        hint = if found > supported {
            "; the file was written by a newer LuxGraph, E0822"
        } else {
            "; no migration path from this older version, E0823"
        }
    )]
    UnsupportedMajor {
        /// Kind.
        kind: String,
        /// Found major.
        found: u32,
        /// Supported major.
        supported: u32,
    },
}

impl SchemaTag {
    /// Builds a tag.
    #[must_use]
    pub fn new(kind: impl Into<String>, major: u32, minor: u32, patch: u32) -> Self {
        Self {
            kind: kind.into(),
            major,
            minor,
            patch,
        }
    }

    /// Checks that this tag has `kind` and major version `major` (M0 rule: same major loads;
    /// newer minors load with unknown fields ignored).
    ///
    /// # Errors
    /// [`SchemaError::WrongKind`] / [`SchemaError::UnsupportedMajor`].
    pub fn check(&self, kind: &str, major: u32) -> Result<(), SchemaError> {
        if self.kind != kind {
            return Err(SchemaError::WrongKind {
                expected: kind.to_owned(),
                found: self.kind.clone(),
            });
        }
        if self.major != major {
            return Err(SchemaError::UnsupportedMajor {
                kind: self.kind.clone(),
                found: self.major,
                supported: major,
            });
        }
        Ok(())
    }
}

impl fmt::Display for SchemaTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}@{}.{}.{}",
            self.kind, self.major, self.minor, self.patch
        )
    }
}

impl FromStr for SchemaTag {
    type Err = SchemaError;

    /// Accepts `kind@M`, `kind@M.m` and `kind@M.m.p` (missing parts are 0).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || SchemaError::Malformed(s.to_owned());
        let (kind, ver) = s.rsplit_once('@').ok_or_else(bad)?;
        if kind.is_empty() || kind.contains(char::is_whitespace) {
            return Err(bad());
        }
        let mut parts = ver.split('.');
        let mut next = |required: bool| -> Result<u32, SchemaError> {
            match parts.next() {
                Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                    p.parse().map_err(|_| bad())
                }
                None if !required => Ok(0),
                _ => Err(bad()),
            }
        };
        let major = next(true)?;
        let minor = next(false)?;
        let patch = next(false)?;
        if parts.next().is_some() {
            return Err(bad());
        }
        Ok(Self {
            kind: kind.to_owned(),
            major,
            minor,
            patch,
        })
    }
}

impl Serialize for SchemaTag {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SchemaTag {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for SchemaTag {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SchemaTag".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "Schema tag `luxgraph/<kind>@<MAJOR>.<MINOR>.<PATCH>` (06 §17)",
            "pattern": r"^[^@\s]+@[0-9]+(\.[0-9]+){0,2}$"
        })
    }
}

/// Kind names and supported majors of the M0 files (06 §16.1 is the single authority for
/// file names and tags, errata E18).
pub mod kinds {
    /// `project.json`.
    pub const PROJECT: (&str, u32) = ("luxgraph/project", 1);
    /// `stage/stage.json` (settings, `emitter_order`, `controller_order`).
    pub const STAGE: (&str, u32) = ("luxgraph/stage", 1);
    /// `stage/props.json` (props in emitter order).
    pub const PROPS: (&str, u32) = ("luxgraph/props", 1);
    /// `stage/controllers.json` (controllers, ports, runs, embedded 04 payloads).
    pub const CONTROLLERS: (&str, u32) = ("luxgraph/controllers", 1);
    /// `content/graphs/*.json`.
    pub const GRAPH: (&str, u32) = ("luxgraph/graph", 1);
    /// `performance/mixer.json`.
    pub const MIXER: (&str, u32) = ("luxgraph/mixer", 1);
    /// Layout export for the virtual receiver.
    pub const LAYOUT: (&str, u32) = ("luxgraph/layout", 1);
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn parse_and_check() {
        let t: SchemaTag = "luxgraph/graph@1.2.3".parse().unwrap();
        assert_eq!(t, SchemaTag::new("luxgraph/graph", 1, 2, 3));
        assert_eq!(t.to_string(), "luxgraph/graph@1.2.3");
        assert!(t.check("luxgraph/graph", 1).is_ok());
        assert!(matches!(
            t.check("luxgraph/graph", 2),
            Err(SchemaError::UnsupportedMajor { .. })
        ));
        assert!(matches!(
            t.check("luxgraph/mixer", 1),
            Err(SchemaError::WrongKind { .. })
        ));
        assert_eq!("luxgraph/mixer@1".parse::<SchemaTag>().unwrap().minor, 0);
        for bad in ["", "x", "@1", "a@", "a@1.", "a@1.2.3.4", "a@x", "a b@1"] {
            assert!(bad.parse::<SchemaTag>().is_err(), "{bad}");
        }
        let j = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<SchemaTag>(&j).unwrap(), t);
    }

    proptest! {
        #[test]
        fn roundtrip(kind in "[a-z]{1,8}/[a-z_-]{1,12}", a in 0u32..1000, b in 0u32..1000, c in 0u32..1000) {
            let t = SchemaTag::new(kind, a, b, c);
            prop_assert_eq!(t.to_string().parse::<SchemaTag>().unwrap(), t);
        }
    }
}
