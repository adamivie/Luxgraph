//! The IC database (04 §15.1): embedded `data/ics.json` plus project overrides.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::layout::{BitDepth, ChannelLayout, ColorOrder};
use crate::spec::{IcId, IcSpec, IcSpecError, OrderError};

/// Schema tag of the database file.
pub const IC_DB_SCHEMA: &str = "luxgraph/ic-db@1.0.0";

/// The embedded database source (`crates/lux-ic/data/ics.json`).
pub const BUILTIN_JSON: &str = include_str!("../data/ics.json");

/// On-disk file shape (`data/ics.json`, `stage/ic_overrides.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IcDbFile {
    /// `"luxgraph/ic-db@1.0.0"`.
    pub schema: String,
    /// Entries.
    pub ics: Vec<IcSpec>,
}

/// Error loading an IC database.
#[derive(Debug, thiserror::Error)]
pub enum IcDbError {
    /// JSON syntax / shape error.
    #[error("invalid IC database JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// Wrong or unsupported schema tag.
    #[error("unsupported IC database schema {0:?} (expected {IC_DB_SCHEMA})")]
    Schema(String),
    /// Two entries with the same id in one file.
    #[error("duplicate IC id {0:?}")]
    Duplicate(String),
    /// An alias (or id) resolves to two different entries.
    #[error("IC alias {alias:?} is used by both {first:?} and {second:?}")]
    AliasConflict {
        /// The lowercased alias.
        alias: String,
        /// Entry that claimed it first.
        first: String,
        /// Entry that claimed it again.
        second: String,
    },
    /// An entry failed validation.
    #[error("IC {id:?} is invalid: {source}")]
    Invalid {
        /// Entry id.
        id: String,
        /// Reason.
        #[source]
        source: IcSpecError,
    },
}

/// Error resolving a channel layout (plan diagnostic E0410).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IcLayoutError {
    /// No entry with this id or alias.
    #[error("unknown IC {0:?}")]
    Unknown(String),
    /// The colour order / emitter override does not fit the IC.
    #[error("colour order does not fit IC {id:?}: {source}")]
    Order {
        /// Entry id.
        id: String,
        /// Reason.
        #[source]
        source: OrderError,
    },
}

/// Lookup table of ICs by id and alias (case-insensitive).
#[derive(Clone, Debug, Default)]
pub struct IcDb {
    by_id: BTreeMap<IcId, IcSpec>,
    /// Lowercased alias / id → id.
    aliases: BTreeMap<String, IcId>,
}

/// Checks the schema tag `luxgraph/ic-db@MAJOR.MINOR.PATCH` (major 1; newer minors load and
/// ignore unknown fields).
fn check_schema(tag: &str) -> Result<(), IcDbError> {
    let bad = || IcDbError::Schema(tag.to_owned());
    let (kind, ver) = tag.split_once('@').ok_or_else(bad)?;
    let expected_kind = IC_DB_SCHEMA.split('@').next().unwrap_or_default();
    if kind != expected_kind {
        return Err(bad());
    }
    let mut parts = ver.split('.');
    let major = parts.next().and_then(|m| m.parse::<u32>().ok());
    let rest_ok = parts.all(|p| p.parse::<u32>().is_ok());
    if major != Some(1) || !rest_ok {
        return Err(bad());
    }
    Ok(())
}

impl IcDb {
    /// Parses the embedded database.
    ///
    /// # Errors
    /// [`IcDbError`] if the embedded file is invalid (a build defect; covered by tests).
    pub fn builtin() -> Result<Self, IcDbError> {
        Self::from_json(BUILTIN_JSON)
    }

    /// Parses a database file.
    ///
    /// # Errors
    /// [`IcDbError`] on syntax, schema-major, validation, duplicate-id or alias problems.
    pub fn from_json(json: &str) -> Result<Self, IcDbError> {
        let file: IcDbFile = serde_json::from_str(json)?;
        Self::from_file(file)
    }

    /// Builds a database from a parsed file.
    ///
    /// # Errors
    /// See [`IcDb::from_json`].
    pub fn from_file(file: IcDbFile) -> Result<Self, IcDbError> {
        let mut db = Self::default();
        db.merge(file)?;
        Ok(db)
    }

    /// Merges override entries by id (project `stage/ic_overrides.json`, 04 §15.1): an entry
    /// with an existing id replaces it (including its aliases); new ids are added. The
    /// database is unchanged if the file is invalid.
    ///
    /// # Errors
    /// [`IcDbError`] on schema, validation, duplicate-id (within the file) or alias conflicts.
    pub fn merge(&mut self, overrides: IcDbFile) -> Result<(), IcDbError> {
        check_schema(&overrides.schema)?;
        let mut by_id = self.by_id.clone();
        let mut seen = BTreeSet::new();
        for spec in overrides.ics {
            spec.validate().map_err(|source| IcDbError::Invalid {
                id: spec.id.0.clone(),
                source,
            })?;
            if !seen.insert(spec.id.clone()) {
                return Err(IcDbError::Duplicate(spec.id.0));
            }
            by_id.insert(spec.id.clone(), spec);
        }
        let aliases = Self::alias_index(&by_id)?;
        self.by_id = by_id;
        self.aliases = aliases;
        Ok(())
    }

