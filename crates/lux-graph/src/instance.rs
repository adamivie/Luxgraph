//! Graph instance identity (02 §4.2, errata E9).

use lux_core::id::{ClipId, GraphId, InsertId, ModulatorId, TrackId};
use serde::{Deserialize, Serialize};

/// Owner of a graph instance; instances never share runtime state. 02 is the single owner of
/// this enum.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum GraphOwner {
    /// Clip content; `voice` 0 = shared instance, 1 = overlap instance. M0 tracks use
    /// `Clip { track, clip: fixed_clip.clip, voice: 0 }`.
    Clip {
        /// Track.
        track: TrackId,
        /// Clip.
        clip: ClipId,
        /// Voice.
        voice: u8,
    },
    /// Clip/scene transition (M2).
    Transition {
        /// Track.
        track: TrackId,
    },
    /// Insert effect (M1). (`InsertOwner` arrives with buses; M0 keeps the insert id only.)
    Insert {
        /// Insert.
        insert: InsertId,
    },
    /// Control graph used by a modulator (M2).
    Modulator {
        /// Modulator.
        id: ModulatorId,
    },
    /// Editor preview of a graph that nothing else plays (`node_tap`, 01 §10.8, 07 R14):
    /// created by the engine for an API session while it has preview taps open on `graph`,
    /// never mixed, released when the session's last tap on the graph closes. The graph is
    /// part of the identity so one session can preview several graphs without their state
    /// keys colliding (M1d-interfaces, Completion: tap).
    Preview {
        /// API session (connection) that opened the taps.
        session: u64,
        /// Previewed graph.
        graph: GraphId,
    },
}

impl GraphOwner {
    /// Stable instance id: FNV-1a over a tagged little-endian encoding of the owner.
    #[must_use]
    pub fn instance_id(&self) -> GraphInstanceId {
        let mut h = Fnv::new();
        match *self {
            Self::Clip { track, clip, voice } => {
                h.byte(1);
                h.u128(track.to_u128());
                h.u128(clip.to_u128());
                h.byte(voice);
            }
            Self::Transition { track } => {
                h.byte(2);
                h.u128(track.to_u128());
            }
            Self::Insert { insert } => {
                h.byte(3);
                h.u128(insert.to_u128());
            }
            Self::Modulator { id } => {
                h.byte(4);
                h.u128(id.to_u128());
            }
            Self::Preview { session, graph } => {
                h.byte(5);
                h.u128(u128::from(session));
                h.u128(graph.to_u128());
            }
        }
        GraphInstanceId(h.0)
    }
}

/// `hash(GraphOwner)`; the `instance` field of `StateKey` (01 §7.6). Stable across renames and
/// recompiles.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GraphInstanceId(pub u64);

struct Fnv(u64);

impl Fnv {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn byte(&mut self, b: u8) {
        self.0 ^= u64::from(b);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn u128(&mut self, v: u128) {
        for b in v.to_le_bytes() {
            self.byte(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;

    use super::*;

    #[test]
    fn preview_identity_depends_on_session_and_graph() {
        let (g, h) = (Id::from_u128(7), Id::from_u128(8));
        let a = GraphOwner::Preview {
            session: 1,
            graph: g,
        };
        assert_eq!(a.instance_id(), a.instance_id());
        assert_ne!(
            a.instance_id(),
            GraphOwner::Preview {
                session: 2,
                graph: g
            }
            .instance_id()
        );
        assert_ne!(
            a.instance_id(),
            GraphOwner::Preview {
                session: 1,
                graph: h
            }
            .instance_id()
        );
        // Tag 5 never collides with the encodings of tags 1-4 of the same ids.
        assert_ne!(
            a.instance_id(),
            GraphOwner::Modulator {
                id: Id::from_u128(7)
            }
            .instance_id()
        );
    }

    #[test]
    fn voice_changes_identity() {
        let (t, c) = (Id::from_u128(1), Id::from_u128(2));
        let a = GraphOwner::Clip {
            track: t,
            clip: c,
            voice: 0,
        }
        .instance_id();
        let b = GraphOwner::Clip {
            track: t,
            clip: c,
            voice: 1,
        }
        .instance_id();
        assert_ne!(a, b);
        assert_eq!(
            a,
            GraphOwner::Clip {
                track: t,
                clip: c,
                voice: 0
            }
            .instance_id()
        );
    }
}
