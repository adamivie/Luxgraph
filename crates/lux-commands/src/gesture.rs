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
use crate::path::DocPath;
use crate::schema::{self, LiveToDoc};
use crate::view;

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
    /// Every path taken over from another client's gesture, with that client and gesture
    /// (`gesture.preempted` notifications, 01 §14.2). Not part of the wire result.
    #[serde(skip)]
    pub taken: Vec<Preempted>,
}

/// One path taken over from another client's gesture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preempted {
    /// The previous holder.
    pub client: ClientId,
    /// Its gesture.
    pub gesture: GestureId,
    /// The path.
    pub path: ParamPath,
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
struct Driven {
    live: ParamPath,
    doc: DocPath,
    conv: LiveToDoc,
    begin: Value,
}

#[derive(Clone, Debug)]
struct OpenGesture {
    paths: Vec<Driven>,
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

    /// Begin: record doc values of `paths` and take ownership (latest gesture wins). Beginning
    /// an already open gesture adds paths to it (begin values of known paths are kept).
    ///
    /// # Errors
    /// [`CmdError::NotLive`] if a path is not a live-capable doc param; nothing changes then.
    pub fn begin(
        &mut self,
        client: ClientId,
        req: GestureBegin,
        doc: &Document,
    ) -> Result<GestureBeginResult, CmdError> {
        let mut driven = Vec::with_capacity(req.paths.len());
        for p in &req.paths {
            let (dp, conv) =
                schema::doc_path_for_param(doc, p).ok_or_else(|| CmdError::NotLive(p.clone()))?;
            let begin = view::get(doc, &dp, None).map_err(|_| CmdError::NotLive(p.clone()))?;
            driven.push(Driven {
                live: p.clone(),
                doc: dp,
                conv,
                begin,
            });
        }
        let me = (client, req.gesture);
        let mut result = GestureBeginResult::default();
        for d in &driven {
            if let Some(prev) = self.owner.insert(d.live.clone(), me)
                && prev != me
            {
                if let Some(g) = self.open.get_mut(&prev) {
                    g.paths.retain(|x| x.live != d.live);
                }
                if prev.0 != client {
                    if !result.preempted.contains(&prev.0) {
                        result.preempted.push(prev.0);
                    }
                    result.taken.push(Preempted {
                        client: prev.0,
                        gesture: prev.1,
                        path: d.live.clone(),
                    });
                }
            }
            result.owned.push(true);
        }
        let g = self.open.entry(me).or_insert_with(|| OpenGesture {
            paths: Vec::new(),
            disconnected_at: None,
        });
        for d in driven {
            if !g.paths.iter().any(|x| x.live == d.live) {
                g.paths.push(d);
            }
        }
        Ok(result)
    }

    /// End a gesture: with `commit`, one [`Command::Set`] per still-owned path whose final
    /// value differs from its begin value; every still-owned path is released.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`] if `client` has no such open gesture.
    pub fn end(&mut self, client: ClientId, req: GestureEnd) -> Result<GestureFinish, CmdError> {
        let key = (client, req.gesture);
        let g = self.open.remove(&key).ok_or(CmdError::UnknownGroup)?;
        let mut finish = GestureFinish::default();
        for d in g.paths {
            if self.owner.get(&d.live) != Some(&key) {
                continue;
            }
            self.owner.remove(&d.live);
            if req.commit
                && let Some(v) = req
                    .final_values
                    .get(&d.live)
                    .and_then(|v| d.conv.convert(v))
                && v != d.begin
            {
                finish.commands.push(Command::Set(SetProperty {
                    path: d.doc,
                    value: v,
                    expect: None,
                }));
            }
            finish.release.push(d.live);
        }
        Ok(finish)
    }

    /// Ends a gesture without a document change and **without** releasing its live values
    /// (show lock, 01 §14.4: the values the operator set stay live). Ownership of its paths is
    /// released, so later `live.release` or other clients' gestures act on them normally.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`] if `client` has no such open gesture.
    pub fn abandon(&mut self, client: ClientId, gesture: GestureId) -> Result<(), CmdError> {
        let key = (client, gesture);
        let g = self.open.remove(&key).ok_or(CmdError::UnknownGroup)?;
        for d in g.paths {
            if self.owner.get(&d.live) == Some(&key) {
                self.owner.remove(&d.live);
            }
        }
        Ok(())
    }

    /// Ids of `client`'s open gestures.
    #[must_use]
    pub fn open_of(&self, client: ClientId) -> Vec<GestureId> {
        let mut v: Vec<GestureId> = self
            .open
            .keys()
            .filter(|k| k.0 == client)
            .map(|k| k.1)
            .collect();
        v.sort_unstable();
        v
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
    pub fn expire(&mut self, now: Instant) -> Vec<(ClientId, GestureId, GestureFinish)> {
        let mut due: Vec<(ClientId, GestureId)> = self
            .open
            .iter()
            .filter(|(_, g)| {
                g.disconnected_at
                    .is_some_and(|t| now.saturating_duration_since(t) >= self.disconnect_grace)
            })
            .map(|(k, _)| *k)
            .collect();
        due.sort_unstable();
        due.into_iter()
            .filter_map(|(client, gesture)| {
                let end = GestureEnd {
                    gesture,
                    commit: false,
                    final_values: HashMap::new(),
                };
                self.end(client, end).ok().map(|f| (client, gesture, f))
            })
            .collect()
    }

    /// `true` if `path` is currently owned by a gesture of another client.
    #[must_use]
    pub fn owned_by_other(&self, path: &ParamPath, client: ClientId) -> bool {
        self.owner.get(path).is_some_and(|(c, _)| *c != client)
    }
}