    /// Rebuilds the alias index. Ids win over aliases of other entries only if no alias
    /// collides with an id: any collision is an error.
    fn alias_index(by_id: &BTreeMap<IcId, IcSpec>) -> Result<BTreeMap<String, IcId>, IcDbError> {
        let mut out: BTreeMap<String, IcId> = BTreeMap::new();
        for spec in by_id.values() {
            let names =
                std::iter::once(spec.id.as_str()).chain(spec.aliases.iter().map(String::as_str));
            for name in names {
                let key = name.trim().to_lowercase();
                if key.is_empty() {
                    continue;
                }
                match out.get(&key) {
                    Some(other) if *other != spec.id => {
                        return Err(IcDbError::AliasConflict {
                            alias: key,
                            first: other.0.clone(),
                            second: spec.id.0.clone(),
                        });
                    }
                    Some(_) => {}
                    None => {
                        out.insert(key, spec.id.clone());
                    }
                }
            }
        }
        Ok(out)
    }

    /// Resolves an id or alias (case-insensitive, surrounding whitespace ignored).
    #[must_use]
    pub fn get(&self, id_or_alias: &str) -> Option<&IcSpec> {
        if let Some(s) = self.by_id.get(&IcId(id_or_alias.to_owned())) {
            return Some(s);
        }
        let key = id_or_alias.trim().to_lowercase();
        self.aliases.get(&key).and_then(|id| self.by_id.get(id))
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// True if the database has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// All entries in id order.
    pub fn iter(&self) -> impl Iterator<Item = &IcSpec> {
        self.by_id.values()
    }

    /// Per-pixel wire layout of an IC (04 §15.5): `order` (port colour order) or the IC's
    /// `default_order`, and `depth` or the IC's wire depth.
    ///
    /// # Errors
    /// [`IcLayoutError`] for an unknown IC or an order that does not fit its emitters
    /// (plan diagnostic E0410).
    pub fn layout(
        &self,
        id: &str,
        order: Option<&ColorOrder>,
        depth: Option<BitDepth>,
    ) -> Result<ChannelLayout, IcLayoutError> {
        let spec = self
            .get(id)
            .ok_or_else(|| IcLayoutError::Unknown(id.to_owned()))?;
        spec.layout(order, depth)
            .map_err(|source| IcLayoutError::Order {
                id: spec.id.0.clone(),
                source,
            })
    }

    /// Maximum refresh rate of a chain of `n_px` pixels of IC `id` (04 §15.4); `None` for an
    /// unknown IC, `f32::INFINITY` when the IC has no timing model.
    #[must_use]
    pub fn max_hz(&self, id: &str, n_px: u32) -> Option<f32> {
        self.get(id).map(|s| s.max_hz(n_px))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Emitter;

    fn file(ics: &str) -> String {
        format!(r#"{{"schema":"luxgraph/ic-db@1.2.0","ics":[{ics}]}}"#)
    }

    const MINI: &str = r#"{"id":"abc","name":"ABC","aliases":["Alpha"],"interface":{"type":"Unspecified"},
        "emitters":["R","G","B"],"default_order":"Grb","wire_depth":"B8","ma_per_channel":10,
        "refresh":{"bits_per_ic":24,"bit_time_ns":1250,"frame_overhead_us":50}}"#;

    #[test]
    fn builtin_has_the_m0_entries() {
        let db = IcDb::builtin().unwrap();
        assert_eq!(db.len(), 5);
        for id in [
            "ws2811",
            "ws2812b",
            "sk6812_rgbw",
            "generic_rgb8",
            "generic_rgbw8",
        ] {
            let s = db.get(id).unwrap();
            assert_eq!(s.id.as_str(), id);
            assert!(s.validate().is_ok());
        }
        assert_eq!(db.get("NeoPixel").unwrap().id.as_str(), "ws2812b");
        assert_eq!(db.get(" WS2812B ").unwrap().id.as_str(), "ws2812b");
        assert!(db.get("nope").is_none());
    }

    #[test]
    fn builtin_layouts() {
        use Emitter::*;
        let db = IcDb::builtin().unwrap();
        let l = db.layout("ws2812b", None, None).unwrap();
        assert_eq!((l.emitters.as_slice(), l.bytes_per_px), (&[G, R, B][..], 3));
        let l = db.layout("sk6812_rgbw", None, None).unwrap();
        assert_eq!(
            (l.emitters.as_slice(), l.bytes_per_px),
            (&[G, R, B, W][..], 4)
        );
        let l = db.layout("ws2811", Some(&ColorOrder::Brg), None).unwrap();
        assert_eq!(l.emitters.as_slice(), &[B, R, G]);
        let l = db.layout("generic_rgbw8", None, None).unwrap();
        assert_eq!(l.emitters.as_slice(), &[R, G, B, W]);
        // A 3-emitter custom order on an RGBW IC does not fit.
        let bad = ColorOrder::Custom(smallvec::smallvec![R, G, B]);
        assert!(matches!(
            db.layout("sk6812_rgbw", Some(&bad), None),
            Err(IcLayoutError::Order { .. })
        ));
        assert!(matches!(
            db.layout("x", None, None),
            Err(IcLayoutError::Unknown(_))
        ));
    }

    #[test]
    fn builtin_refresh_limits() {
        let db = IcDb::builtin().unwrap();
        // 680 px · 30 µs + 280 µs = 20.68 ms → 48.36 Hz (04 §15.4 example).
        let hz = db.max_hz("ws2812b", 680).unwrap();
        assert!((hz - 48.356).abs() < 0.01, "{hz}");
        // RGBW: 512 px · 40 µs + 80 µs = 20.56 ms → 48.64 Hz.
        let hz = db.max_hz("sk6812_rgbw", 512).unwrap();
        assert!((hz - 48.638).abs() < 0.01, "{hz}");
        assert!(db.max_hz("generic_rgb8", 100_000).unwrap().is_infinite());
        assert!(db.max_hz("missing", 1).is_none());
    }

    #[test]
    fn schema_checks() {
        assert!(IcDb::from_json(&file(MINI)).is_ok());
        let wrong = file(MINI).replace("@1.2.0", "@2.0.0");
        assert!(matches!(IcDb::from_json(&wrong), Err(IcDbError::Schema(_))));
        let wrong = file(MINI).replace("ic-db", "ic-database");
        assert!(matches!(IcDb::from_json(&wrong), Err(IcDbError::Schema(_))));
        assert!(matches!(IcDb::from_json("{"), Err(IcDbError::Json(_))));
    }

    #[test]
    fn duplicates_and_aliases() {
        let dup = file(&format!("{MINI},{MINI}"));
        assert!(matches!(
            IcDb::from_json(&dup),
            Err(IcDbError::Duplicate(_))
        ));
        let other = MINI.replace(r#""id":"abc""#, r#""id":"xyz""#);
        let clash = file(&format!("{MINI},{other}"));
        assert!(matches!(
            IcDb::from_json(&clash),
            Err(IcDbError::AliasConflict { .. })
        ));
        let db = IcDb::from_json(&file(MINI)).unwrap();
        assert_eq!(db.get("ALPHA").unwrap().id.as_str(), "abc");
    }

    #[test]
    fn invalid_entries_are_rejected() {
        let bad_id = MINI.replace(r#""id":"abc""#, r#""id":"A-B""#);
        assert!(matches!(
            IcDb::from_json(&file(&bad_id)),
            Err(IcDbError::Invalid { .. })
        ));
        let bad_order = MINI.replace(r#""Grb""#, r#"{"Custom":["R","G"]}"#);
        assert!(matches!(
            IcDb::from_json(&file(&bad_order)),
            Err(IcDbError::Invalid { .. })
        ));
        let bad_ppi = MINI.replace(r#""wire_depth""#, r#""pixels_per_ic":2,"wire_depth""#);
        assert!(matches!(
            IcDb::from_json(&file(&bad_ppi)),
            Err(IcDbError::Invalid { .. })
        ));
    }

    #[test]
    fn merge_overrides_by_id() {
        let mut db = IcDb::builtin().unwrap();
        let o: IcDbFile = serde_json::from_str(&file(
            &MINI
                .replace(r#""id":"abc""#, r#""id":"ws2812b""#)
                .replace(r#""Alpha""#, r#""Custom2812""#),
        ))
        .unwrap();
        db.merge(o).unwrap();
        assert_eq!(db.len(), 5);
        let s = db.get("custom2812").unwrap();
        assert_eq!(s.ma_per_channel, 10.0);
        // The replaced entry's old aliases are gone.
        assert!(db.get("NeoPixel").is_none());
        // A failing merge leaves the database untouched.
        let bad: IcDbFile = serde_json::from_str(&file(&format!("{MINI},{MINI}"))).unwrap();
        assert!(db.merge(bad).is_err());
        assert_eq!(db.len(), 5);
    }
}
