//! Typed, stable identifiers (01 §5.1).
//!
//! Every document entity is addressed by a [`Id<T>`]: a 128-bit [ULID](https://github.com/ulid/spec)
//! tagged at the type level with an *id kind* from [`kind`]. IDs are stable across renames,
//! globally unique across entity kinds (Document invariant D2) and serialize as the canonical
//! 26-character Crockford base32 string (uppercase).
//!
//! ```
//! use lux_core::id::{IdGen, PropId};
//! let mut ids = IdGen::deterministic(7, 1_700_000_000_000);
//! let a: PropId = ids.next();
//! let b: PropId = ids.next();
//! assert!(a < b); // monotonic: creation order == sort order
//! assert_eq!(a, a.to_string().parse().unwrap());
//! ```

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

/// Ordered persistent map keyed by ids, used for every entity collection of the Document.
///
/// `imbl::OrdMap` gives O(1) clones (structural sharing) and deterministic, sorted iteration
/// order, which keeps serialization canonical (06 §16.6 C-2).
pub type IdMap<K, V> = imbl::OrdMap<K, V>;

/// A typed ULID. `T` is a zero-sized *id kind* marker (see [`kind`]); it only exists at the type
/// level, so `Id<T>` is `Copy`, 16 bytes, and has no trait bounds on `T`.
pub struct Id<T> {
    raw: Ulid,
    _kind: PhantomData<fn() -> T>,
}

impl<T> Id<T> {
    /// Wraps a raw ULID.
    #[inline]
    #[must_use]
    pub const fn from_ulid(raw: Ulid) -> Self {
        Self {
            raw,
            _kind: PhantomData,
        }
    }

    /// Builds an id from its 128-bit integer value.
    #[inline]
    #[must_use]
    pub const fn from_u128(v: u128) -> Self {
        Self::from_ulid(Ulid(v))
    }

    /// The raw ULID.
    #[inline]
    #[must_use]
    pub const fn ulid(self) -> Ulid {
        self.raw
    }

    /// The 128-bit integer value.
    #[inline]
    #[must_use]
    pub const fn to_u128(self) -> u128 {
        self.raw.0
    }

    /// Millisecond UNIX timestamp encoded in the ULID (creation time for generated ids).
    #[inline]
    #[must_use]
    pub const fn timestamp_ms(self) -> u64 {
        (self.raw.0 >> 80) as u64
    }

    /// Re-tags the id with another kind. Use only for *derived* identities that intentionally
    /// share the 128-bit value (e.g. 02's derived inner node ids are computed, not cast).
    #[inline]
    #[must_use]
    pub const fn cast<U>(self) -> Id<U> {
        Id::from_ulid(self.raw)
    }

    /// Writes the canonical 26-character form into `buf` and returns it as `&str`.
    /// Allocation-free (usable on RT threads, e.g. for fixed-size log buffers).
    pub fn encode_to(self, buf: &mut [u8; ULID_LEN]) -> &str {
        encode_crockford(self.raw.0, buf)
    }
}

/// Length of the canonical textual ULID form.
pub const ULID_LEN: usize = 26;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn encode_crockford(mut v: u128, buf: &mut [u8; ULID_LEN]) -> &str {
    for slot in buf.iter_mut().rev() {
        // `v & 31` is always < 32, so the index is in bounds.
        *slot = CROCKFORD[(v & 31) as usize];
        v >>= 5;
    }
    // Every byte comes from the ASCII alphabet above, so this cannot fail; fall back to "" to
    // stay panic-free regardless.
    std::str::from_utf8(buf).unwrap_or("")
}

fn decode_crockford_char(c: u8) -> Option<u8> {
    // Crockford base32 decoding: case-insensitive, I/L → 1, O → 0, U excluded.
    let v = match c.to_ascii_uppercase() {
        b @ b'0'..=b'9' => b - b'0',
        b'O' => 0,
        b'I' | b'L' => 1,
        b @ b'A'..=b'H' => b - b'A' + 10,
        b'J' => 18,
        b'K' => 19,
        b'M' => 20,
        b'N' => 21,
        b'P' => 22,
        b'Q' => 23,
        b'R' => 24,
        b'S' => 25,
        b'T' => 26,
        b'V' => 27,
        b'W' => 28,
        b'X' => 29,
        b'Y' => 30,
        b'Z' => 31,
        _ => return None,
    };
    Some(v)
}

