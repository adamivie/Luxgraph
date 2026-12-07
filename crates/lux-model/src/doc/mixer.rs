//! 05 mixer document (`performance/mixer.json`, schema `luxgraph/mixer@1`), M0 subset: content
//! tracks with one fixed clip graph each, channel strips and a master. Re-exported as
//! `lux_mixer::model`.
//!
//! **Owner:** mixer agent. Skeleton by Foundation.

use compact_str::CompactString;
use lux_core::id::{ClipId, GraphId, IdMap, TrackId};
use serde::{Deserialize, Serialize};

use super::graph::BlendMode;
use crate::schema::SchemaTag;

/// The mixer part of the Document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixerDoc {
    /// `"luxgraph/mixer@1.0.0"`.
    pub schema: SchemaTag,
    /// Tracks.
    #[serde(default)]
    pub tracks: IdMap<TrackId, Track>,
    /// Layer order (see `Master.layer_order`).
    #[serde(default)]
    pub track_order: imbl::Vector<TrackId>,
    /// Master.
    #[serde(default)]
    pub master: Master,
}

impl Default for MixerDoc {
    fn default() -> Self {
        Self {
            schema: SchemaTag::new("luxgraph/mixer", 1, 0, 0),
            tracks: IdMap::new(),
            track_order: imbl::Vector::new(),
            master: Master::default(),
        }
    }
}

/// Kind of track (M0: content only).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TrackKind {
    /// Content track.
    #[default]
    Content,
}

/// M0 stand-in for the clip slot grid: one clip playing from load, whose content is `graph`.
/// The graph instance owner is `GraphOwner::Clip { track, clip, voice: 0 }` (05 §21 M0).
/// Replaced by `slots`/`clips` in M1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedClip {
    /// Clip identity (stable instance key and param paths).
    pub clip: ClipId,
    /// Content graph.
    pub graph: GraphId,
}

/// A track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Id.
    pub id: TrackId,
    /// Name.
    #[serde(default)]
    pub name: CompactString,
    /// UI colour.
    #[serde(default)]
    pub color: [u8; 3],
    /// Kind.
    #[serde(default)]
    pub kind: TrackKind,
    /// Channel strip.
    #[serde(default)]
    pub mixer: ChannelStrip,
    /// M0 fixed clip.
    #[serde(default)]
    pub fixed_clip: Option<FixedClip>,
}

/// Channel strip (05 §3.1). Live paths `/tracks/{t}/mixer/{opacity,intensity,blend,mute}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelStrip {
    /// `[0,1]`, default 1.
    #[serde(default = "one")]
    pub opacity: f32,
    /// `[0,4]`, default 1 (>1 = HDR boost).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Blend into the parent, default Add.
    #[serde(default)]
    pub blend: BlendMode,
    /// Mute.
    #[serde(default)]
    pub mute: bool,
    /// Solo (M1).
    #[serde(default)]
    pub solo: bool,
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            intensity: 1.0,
            blend: BlendMode::Add,
            mute: false,
            solo: false,
        }
    }
}

/// Stacking order of tracks.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerOrder {
    /// `track_order[0]` is composited first (bottom).
    #[default]
    FirstIsBottom,
    /// `track_order[0]` is on top.
    FirstIsTop,
}

/// Master (05 §3.2, M0: linear grand master only).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Master {
    /// Grand master `[0,1]` (`/master/intensity`).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Layer order.
    #[serde(default)]
    pub layer_order: LayerOrder,
}

impl Default for Master {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            layer_order: LayerOrder::FirstIsBottom,
        }
    }
}

fn one() -> f32 {
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_mixer_json() {
        let m: MixerDoc = serde_json::from_str(r#"{"schema":"luxgraph/mixer@1.0.0"}"#).unwrap();
        assert_eq!(m.master.intensity, 1.0);
        let s: ChannelStrip = serde_json::from_str("{}").unwrap();
        assert_eq!(s.blend, BlendMode::Add);
    }
}
