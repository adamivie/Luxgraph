//! Parameter paths (01 §5.2, spine §7).
//!
//! M0 keeps paths in their canonical text form (`/tracks/01J…/mixer/opacity`); the segmented
//! `DocPath` of 01 §5.2 arrives with the command layer in M1 and will parse from / render to
//! the same text.

use std::fmt;
use std::str::FromStr;

use compact_str::CompactString;
use lux_core::id::{ClipId, ControllerId, NodeId, TrackId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Address of a modulatable / mappable parameter, canonical text form.
///
/// Grammar: one or more `/`-prefixed segments of `[A-Za-z0-9_]+` (keys are lowercase
/// `[a-z0-9_]+`, ids are 26-char Crockford ULIDs, indices are decimal).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamPath(CompactString);

/// Invalid path text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid parameter path {0:?}")]
pub struct PathError(pub String);

impl ParamPath {
    /// Parses and validates `s`.
    ///
    /// # Errors
    /// [`PathError`] if `s` does not match the grammar.
    pub fn new(s: &str) -> Result<Self, PathError> {
        let ok = s.starts_with('/')
            && s[1..].split('/').all(|seg| {
                !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            });
        if ok {
            Ok(Self(CompactString::from(s)))
        } else {
            Err(PathError(s.to_owned()))
        }
    }

    /// The text form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Segments (without the leading `/`).
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0[1..].split('/')
    }

    /// Appends one segment (must be a valid segment).
    ///
    /// # Errors
    /// [`PathError`] if `seg` is not a valid segment.
    pub fn join(&self, seg: &str) -> Result<Self, PathError> {
        Self::new(&format!("{}/{}", self.0, seg))
    }

    fn from_trusted(s: String) -> Self {
        Self(CompactString::from(s))
    }

    /// `/master/intensity` (05).
    #[must_use]
    pub fn master_intensity() -> Self {
        Self::from_trusted("/master/intensity".to_owned())
    }

    /// `/tracks/{track}/mixer/{field}` with `field` ∈ `opacity|intensity|blend|mute` (05).
    #[must_use]
    pub fn track_mixer(track: TrackId, field: MixerField) -> Self {
        Self::from_trusted(format!("/tracks/{track}/mixer/{}", field.key()))
    }

    /// `/tracks/{track}/clips/{clip}/graph/nodes/{node}/params/{param}` (02 §4.4).
    ///
    /// # Errors
    /// [`PathError`] if `param` is not a valid key.
    pub fn clip_node_param(
        track: TrackId,
        clip: ClipId,
        node: NodeId,
        param: &str,
    ) -> Result<Self, PathError> {
        Self::new(&format!(
            "/tracks/{track}/clips/{clip}/graph/nodes/{node}/params/{param}"
        ))
    }

    /// `/outputs/{controller}/brightness` (04 §3).
    #[must_use]
    pub fn output_brightness(controller: ControllerId) -> Self {
        Self::from_trusted(format!("/outputs/{controller}/brightness"))
    }

    /// `/outputs/{controller}/white_amount` (04 §6 stage 5, M1 item 04-7): live extraction
    /// amount of the controller's default colour profile.
    #[must_use]
    pub fn output_white_amount(controller: ControllerId) -> Self {
        Self::from_trusted(format!("/outputs/{controller}/white_amount"))
    }

    /// `/outputs/{controller}/ports/{port_index}/brightness` (04 §3, errata E4).
    #[must_use]
    pub fn port_brightness(controller: ControllerId, port_index: u16) -> Self {
        Self::from_trusted(format!(
            "/outputs/{controller}/ports/{port_index}/brightness"
        ))
    }
}

/// Live fields of a mixer channel strip in M0.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MixerField {
    /// `opacity`.
    Opacity,
    /// `intensity`.
    Intensity,
    /// `blend` (enum index into `BlendMode`).
    Blend,
    /// `mute`.
    Mute,
}

impl MixerField {
    /// Path key.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Opacity => "opacity",
            Self::Intensity => "intensity",
            Self::Blend => "blend",
            Self::Mute => "mute",
        }
    }
}

impl fmt::Display for ParamPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ParamPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ParamPath({})", self.0)
    }
}

impl FromStr for ParamPath {
    type Err = PathError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for ParamPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ParamPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = CompactString::deserialize(d)?;
        Self::new(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;

    use super::*;

    #[test]
    fn validation() {
        assert!(ParamPath::new("/master/intensity").is_ok());
        for bad in ["", "/", "master", "/a//b", "/a/b/", "/a-b", "/a b"] {
            assert!(ParamPath::new(bad).is_err(), "{bad}");
        }
        let t: TrackId = Id::from_u128(1);
        let p = ParamPath::track_mixer(t, MixerField::Opacity);
        assert_eq!(
            p.segments().collect::<Vec<_>>(),
            ["tracks", &t.to_string(), "mixer", "opacity"]
        );
        assert_eq!(ParamPath::new(p.as_str()).unwrap(), p);
        assert_eq!(
            ParamPath::master_intensity().join("x").unwrap().as_str(),
            "/master/intensity/x"
        );
    }
}