/// Error returned when parsing an [`Id`] from text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdParseError {
    /// The string is not exactly 26 characters long.
    #[error("invalid ULID length {0} (expected 26)")]
    Length(usize),
    /// A character outside the Crockford base32 alphabet was found.
    #[error("invalid ULID character {ch:?} at position {pos}")]
    Char {
        /// Offending character.
        ch: char,
        /// Byte position.
        pos: usize,
    },
    /// The value does not fit in 128 bits (first character > '7').
    #[error("ULID value overflows 128 bits")]
    Overflow,
}

/// Parses a canonical ULID string (case-insensitive Crockford base32).
pub fn parse_ulid(s: &str) -> Result<Ulid, IdParseError> {
    let bytes = s.as_bytes();
    if bytes.len() != ULID_LEN {
        return Err(IdParseError::Length(s.chars().count()));
    }
    let mut v: u128 = 0;
    for (pos, &b) in bytes.iter().enumerate() {
        let d = decode_crockford_char(b).ok_or(IdParseError::Char { ch: b as char, pos })?;
        if pos == 0 && d > 7 {
            return Err(IdParseError::Overflow);
        }
        v = (v << 5) | u128::from(d);
    }
    Ok(Ulid(v))
}

impl<T> Copy for Id<T> {}
impl<T> Clone for Id<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> PartialEq for Id<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}
impl<T> Eq for Id<T> {}
impl<T> PartialOrd for Id<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Id<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.raw.cmp(&other.raw)
    }
}
impl<T> Hash for Id<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.0.hash(state);
    }
}

impl<T> fmt::Display for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; ULID_LEN];
        f.write_str(self.encode_to(&mut buf))
    }
}

impl<T> fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; ULID_LEN];
        write!(f, "Id({})", self.encode_to(&mut buf))
    }
}

impl<T> FromStr for Id<T> {
    type Err = IdParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_ulid(s).map(Self::from_ulid)
    }
}

impl<T> From<Ulid> for Id<T> {
    fn from(raw: Ulid) -> Self {
        Self::from_ulid(raw)
    }
}

impl<T> Serialize for Id<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; ULID_LEN];
        s.serialize_str(self.encode_to(&mut buf))
    }
}

impl<'de, T> Deserialize<'de> for Id<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<fn() -> T>);
        impl<T> Visitor<'_> for V<T> {
            type Value = Id<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a 26-character ULID string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }
        d.deserialize_str(V(PhantomData))
    }
}

