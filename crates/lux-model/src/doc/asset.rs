//! Asset references (06 §16.7): the Document part of content-addressed assets.
//!
//! The Document holds one [`AssetRef`] per registered asset (`Document::assets`, persisted in
//! `assets/index.json` as `luxgraph/assets@1`). The bytes live in the project's blob store
//! (`assets/blobs/sha256/<h[0..2]>/<h>.<ext>`), managed by `lux_persist::asset::AssetStore`.
//! Blobs are immutable: editing an asset creates a new blob and relinks the `AssetRef` (inverse
//! = old hash), so undo works and autosave snapshots never copy assets.
//!
//! Every persisted content hash is sha256 (SC-06-6, errata E17).
//!
//! Owner: persistence agent (M1a).

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use lux_core::id::AssetId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A sha256 digest. Serialized as 64 lowercase hex characters.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256(pub [u8; 32]);

/// Error parsing a [`Sha256`] from text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid sha256 hex digest {0:?} (expected 64 lowercase hex characters)")]
pub struct Sha256ParseError(pub String);

impl Sha256 {
    /// The digest bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase hex text (64 characters).
    #[must_use]
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(64);
        for b in self.0 {
            s.push(char::from(HEX[usize::from(b >> 4)]));
            s.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
        s
    }
}

impl fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256({})", self.to_hex())
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl FromStr for Sha256 {
    type Err = Sha256ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        fn nibble(c: u8) -> Option<u8> {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                _ => None,
            }
        }
        let bytes = s.as_bytes();
        if bytes.len() != 64 {
            return Err(Sha256ParseError(s.to_owned()));
        }
        let mut out = [0u8; 32];
        let (pairs, _) = bytes.as_chunks::<2>();
        for (i, &[h, l]) in pairs.iter().enumerate() {
            let (Some(hi), Some(lo)) = (nibble(h), nibble(l)) else {
                return Err(Sha256ParseError(s.to_owned()));
            };
            out[i] = (hi << 4) | lo;
        }
        Ok(Self(out))
    }
}

impl Serialize for Sha256 {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// What an asset contains (06 §16.7). Open set: unknown kinds from newer minors load as
/// [`AssetKind::Other`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AssetKind {
    /// Still image.
    Image,
    /// Video.
    Video,
    /// Audio.
    Audio,
    /// WGSL shader source.
    Shader,
    /// WASM module.
    Wasm,
    /// ISF shader.
    Isf,
    /// FSEQ sequence.
    Fseq,
    /// Point cloud (`.lxpts`).
    Points,
    /// Mesh.
    Mesh,
    /// GDTF fixture file.
    Gdtf,
    /// Colour LUT.
    Lut,
    /// Dense automation (`.lxauto`, 06 §16.8).
    AutoPoints,
    /// Font.
    Font,
    /// Anything else (including kinds added by newer minors).
    #[serde(other)]
    Other,
}

/// Where the bytes live (06 §16.7, §16.9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetStorage {
    /// Blob under `assets/blobs/` (the only storage in M1).
    Embedded,
    /// Large media referenced in place (M3).
    External {
        /// Path relative to the project's parent tree, or absolute.
        path_hint: String,
        /// Cheap identity for relinking.
        quick_id: QuickId,
    },
}

/// Cheap identity of an external asset: `sha256(first 16 MiB ‖ last 16 MiB ‖ size_le)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickId {
    /// File size in bytes.
    pub size: u64,
    /// Head/tail digest.
    pub head_tail_sha256: Sha256,
}

/// Provenance of an asset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetSource {
    /// Imported from a file.
    Import {
        /// Original path (informational).
        path_hint: String,
    },
    /// Installed from a library package.
    Library {
        /// Package name.
        pkg: String,
        /// Item name.
        item: String,
    },
    /// Generated by a feature (e.g. `"08:palette"`).
    Generated {
        /// Generator id.
        by: String,
    },
}

/// Kind-specific metadata (dimensions, duration, …). Unknown keys are preserved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetMeta {
    /// Pixel width (images, video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Pixel height (images, video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Duration in seconds (audio, video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    /// Sample rate in Hz (audio).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// Frame count (video, sequences).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u64>,
    /// Other metadata, sorted by key.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// One registered asset (06 §16.7). Field order is the canonical JSON order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetRef {
    /// ULID handle used by references (01 §5.1).
    pub id: AssetId,
    /// Content hash.
    pub sha256: Sha256,
    /// Content kind.
    pub kind: AssetKind,
    /// Original file name (display, export).
    pub name: String,
    /// Lowercase extension without the dot; used in the blob path.
    pub ext: String,
    /// Size in bytes.
    pub size: u64,
    /// MIME type, if known.
    #[serde(default)]
    pub mime: Option<String>,
    /// Where the bytes live.
    pub storage: AssetStorage,
    /// Kind-specific metadata.
    #[serde(default)]
    pub meta: AssetMeta,
    /// Provenance.
    #[serde(default)]
    pub source: Option<AssetSource>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_round_trip() {
        let mut b = [0u8; 32];
        for (i, x) in b.iter_mut().enumerate() {
            *x = u8::try_from(i * 7 % 256).unwrap_or(0);
        }
        let h = Sha256(b);
        let s = h.to_hex();
        assert_eq!(s.len(), 64);
        assert_eq!(s.parse::<Sha256>().unwrap(), h);
        let json = serde_json::to_string(&h).unwrap();
        assert_eq!(serde_json::from_str::<Sha256>(&json).unwrap(), h);
    }

    #[test]
    fn sha256_rejects_uppercase_and_short() {
        assert!("AB".repeat(32).parse::<Sha256>().is_err());
        assert!("ab".parse::<Sha256>().is_err());
    }

    #[test]
    fn unknown_kind_is_other() {
        let k: AssetKind = serde_json::from_str("\"Hologram\"").unwrap();
        assert_eq!(k, AssetKind::Other);
    }
}
