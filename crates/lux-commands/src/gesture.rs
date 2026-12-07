//! Edit-mode gestures (01 §5.5, §6.6): `gesture.begin` → `live.set`×N → `gesture.end`.
//!
//! Control records the doc value of each path at begin; `gesture.end {commit: true}` becomes
//! one `Set` per path (inverse = begin value) in one undo entry, followed by `ReleaseLive`.
//! `commit: false` (or a disconnect after a 2 s grace) only releases the live overrides.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lux_model::{Document, ParamPath};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::{Command, SetProperty};
use crate::envelope::{ClientId, GestureId};
use crate::handler::CmdError;

/// `gesture.begin` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GestureBegin {
    /// Gesture id.
    pub gesture: GestureId,
    /// Paths the gesture will drive.
    pub paths: Vec<ParamPath>,
}

/// `gesture.begin` result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GestureBeginResult {
    /// Per path: `true` if this client now owns it.
    pub owned: Vec<bool>,
    /// Clients whose gestures on the same paths were preempted.
    pub preempted: Vec<ClientId>,
}

/// `gesture.end` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GestureEnd {
    /// Gesture id.
    pub gesture: GestureId,
    /// Commit to the document?
    pub commit: bool,
    /// Final values (the client's last `live.set`), avoiding readback races.
    #[serde(default, rename = "final")]
    pub final_values: HashMap<ParamPath, Value>,
}

/// What Control must do when a gesture ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GestureFinish {
    /// Commands to apply as one envelope (`group: Gesture(id)`); empty for `commit: false`.
    pub commands: Vec<Command>,
    /// Paths whose live overrides must be released afterwards.
    pub release: Vec<ParamPath>,
}

#[derive(Clone, Debug)]
struct OpenGesture {
    client: ClientId,
    begin_values: Vec<(ParamPath, Value)>,
    disconnected_at: Option<Instant>,
}

/// Open gestures and path ownership.
#[derive(Debug, Default)]
pub struct GestureTable {
    open: HashMap<(ClientId, GestureId), OpenGesture>,
    owner: HashMap<ParamPath, (ClientId, GestureId)>,
    disconnect_grace: Duration,
}

impl GestureTable {
    /// Empty table (spec disconnect grace: 2 s).
    #[must_use]
    pub fn new(disconnect_grace: Duration) -> Self {
        Self {
            open: HashMap::new(),
            owner: HashMap::new(),
            disconnect_grace,
        }
    }

    /// Begin: record doc values of `paths` and take ownership (latest gesture wins).
    ///
    /// # Errors
    /// [`CmdError::NotLive`] if a path is not a live-capable doc param.
    pub fn begin(
        &mut self,
        client: ClientId,
        req: GestureBegin,
        doc: &Document,
    ) -> Result<GestureBeginResult, CmdError> {
        let _ = (client, req, doc, &mut self.open, &mut self.owner);
        unimplemented!("owner: commands agent")
    }

    /// End a gesture.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`].
    pub fn end(&mut self, client: ClientId, req: GestureEnd) -> Result<GestureFinish, CmdError> {
        let _ = (client, req);
        let _: Option<SetProperty> = None;
        unimplemented!("owner: commands agent")
    }

    /// Mark a client's gestures disconnected.
    pub fn on_disconnect(&mut self, client: ClientId, now: Instant) {
        for (k, g) in &mut self.open {
            if k.0 == client {
                g.disconnected_at.get_or_insert(now);
            }
        }
    }

    /// Gestures whose disconnect grace expired: finish them as `commit: false`.
    pub fn expire(&mut self, now: Instant) -> Vec<GestureFinish> {
        let _ = (now, self.disconnect_grace);
        unimplemented!("owner: commands agent")
    }

    /// `true` if `path` is currently owned by a gesture of another client.
    #[must_use]
    pub fn owned_by_other(&self, path: &ParamPath, client: ClientId) -> bool {
        self.owner.get(path).is_some_and(|(c, _)| *c != client)
            && self
                .open
                .values()
                .any(|g| g.client != client && !g.begin_values.is_empty())
    }
}