/// Id kinds: uninhabited marker types used as the `T` of [`Id<T>`].
///
/// The markers live here (not next to the entity structs) so that `lux-core` stays at the
/// bottom of the dependency graph while every crate can name every id type.
pub mod kind {
    macro_rules! kinds {
        ($($(#[$m:meta])* $name:ident),* $(,)?) => {
            $( $(#[$m])* #[derive(Debug)] pub enum $name {} )*
        };
    }
    kinds! {
        /// A project (`project.json` id).
        Project,
        /// A prop (03 §4.1).
        Prop,
        /// A DMX fixture (03 §11).
        Fixture,
        /// A controller / output device (03 §12). `OutputId ≡ ControllerId` for pixel outputs (SC-03-5).
        Controller,
        /// A node graph document (02 §4.1).
        Graph,
        /// A node inside a graph (02 §4.1).
        Node,
        /// An edge inside a graph (02 §4.1).
        Edge,
        /// A graph-level preset (02 §16).
        Preset,
        /// A mixer track (05 §3.1).
        Track,
        /// A clip (05 §3.3).
        Clip,
        /// A return bus (05 §3.2).
        Bus,
        /// A scene (05 §3.4).
        Scene,
        /// An insert effect slot (05 §3.1, stable insert addressing SC-05-1).
        Insert,
        /// A macro (05 §12).
        Macro,
        /// A modulator (05 §12).
        Modulator,
        /// A MIDI/OSC/HID mapping (05 §13).
        Mapping,
        /// A content-addressed asset handle (06 §16.7).
        Asset,
        /// A canvas (03 §10).
        Canvas,
        /// A prop/fixture group (03 §7.1).
        Group,
        /// A video surface (03 §13).
        Surface,
        /// A saved selection (03 §7.4).
        Selection,
        /// A colour profile (04 §3).
        ColorProfile,
        /// An assembly (03 §4.2).
        Assembly,
    }
}

/// Project id.
pub type ProjectId = Id<kind::Project>;
/// Prop id.
pub type PropId = Id<kind::Prop>;
/// Fixture id.
pub type FixtureId = Id<kind::Fixture>;
/// Controller id (also the `OutputId` of pixel/DMX outputs).
pub type ControllerId = Id<kind::Controller>;
/// Graph id.
pub type GraphId = Id<kind::Graph>;
/// Node id.
pub type NodeId = Id<kind::Node>;
/// Edge id.
pub type EdgeId = Id<kind::Edge>;
/// Preset id.
pub type PresetId = Id<kind::Preset>;
/// Track id.
pub type TrackId = Id<kind::Track>;
/// Clip id.
pub type ClipId = Id<kind::Clip>;
/// Bus id.
pub type BusId = Id<kind::Bus>;
/// Scene id.
pub type SceneId = Id<kind::Scene>;
/// Insert id.
pub type InsertId = Id<kind::Insert>;
/// Macro id.
pub type MacroId = Id<kind::Macro>;
/// Modulator id.
pub type ModulatorId = Id<kind::Modulator>;
/// Mapping id.
pub type MappingId = Id<kind::Mapping>;
/// Asset id.
pub type AssetId = Id<kind::Asset>;
/// Canvas id.
pub type CanvasId = Id<kind::Canvas>;
/// Group id.
pub type GroupId = Id<kind::Group>;
/// Surface id.
pub type SurfaceId = Id<kind::Surface>;
/// Saved selection id.
pub type SelectionId = Id<kind::Selection>;
/// Colour profile id.
pub type ColorProfileId = Id<kind::ColorProfile>;
/// Assembly id.
pub type AssemblyId = Id<kind::Assembly>;

/// Source of the 48-bit millisecond timestamp component used by [`IdGen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeSource {
    /// Wall clock (`SystemTime`), the normal ULID behaviour.
    Wall,
    /// A fixed timestamp (deterministic generation for tests and golden files).
    Fixed(u64),
}

/// Monotonic ULID generator.
///
/// * IDs generated by one `IdGen` are strictly increasing, even within the same millisecond
///   (the 80-bit random part is incremented), so creation order equals sort order and new
///   entities append at the end of [`IdMap`]s (06 §16.6 C-2).
/// * [`IdGen::new`] seeds from the OS RNG and uses the wall clock: safe for cross-process
///   uniqueness. [`IdGen::deterministic`] produces a reproducible sequence for tests.
///
/// Not thread-safe by design (`&mut self`): the Control thread owns one generator.
#[derive(Debug, Clone)]
pub struct IdGen {
    time: TimeSource,
    last_ms: u64,
    last_rand: u128,
    rng: SplitMix64,
}

const RAND_BITS: u32 = 80;
const RAND_MASK: u128 = (1u128 << RAND_BITS) - 1;
const TS_MAX: u64 = (1u64 << 48) - 1;

impl IdGen {
    /// Generator using the wall clock and an OS-seeded random stream.
    ///
    /// If the OS RNG is unavailable, falls back to a seed derived from the current time and
    /// process id (still unique per process in practice) instead of failing.
    #[must_use]
    pub fn new() -> Self {
        let seed = getrandom::u64().unwrap_or_else(|_| {
            let t = wall_ms();
            t.rotate_left(17) ^ u64::from(std::process::id()).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        });
        Self {
            time: TimeSource::Wall,
            last_ms: 0,
            last_rand: 0,
            rng: SplitMix64(seed),
        }
    }

    /// Fully deterministic generator: fixed timestamp `ms` and a seeded random stream.
    /// Two generators with the same arguments produce identical sequences.
    #[must_use]
    pub fn deterministic(seed: u64, ms: u64) -> Self {
        Self {
            time: TimeSource::Fixed(ms.min(TS_MAX)),
            last_ms: 0,
            last_rand: 0,
            rng: SplitMix64(seed),
        }
    }

    /// Generates the next raw ULID.
    pub fn next_ulid(&mut self) -> Ulid {
        let now = match self.time {
            TimeSource::Wall => wall_ms().min(TS_MAX),
            TimeSource::Fixed(ms) => ms,
        };
        if now > self.last_ms || (self.last_ms == 0 && self.last_rand == 0) {
            self.last_ms = now;
            self.last_rand = self.random80();
        } else {
            // Same (or earlier: clock stepped back) millisecond: keep the previous timestamp and
            // increment the random part to preserve strict monotonicity.
            if self.last_rand == RAND_MASK {
                // Random part exhausted: advance the timestamp by 1 ms (borrowing from the
                // future, as permitted by the ULID monotonicity spec) and start fresh.
                self.last_ms = (self.last_ms + 1).min(TS_MAX);
                self.last_rand = self.random80() >> 1;
            } else {
                self.last_rand += 1;
            }
        }
        Ulid((u128::from(self.last_ms) << RAND_BITS) | self.last_rand)
    }

    /// Generates the next typed id.
    #[allow(clippy::should_implement_trait)] // not an iterator: never ends, typed per call
    pub fn next<T>(&mut self) -> Id<T> {
        Id::from_ulid(self.next_ulid())
    }

    fn random80(&mut self) -> u128 {
        let hi = u128::from(self.rng.next_u64() & 0xFFFF);
        let lo = u128::from(self.rng.next_u64());
        (hi << 64) | lo
    }
}

impl Default for IdGen {
    fn default() -> Self {
        Self::new()
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// SplitMix64: tiny, fast, statistically solid PRNG used only to fill ULID random bits.
#[derive(Debug, Clone)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_encoding_matches_ulid_spec() {
        // Max value per the ULID spec.
        let max: PropId = Id::from_u128(u128::MAX);
        assert_eq!(max.to_string(), "7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
        let zero: PropId = Id::from_u128(0);
        assert_eq!(zero.to_string(), "00000000000000000000000000");
        // Cross-check against the reference implementation in the `ulid` crate.
        let raw = Ulid(0x0191_2345_6789_ABCD_EF01_2345_6789_ABCD);
        let id: PropId = raw.into();
        assert_eq!(id.to_string(), raw.to_string());
    }

    #[test]
    fn parse_is_case_insensitive_and_maps_confusables() {
        let a: TrackId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let b: TrackId = "01arz3ndektsv4rrffq69g5fav".parse().unwrap();
        assert_eq!(a, b);
        let c: TrackId = "0IARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap(); // I → 1
        assert_eq!(a, c);
    }

    #[test]
    fn parse_errors() {
        assert_eq!("".parse::<PropId>(), Err(IdParseError::Length(0)));
        assert!(matches!(
            "01ARZ3NDEKTSV4RRFFQ69G5FAU".parse::<PropId>(),
            Err(IdParseError::Char { ch: 'U', pos: 25 })
        ));
        assert_eq!(
            "8ZZZZZZZZZZZZZZZZZZZZZZZZZ".parse::<PropId>(),
            Err(IdParseError::Overflow)
        );
    }

    #[test]
    fn serde_round_trip_as_string() {
        let mut g = IdGen::deterministic(1, 1_700_000_000_000);
        let id: GraphId = g.next();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
        let back: GraphId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
        assert!(serde_json::from_str::<GraphId>("42").is_err());
    }

    #[test]
    fn deterministic_generators_agree_and_are_monotonic() {
        let mut a = IdGen::deterministic(99, 1234);
        let mut b = IdGen::deterministic(99, 1234);
        let mut prev: Option<PropId> = None;
        for _ in 0..10_000 {
            let x: PropId = a.next();
            let y: PropId = b.next();
            assert_eq!(x, y);
            assert_eq!(x.timestamp_ms(), 1234);
            if let Some(p) = prev {
                assert!(p < x);
            }
            prev = Some(x);
        }
    }

    #[test]
    fn random_exhaustion_bumps_timestamp() {
        let mut g = IdGen::deterministic(0, 10);
        let _: PropId = g.next();
        g.last_rand = RAND_MASK;
        let before =
            Id::<kind::Prop>::from_ulid(Ulid((u128::from(g.last_ms) << RAND_BITS) | g.last_rand));
        let after: PropId = g.next();
        assert!(after > before);
        assert_eq!(after.timestamp_ms(), 11);
    }

    #[test]
    fn wall_clock_generator_is_monotonic() {
        let mut g = IdGen::new();
        let mut prev: PropId = g.next();
        for _ in 0..1000 {
            let n: PropId = g.next();
            assert!(n > prev);
            prev = n;
        }
    }

    proptest! {
        #[test]
        fn text_round_trip(v in any::<u128>()) {
            let id: NodeId = Id::from_u128(v);
            let s = id.to_string();
            prop_assert_eq!(s.len(), 26);
            prop_assert_eq!(s.parse::<NodeId>().unwrap(), id);
            prop_assert_eq!(s.to_lowercase().parse::<NodeId>().unwrap(), id);
        }

        #[test]
        fn text_order_equals_numeric_order(a in any::<u128>(), b in any::<u128>()) {
            let (x, y): (NodeId, NodeId) = (Id::from_u128(a), Id::from_u128(b));
            prop_assert_eq!(x.cmp(&y), x.to_string().cmp(&y.to_string()));
        }
    }
}
