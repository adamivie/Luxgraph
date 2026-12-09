//! `node_tap` preview streams end to end (01-10; 01 §10.8, 02 §8.9, 07 R14).
//!
//! | Thread | Part | Here |
//! |---|---|---|
//! | Control | `stream.open {kind: "node_tap"}` validates the target, allocates one of the [`NODE_SLOTS`] preview slots and a generation, and hands the open set to the compile scheduler (debounced by [`TAP_DEBOUNCE`], 02 §8.9) | [`NodeTapRegistry`], [`NodeTapRequest`] |
//! | Compiler | every tapped output is materialized (fusion rule M1); the tap set is part of the per-graph cache key, so a tap change recompiles only the tapped graph's instances. A budgeted [`GraphOwner::Preview`] instance per `(session, graph)` is compiled next to the show's own instances (never mixed) | [`TapPlan`], [`NodeTapBinding`] in [`CompiledShow::node_taps`](crate::CompiledShow::node_taps) |
//! | Render | after the colour pass: for each binding with a subscriber, the tapped value of the instance evaluated this tick (the *primary*: the requested or first playing instance) is copied into the slot's preallocated preview frame; when the primary did not run on the CPU this tick (stopped clip, GPU kernels) the preview instance is evaluated instead. No allocation, no lock | [`fill_node_taps`] |
//! | Preview | the latest frame of the slot is rasterized into a `w × h` front-view thumbnail (sRGB8 RGBA) or sent as the scalar control value, and encoded as a kind-3 LXB1 frame at the stream's own rate | [`ThumbGeometry`], [`Thumbnailer`], [`encode_node_frame`] |
//!
//! Closing the stream frees its slot and recompiles (again only the tapped graph). Frames of a
//! reused slot are told apart by the generation, so a stream never shows the previous owner's
//! frames while the recompile is in flight.
//!
//! On the GPU backend a tapped instance runs on the CPU (`I01-GPU-FALLBACK`, its output
//! uploaded) so its tapped value exists on the CPU; a tapped *insert* effect keeps its GPU
//! kernels (its strip frame lives on the GPU) and its taps are served by the preview instance.

use std::sync::Arc;
use std::time::Duration;

use lux_api::LuxError;
use lux_api::proto::{NodeTapParams, NodeTapPreview};
use lux_api::stream::frame::{FrameMeta, split};
use lux_api::stream::image::{IMAGE_HEADER_LEN, ImageCodec, ImageHeader};
use lux_api::stream::pixels::linear_to_srgb8;
use lux_api::stream::{FrameFlags, Lxb1Error, MAX_CHUNK, StreamKind};
use lux_commands::ClientId;
use lux_core::Diagnostic;
use lux_core::id::{GraphId, NodeId};
use lux_core::time::{Epoch, FrameIndex, MonoNs};
use lux_graph::program::ValueRef;
use lux_graph::{FrameCtx, GraphOwner, GraphProgram, NodeRegistry};
use lux_model::Document;
use lux_render::{GraphRuntime, StateStore};
use lux_stage::PixelTable;

use crate::preview_bus::{NODE_SLOTS, PreviewFrame, PreviewInput, PreviewTap};
use crate::show::ProgramInstance;

/// Diagnostic codes of `node_tap` compiles.
pub mod codes {
    /// A tap names a node or port the compiled graph does not have, or a port whose value
    /// cannot be previewed (textures); its stream receives no frames until the graph changes.
    pub const NODE_TAP: &str = "W01-NODE-TAP";
}

/// Quiet time after the last tap change before the recompile starts (02 §8.9: tap churn while
/// hovering must not churn shader compiles).
pub const TAP_DEBOUNCE: Duration = Duration::from_millis(150);

/// Largest thumbnail edge accepted by `stream.open` (07 §8.6 uses 128 × 72 and 480 × 270).
pub const MAX_THUMB_EDGE: u16 = 2048;

/// Which graph instance a tap reads.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TapInstance {
    /// The first instance of the graph in mixer order while it runs, else the session's
    /// preview instance (07 §8.6 "which instance?").
    Auto,
    /// A specific instance (the focused clip or insert) while it runs, else the session's
    /// preview instance.
    Owner(GraphOwner),
    /// Every instance of the graph, without a preview slot or preview instance
    /// ([`crate::compile::ShowCompiler::set_taps`]: compile-only taps for tests and tools).
    Every,
}

/// One open `node_tap` as the compile sees it (Control → Compiler in the
/// [`CompileJob`](crate::compiler::CompileJob)).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeTapRequest {
    /// Preview slot (`PreviewTap::Node(slot)`), `< NODE_SLOTS`; compile-only taps use
    /// `u16::MAX`.
    pub slot: u16,
    /// Generation of the slot binding (a reused slot gets a new one).
    pub generation: u32,
    /// API session (connection) that opened the tap; names its preview instance.
    pub session: u64,
    /// Tapped graph.
    pub graph: GraphId,
    /// Tapped node: its runtime id in the expanded graph (the document id for a node of the
    /// document graph itself; [`lux_model::doc::subgraph::runtime_node_id`] inside inline
    /// subgraphs, M1c-C1 X1).
    pub node: NodeId,
    /// Inline host chain of the tapped node (empty: a node of the document graph).
    pub at: Box<[NodeId]>,
    /// The tapped node's document id inside its inline graph, when it differs from
    /// [`Self::node`] (`None` at the root).
    pub doc_node: Option<NodeId>,
    /// Output port key.
    pub port: Box<str>,
    /// Instance selection.
    pub instance: TapInstance,
}

impl NodeTapRequest {
    /// The document path of the tapped node (nested under its inline hosts).
    #[must_use]
    pub fn target(&self) -> String {
        tap_target(self.graph, &self.at, self.document_node())
    }

    /// The tapped node's id in its own (document or inline) graph.
    #[must_use]
    pub fn document_node(&self) -> NodeId {
        self.doc_node.unwrap_or(self.node)
    }
}

/// `/graphs/{g}/nodes/{h1}/subgraph/Inline/…/nodes/{node}`.
fn tap_target(graph: GraphId, at: &[NodeId], node: NodeId) -> String {
    let mut s = format!("/graphs/{graph}");
    for h in at {
        s.push_str(&format!("/nodes/{h}/subgraph/Inline"));
    }
    s.push_str(&format!("/nodes/{node}"));
    s
}

/// What a binding reads after evaluation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TapValue {
    /// A per-pixel frame (thumbnail).
    Frame,
    /// A control-rate value (`[f32; 4]`).
    Control,
}

/// A tap resolved against the compiled show (immutable, in `CompiledShow::node_taps`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeTapBinding {
    /// Preview slot.
    pub slot: u16,
    /// Generation (copied into every preview frame of the slot).
    pub generation: u32,
    /// Tapped node.
    pub node: NodeId,
    /// Output port key.
    pub port: Box<str>,
    /// Kind of value.
    pub value: TapValue,
    /// Instance index of the primary (requested / playing) instance, if it is in the show.
    pub primary: Option<u32>,
    /// Instance index of the preview instance evaluated when the primary did not run.
    pub preview: Option<u32>,
}

/// Mask bit of binding `i` (Render marks; at most 32 bindings, [`NODE_SLOTS`] ≤ 32).
#[must_use]
pub const fn binding_bit(i: usize) -> u32 {
    if i < 32 { 1 << i } else { 0 }
}

/// The bits of the bindings whose primary instance is `instance` (Render: called when the
/// mixer evaluates an instance; allocation-free).
#[must_use]
pub fn primary_marks(bindings: &[NodeTapBinding], instance: u32) -> u32 {
    bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| b.primary == Some(instance))
        .fold(0, |m, (i, _)| m | binding_bit(i))
}

// ---------------------------------------------------------------------------------------------
// Control: slot registry

/// The view a stream wants.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeTapView {
    /// A `w × h` front-view thumbnail (sRGB8 RGBA).
    Thumb {
        /// Width.
        w: u16,
        /// Height.
        h: u16,
    },
    /// The control value (`f32 × 4`).
    Scalar,
}

/// Parsed and syntactically checked `node_tap` params.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedTap {
    /// Graph.
    pub graph: GraphId,
    /// Inline host chain (outermost first) of the node (M1c-C1 X1); empty for a node of the
    /// document graph.
    pub at: Vec<NodeId>,
    /// Node (its id in its own graph).
    pub node: NodeId,
    /// Output port.
    pub port: Box<str>,
    /// Instance selection.
    pub instance: TapInstance,
    /// View.
    pub view: NodeTapView,
}

impl ParsedTap {
    /// Parses `node_tap` params (01 §10.8).
    ///
    /// # Errors
    /// `InvalidParams` for malformed ids, an empty port, an unknown `instance` shape, a
    /// preview string other than `"scalar"` or a thumbnail edge outside
    /// `1..=MAX_THUMB_EDGE`.
    pub fn parse(params: &serde_json::Value) -> Result<Self, LuxError> {
        let p: NodeTapParams =
            serde_json::from_value(params.clone()).map_err(LuxError::invalid_params)?;
        let graph = p
            .graph
            .parse::<GraphId>()
            .map_err(|_| LuxError::invalid_params(format!("bad graph id {:?}", p.graph)))?;
        let node = p
            .node
            .parse::<NodeId>()
            .map_err(|_| LuxError::invalid_params(format!("bad node id {:?}", p.node)))?;
        if p.port.is_empty() {
            return Err(LuxError::invalid_params("port must not be empty"));
        }
        let at =
            p.at.iter()
                .map(|h| {
                    h.parse::<NodeId>()
                        .map_err(|_| LuxError::invalid_params(format!("bad host id {h:?} in at")))
                })
                .collect::<Result<Vec<_>, _>>()?;
        let instance = match p.instance {
            None | Some(serde_json::Value::Null) => TapInstance::Auto,
            Some(v) => match serde_json::from_value::<GraphOwner>(v) {
                // A client-named preview instance is the session's own preview.
                Ok(GraphOwner::Preview { .. }) => TapInstance::Auto,
                Ok(owner) => TapInstance::Owner(owner),
                Err(e) => {
                    return Err(LuxError::invalid_params(format!(
                        "instance is not a GraphOwner: {e}"
                    )));
                }
            },
        };
        let view = match p.preview {
            NodeTapPreview::Thumb { thumb: [w, h] } => {
                let edge = 1..=MAX_THUMB_EDGE;
                if !edge.contains(&w) || !edge.contains(&h) {
                    return Err(LuxError::invalid_params(format!(
                        "thumb edges must be within 1..={MAX_THUMB_EDGE}"
                    )));
                }
                NodeTapView::Thumb { w, h }
            }
            NodeTapPreview::Scalar(s) if s == "scalar" => NodeTapView::Scalar,
            NodeTapPreview::Scalar(s) => {
                return Err(LuxError::invalid_params(format!(
                    "preview must be {{\"thumb\": [w, h]}} or \"scalar\", not {s:?}"
                )));
            }
        };
        Ok(Self {
            graph,
            at,
            node,
            port: p.port.into_boxed_str(),
            instance,
            view,
        })
    }

    /// The tapped node's id in the expanded graph the compiler builds.
    #[must_use]
    pub fn runtime_node(&self) -> NodeId {
        lux_model::doc::subgraph::runtime_node_id(&self.at, self.node)
    }

    /// Checks the target against the document and, with a `registry` that knows the node
    /// type, its declared outputs (other ports, e.g. of shader nodes, are checked by the
    /// compile, which reports `W01-NODE-TAP`).
    ///
    /// # Errors
    /// `NotFound` for an unknown graph, node or output port.
    pub fn validate(
        &self,
        doc: &Document,
        registry: Option<&NodeRegistry>,
    ) -> Result<(), LuxError> {
        let mut graph = doc
            .graphs
            .get(&self.graph)
            .map(AsRef::as_ref)
            .ok_or_else(|| LuxError::NotFound {
                what: "graph".to_owned(),
                id: self.graph.to_string(),
            })?;
        let names = crate::names::Names::new(doc);
        for host in &self.at {
            let node = graph.nodes.get(host).ok_or_else(|| LuxError::NotFound {
                what: format!("subgraph node in {}", names.graph_label(graph)),
                id: host.to_string(),
            })?;
            graph = node
                .subgraph
                .as_ref()
                .and_then(lux_model::doc::graph::SubgraphRef::inline)
                .ok_or_else(|| {
                    LuxError::invalid_params(format!(
                        "{} is not an inline subgraph",
                        names.node_label(node)
                    ))
                })?;
        }
        let node = graph
            .nodes
            .get(&self.node)
            .ok_or_else(|| LuxError::NotFound {
                what: if self.at.is_empty() {
                    "node".to_owned()
                } else {
                    format!("node inside {}", names.graph_label(graph))
                },
                id: self.node.to_string(),
            })?;
        if let Some(ty) = registry.and_then(|r| r.get(&node.ty)) {
            let outputs = &ty.descriptor().outputs;
            if !outputs.iter().any(|o| o.key == &*self.port) {
                return Err(LuxError::NotFound {
                    what: format!("output port of {}", names.node_label(node)),
                    id: self.port.to_string(),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct OpenTap {
    client: ClientId,
    stream_id: u16,
    request: NodeTapRequest,
}

/// Node taps one session may hold on one graph instance (07 §8.6, M1c-C1 X7): a session's
/// budget is its own, so two Studios never starve each other within the [`NODE_SLOTS`] pool.
pub const TAPS_PER_SESSION_INSTANCE: usize = 8;

/// Retry hint of a refused `node_tap` open.
const TAP_RETRY_MS: u32 = 1000;

/// Control-side registry of open `node_tap` streams: at most [`NODE_SLOTS`] at a time across
/// all sessions (each slot is one preallocated preview frame on Render, and each
/// `(session, graph)` costs one budgeted preview instance), and at most
/// [`TAPS_PER_SESSION_INSTANCE`] per session and graph instance.
#[derive(Debug, Default)]
pub struct NodeTapRegistry {
    open: Vec<OpenTap>,
    next_generation: u32,
}

impl NodeTapRegistry {
    /// Opens (or replaces) the tap of stream `(client, stream_id)`; returns its request.
    /// `name_of` gives a session's display name for the refusal message.
    ///
    /// # Errors
    /// `Busy` (with a message naming the resource) when the session already holds its
    /// budget on that graph instance, or when every preview slot is in use.
    pub fn open(
        &mut self,
        client: ClientId,
        stream_id: u16,
        tap: &ParsedTap,
        name_of: &dyn Fn(ClientId) -> String,
    ) -> Result<NodeTapRequest, LuxError> {
        let existing = self
            .open
            .iter()
            .position(|o| o.client == client && o.stream_id == stream_id);
        let same_instance = |o: &&OpenTap| {
            o.client == client
                && o.request.graph == tap.graph
                && o.request.instance == tap.instance
                && o.stream_id != stream_id
        };
        let held = self.open.iter().filter(same_instance).count();
        if held >= TAPS_PER_SESSION_INSTANCE {
            return Err(LuxError::busy_because(
                TAP_RETRY_MS,
                format!(
                    "every preview slot of this graph is in use by this session \
                     ({held} of {TAPS_PER_SESSION_INSTANCE}); close a thumbnail to free one"
                ),
            ));
        }
        let slot = match existing {
            Some(i) => self.open.swap_remove(i).request.slot,
            None => {
                match (0..NODE_SLOTS).find(|s| self.open.iter().all(|o| o.request.slot != *s)) {
                    Some(s) => s,
                    None => return Err(self.pool_full(name_of)),
                }
            }
        };
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let runtime = tap.runtime_node();
        let request = NodeTapRequest {
            slot,
            generation: self.next_generation,
            session: u64::from(client.0),
            graph: tap.graph,
            node: runtime,
            at: tap.at.clone().into_boxed_slice(),
            doc_node: (runtime != tap.node).then_some(tap.node),
            port: tap.port.clone(),
            instance: tap.instance,
        };
        self.open.push(OpenTap {
            client,
            stream_id,
            request: request.clone(),
        });
        self.open.sort_by_key(|o| o.request.slot);
        Ok(request)
    }

    /// The refusal when every slot is in use, naming who holds them.
    fn pool_full(&self, name_of: &dyn Fn(ClientId) -> String) -> LuxError {
        let mut holders: Vec<(ClientId, usize)> = Vec::new();
        for o in &self.open {
            match holders.iter_mut().find(|(c, _)| *c == o.client) {
                Some((_, n)) => *n += 1,
                None => holders.push((o.client, 1)),
            }
        }
        let who: Vec<String> = holders
            .iter()
            .map(|(c, n)| format!("{}: {n}", name_of(*c)))
            .collect();
        LuxError::busy_because(
            TAP_RETRY_MS,
            format!(
                "all {NODE_SLOTS} preview slots are in use ({})",
                who.join(", ")
            ),
        )
    }

    /// The open taps whose target is no longer in `doc` (graph, inline hosts or node removed),
    /// as `(client, stream_id, request)`.
    #[must_use]
    pub fn vanished(&self, doc: &Document) -> Vec<(ClientId, u16, NodeTapRequest)> {
        self.open
            .iter()
            .filter(|o| {
                let r = &o.request;
                let mut graph = match doc.graphs.get(&r.graph) {
                    Some(g) => g.as_ref(),
                    None => return true,
                };
                for h in &r.at {
                    match graph
                        .nodes
                        .get(h)
                        .and_then(|n| n.subgraph.as_ref())
                        .and_then(lux_model::doc::graph::SubgraphRef::inline)
                    {
                        Some(inner) => graph = inner,
                        None => return true,
                    }
                }
                !graph.nodes.contains_key(&r.document_node())
            })
            .map(|o| (o.client, o.stream_id, o.request.clone()))
            .collect()
    }

    /// Closes the tap of `(client, stream_id)`; `None` if it is not a node tap.
    pub fn close(&mut self, client: ClientId, stream_id: u16) -> Option<NodeTapRequest> {
        let i = self
            .open
            .iter()
            .position(|o| o.client == client && o.stream_id == stream_id)?;
        Some(self.open.remove(i).request)
    }

    /// Closes every tap of `client`; returns how many were open.
    pub fn close_client(&mut self, client: ClientId) -> usize {
        let before = self.open.len();
        self.open.retain(|o| o.client != client);
        before - self.open.len()
    }

    /// The open tap of `(client, stream_id)`.
    #[must_use]
    pub fn get(&self, client: ClientId, stream_id: u16) -> Option<&NodeTapRequest> {
        self.open
            .iter()
            .find(|o| o.client == client && o.stream_id == stream_id)
            .map(|o| &o.request)
    }

    /// Number of open taps.
    #[must_use]
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// No tap is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// The open set, in slot order (for the compile job).
    #[must_use]
    pub fn requests(&self) -> Arc<[NodeTapRequest]> {
        self.open.iter().map(|o| o.request.clone()).collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Compiler: instances and bindings

/// Per-compile resolution of the tap set against the show's instances.
#[derive(Debug)]
pub struct TapPlan<'a> {
    requests: &'a [NodeTapRequest],
    /// Per request: the primary owner, if the show has it.
    primary: Vec<Option<GraphOwner>>,
    /// Per request: its preview owner (`None` for compile-only taps).
    preview: Vec<Option<GraphOwner>>,
}

impl<'a> TapPlan<'a> {
    /// Resolves `requests` against the show's instances `(owner, graph)` in mixer order.
    #[must_use]
    pub fn new(
        requests: &'a [NodeTapRequest],
        instances: impl Iterator<Item = (GraphOwner, GraphId)> + Clone,
    ) -> Self {
        let mut primary = Vec::with_capacity(requests.len());
        let mut preview = Vec::with_capacity(requests.len());
        for r in requests {
            let mut of_graph = instances.clone().filter(|(_, g)| *g == r.graph);
            let (p, v) = match r.instance {
                TapInstance::Every => (None, None),
                TapInstance::Auto => (of_graph.next().map(|(o, _)| o), Some(preview_owner(r))),
                TapInstance::Owner(want) => (
                    of_graph.find(|(o, _)| *o == want).map(|(o, _)| o),
                    Some(preview_owner(r)),
                ),
            };
            primary.push(p);
            preview.push(v);
        }
        Self {
            requests,
            primary,
            preview,
        }
    }

    /// The preview instances the show needs, `(owner, graph, session)`, deduplicated, in
    /// request (slot) order.
    #[must_use]
    pub fn previews(&self) -> Vec<(GraphOwner, GraphId, u64)> {
        let mut out: Vec<(GraphOwner, GraphId, u64)> = Vec::new();
        for (r, p) in self.requests.iter().zip(&self.preview) {
            if let Some(owner) = *p
                && !out.iter().any(|(o, _, _)| *o == owner)
            {
                out.push((owner, r.graph, r.session));
            }
        }
        out
    }

    /// The `(node, port)` taps compiled into the instance `owner` of `graph` (sorted,
    /// deduplicated; part of its cache key).
    #[must_use]
    pub fn instance_taps(&self, owner: GraphOwner, graph: GraphId) -> Vec<(NodeId, String)> {
        let mut out: Vec<(NodeId, String)> = self
            .requests
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                r.graph == graph
                    && (r.instance == TapInstance::Every
                        || self.primary[*i] == Some(owner)
                        || self.preview[*i] == Some(owner))
            })
            .map(|(_, r)| (r.node, r.port.to_string()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The Render bindings of the slotted requests against the assembled show, plus a
    /// [`codes::NODE_TAP`] warning per tap whose value is not in the compiled program.
    #[must_use]
    pub fn bindings(
        &self,
        instances: &[ProgramInstance],
        programs: &[Arc<GraphProgram>],
        epoch: Epoch,
    ) -> (Arc<[NodeTapBinding]>, Vec<Diagnostic>) {
        let index_of = |owner: Option<GraphOwner>| -> Option<u32> {
            let owner = owner?;
            instances
                .iter()
                .position(|i| i.owner == owner)
                .and_then(|i| u32::try_from(i).ok())
        };
        let program_of = |index: Option<u32>| -> Option<&GraphProgram> {
            let inst = instances.get(index? as usize)?;
            programs.get(inst.program as usize).map(AsRef::as_ref)
        };
        let mut out: Vec<NodeTapBinding> = Vec::new();
        let mut diags = Vec::new();
        for (i, r) in self.requests.iter().enumerate() {
            if r.slot >= NODE_SLOTS || out.iter().any(|b| b.slot == r.slot) {
                continue;
            }
            // Each instance is resolved on its own program: Render copies the value from the
            // runtime of the instance it reads (`copy_tap`), so an instance whose program does
            // not hold the tap as the same kind of value is never a source (a copy from it
            // would be empty, and the stream would send nothing).
            let value_in = |index: Option<u32>| -> Option<TapValue> {
                match program_of(index)?.tap(r.node, &r.port)?.value {
                    ValueRef::Frame(_) => Some(TapValue::Frame),
                    ValueRef::Control(_) | ValueRef::ControlGray(_) => Some(TapValue::Control),
                    _ => None,
                }
            };
            let primary = index_of(self.primary[i]);
            let preview = index_of(self.preview[i]);
            let resolved = tap_sources(
                (primary, value_in(primary)),
                (preview, value_in(preview)),
            );
            let Some((value, primary, preview)) = resolved else {
                diags.push(
                    Diagnostic::warning(
                        codes::NODE_TAP,
                        format!(
                            "node_tap: port {:?} of {} is not a previewable value (in {})",
                            r.port,
                            r.target(),
                            format_args!("/graphs/{}", r.graph)
                        ),
                    )
                    .with_target(r.target())
                    .with_epoch(epoch),
                );
                continue;
            };
            out.push(NodeTapBinding {
                slot: r.slot,
                generation: r.generation,
                node: r.node,
                port: r.port.clone(),
                value,
                primary,
                preview,
            });
        }
        (out.into(), diags)
    }
}

/// The kind of a tap's value and the instances Render may copy it from, given what each
/// candidate's own program holds for the tap: the primary's kind wins, and an instance holding
/// none, or another kind, is not a source. `None`: neither holds a previewable value.
fn tap_sources(
    primary: (Option<u32>, Option<TapValue>),
    preview: (Option<u32>, Option<TapValue>),
) -> Option<(TapValue, Option<u32>, Option<u32>)> {
    let value = primary.1.or(preview.1)?;
    let source = |(index, v): (Option<u32>, Option<TapValue>)| index.filter(|_| v == Some(value));
    Some((value, source(primary), source(preview)))
}

/// The preview owner of a request.
#[must_use]
pub const fn preview_owner(r: &NodeTapRequest) -> GraphOwner {
    GraphOwner::Preview {
        session: r.session,
        graph: r.graph,
    }
}

/// Param prefix of a preview instance's live params.
#[must_use]
pub fn preview_prefix(session: u64, graph: GraphId) -> String {
    format!("/previews/{session}/graphs/{graph}")
}

/// The live path of `rest` (`nodes/{n}/params/{k}`) in the preview instance `owner`, for
/// mirroring value-only graph edits into preview instances.
#[must_use]
pub fn preview_param_path(owner: GraphOwner, rest: &str) -> Option<String> {
    match owner {
        GraphOwner::Preview { session, graph } => {
            Some(format!("{}/{rest}", preview_prefix(session, graph)))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Render: fill

/// Per-tick inputs of [`fill_node_taps`] (split borrows of the Render state).
pub struct TapTick<'a, 'f> {
    /// Preview bus.
    pub preview: &'a mut PreviewInput,
    /// Graph runtimes (index = instance).
    pub runtimes: &'a mut [GraphRuntime],
    /// Node state.
    pub store: &'a mut StateStore,
    /// Frame context.
    pub fx: &'a FrameCtx<'f>,
    /// Render pool.
    pub pool: &'a rayon::ThreadPool,
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
}

impl std::fmt::Debug for TapTick<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TapTick")
            .field("runtimes", &self.runtimes.len())
            .field("epoch", &self.epoch)
            .field("frame", &self.frame)
            .finish_non_exhaustive()
    }
}

/// Copies every subscribed tap into its preview slot (Render, after the colour pass).
/// `evaluated` has the [`binding_bit`] of each binding whose primary instance ran this tick
/// (its tapped values are readable from its runtime); `preview_ran` those whose preview
/// instance already ran this tick (the GPU backend runs it with the show,
/// [`crate::gpu_show::GpuShow::tap_marks`]); the other subscribed bindings evaluate their
/// preview instance here on the CPU (once per tick per instance). Real-time safe: bounded
/// copies into preallocated frames, no allocation, no lock. Returns the number of frames
/// published.
pub fn fill_node_taps(
    bindings: &[NodeTapBinding],
    evaluated: u32,
    preview_ran: u32,
    t: TapTick<'_, '_>,
) -> usize {
    let TapTick {
        preview,
        runtimes,
        store,
        fx,
        pool,
        epoch,
        frame,
        frame_time,
    } = t;
    let mut previewed = 0u32;
    let mut published = 0;
    for (i, b) in bindings.iter().enumerate().take(32) {
        let tap = PreviewTap::Node(b.slot);
        if !preview.wants(tap) {
            continue;
        }
        let source = if evaluated & binding_bit(i) != 0 {
            b.primary
        } else if preview_ran & binding_bit(i) != 0 {
            b.preview
        } else if let Some(p) = b.preview {
            let done = bindings
                .iter()
                .enumerate()
                .take(i)
                .any(|(j, o)| previewed & binding_bit(j) != 0 && o.preview == Some(p));
            if !done && let Some(rt) = runtimes.get_mut(p as usize) {
                // The output is not needed: the tapped value stays readable (rule M1).
                let _ = rt.eval(fx, store, pool);
            }
            previewed |= binding_bit(i);
            Some(p)
        } else {
            None
        };
        let Some(rt) = source.and_then(|s| runtimes.get(s as usize)) else {
            continue;
        };
        let mut empty = false;
        let written = preview.write(tap, |f| {
            f.epoch = epoch;
            f.frame = frame;
            f.frame_time = frame_time;
            f.frozen = false;
            f.node_generation = b.generation;
            copy_tap(b, rt, f);
            empty = f.len == 0;
        });
        if written {
            published += 1;
            if empty {
                // Never silent: the Preview thread reports the stream as stalled, and the run
                // report and `engine.status` carry the count.
                preview.note_empty(b.slot);
            }
        }
    }
    published
}

/// Copies the tapped value of `rt` into `f` (bounded; `len` 0 when absent).
fn copy_tap(b: &NodeTapBinding, rt: &GraphRuntime, f: &mut PreviewFrame) {
    match b.value {
        TapValue::Frame => {
            f.node_scalar = false;
            let Some(src) = rt.tap_frame(b.node, &b.port) else {
                f.len = 0;
                return;
            };
            let n = src.r.len().min(f.rgba.len());
            let at = |plane: &[f32], i: usize| plane.get(i).copied().unwrap_or(0.0);
            for (i, px) in f.rgba.iter_mut().enumerate().take(n) {
                *px = [at(src.r, i), at(src.g, i), at(src.b, i), at(src.w, i)];
            }
            f.len = u32::try_from(n).unwrap_or(u32::MAX);
        }
        TapValue::Control => {
            f.node_scalar = true;
            match (rt.tap_control(b.node, &b.port), f.rgba.first_mut()) {
                (Some(v), Some(px)) => {
                    *px = v;
                    f.len = 1;
                }
                _ => f.len = 0,
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Preview: thumbnails and kind-3 frames

/// Front-view pixel positions of one stage (Control computes it per stage change; the
/// Preview thread rasterizes thumbnails from it). World space is right-handed and Y-up with
/// +Z toward the audience (03 K1), so the front view keeps X (left → right) and Y (bottom →
/// top).
#[derive(Clone, Debug, PartialEq)]
pub struct ThumbGeometry {
    /// First epoch rendered with this stage.
    pub epoch: Epoch,
    /// `[x, y]` per pixel, PixelTable order.
    pub xy: Box<[[f32; 2]]>,
    /// Bounds of `xy`: `[min_x, min_y]`.
    pub min: [f32; 2],
    /// `[max_x, max_y]`.
    pub max: [f32; 2],
}

impl ThumbGeometry {
    /// From the pixel table of the epoch `epoch`. Non-finite positions are placed at the
    /// origin.
    #[must_use]
    pub fn new(epoch: Epoch, table: &PixelTable) -> Self {
        let n = table.len as usize;
        let xy: Box<[[f32; 2]]> = table
            .pos
            .iter()
            .take(n)
            .map(|p| {
                let f = |v: f32| if v.is_finite() { v } else { 0.0 };
                [f(p[0]), f(p[1])]
            })
            .collect();
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for p in &*xy {
            for a in 0..2 {
                min[a] = min[a].min(p[a]);
                max[a] = max[a].max(p[a]);
            }
        }
        if xy.is_empty() {
            min = [0.0; 2];
            max = [0.0; 2];
        }
        Self {
            epoch,
            xy,
            min,
            max,
        }
    }

    /// Number of pixels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.xy.len()
    }

    /// No pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.xy.is_empty()
    }

    /// The texel index (`y · w + x`) of every pixel in a `w × h` thumbnail: the stage bounds
    /// are fitted into the thumbnail with their aspect ratio kept and centred; a stage with no
    /// extent on one axis is centred on that axis; one with no extent at all lands in the
    /// centre texel.
    #[must_use]
    pub fn bins(&self, w: u16, h: u16) -> Vec<u32> {
        const EPS: f32 = 1e-6;
        let (wf, hf) = (f32::from(w.max(1)), f32::from(h.max(1)));
        let ext = [self.max[0] - self.min[0], self.max[1] - self.min[1]];
        let sx = if ext[0] > EPS {
            wf / ext[0]
        } else {
            f32::INFINITY
        };
        let sy = if ext[1] > EPS {
            hf / ext[1]
        } else {
            f32::INFINITY
        };
        let s = sx.min(sy);
        let to_texel = |v: f32, size: f32| -> u32 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
            let t = v.floor().clamp(0.0, size - 1.0) as u32;
            t
        };
        self.xy
            .iter()
            .map(|p| {
                let (x, y) = if s.is_finite() {
                    let ox = (wf - ext[0] * s) * 0.5;
                    let oy = (hf - ext[1] * s) * 0.5;
                    ((p[0] - self.min[0]) * s + ox, (self.max[1] - p[1]) * s + oy)
                } else {
                    (wf * 0.5, hf * 0.5)
                };
                to_texel(y, hf) * u32::from(w.max(1)) + to_texel(x, wf)
            })
            .collect()
    }
}

/// Rasterizes stage pixels into a `w × h` thumbnail with cached bins (Preview thread; the
/// buffers are reused across frames and rebuilt when the geometry or size changes).
#[derive(Debug, Default)]
pub struct Thumbnailer {
    key: Option<(Arc<ThumbGeometry>, u16, u16)>,
    bins: Vec<u32>,
    acc: Vec<[f32; 4]>,
}

impl Thumbnailer {
    /// Appends the RGBA8 texels of `px` (linear RGBW per pixel, PixelTable order) to `out`:
    /// each texel is the mean of the pixels falling in it, white folded into RGB, then sRGB8;
    /// alpha is 255 where at least one pixel falls, else 0. Pixels beyond the geometry are
    /// ignored.
    pub fn rasterize(
        &mut self,
        geom: &Arc<ThumbGeometry>,
        w: u16,
        h: u16,
        px: &[[f32; 4]],
        out: &mut Vec<u8>,
    ) {
        let fresh = self
            .key
            .as_ref()
            .is_none_or(|(g, kw, kh)| !Arc::ptr_eq(g, geom) || *kw != w || *kh != h);
        if fresh {
            self.bins = geom.bins(w, h);
            self.key = Some((Arc::clone(geom), w, h));
        }
        let texels = usize::from(w) * usize::from(h);
        self.acc.clear();
        self.acc.resize(texels, [0.0; 4]);
        for (p, &bin) in px.iter().zip(&self.bins) {
            if let Some(a) = self.acc.get_mut(bin as usize) {
                let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
                let white = clean(p[3]);
                a[0] += clean(p[0]) + white;
                a[1] += clean(p[1]) + white;
                a[2] += clean(p[2]) + white;
                a[3] += 1.0;
            }
        }
        out.reserve(texels * 4);
        for a in &self.acc {
            if a[3] > 0.0 {
                let inv = 1.0 / a[3];
                out.extend_from_slice(&[
                    linear_to_srgb8(a[0] * inv),
                    linear_to_srgb8(a[1] * inv),
                    linear_to_srgb8(a[2] * inv),
                    255,
                ]);
            } else {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
}

/// Builds the kind-3 payload of one preview frame into `payload` (cleared first): a
/// thumbnail for frame taps, the 1 × 1 `RgbaF32` control value for scalar taps. Returns
/// `false` when the frame cannot be encoded for `view` (a frame tap with no geometry of its
/// pixel count yet, or a frame / scalar mismatch).
pub fn encode_node_payload(
    view: NodeTapView,
    frame: &PreviewFrame,
    geom: Option<&Arc<ThumbGeometry>>,
    thumbs: &mut Thumbnailer,
    payload: &mut Vec<u8>,
) -> bool {
    payload.clear();
    match (view, frame.node_scalar) {
        (NodeTapView::Scalar, true) => {
            let Some(v) = frame.pixels().first() else {
                return false;
            };
            payload.extend_from_slice(
                &ImageHeader {
                    w: 1,
                    h: 1,
                    codec: ImageCodec::RgbaF32,
                    quality: 0,
                }
                .encode(),
            );
            for c in v {
                payload.extend_from_slice(&c.to_le_bytes());
            }
            true
        }
        (NodeTapView::Scalar, false) => false,
        (NodeTapView::Thumb { w, h }, scalar) => {
            payload.extend_from_slice(
                &ImageHeader {
                    w,
                    h,
                    codec: ImageCodec::Rgba8,
                    quality: 0,
                }
                .encode(),
            );
            if scalar {
                // A control value previewed as a thumbnail: a solid swatch.
                let Some(v) = frame.pixels().first() else {
                    return false;
                };
                let white = v[3];
                let rgba = [
                    linear_to_srgb8(v[0] + white),
                    linear_to_srgb8(v[1] + white),
                    linear_to_srgb8(v[2] + white),
                    255,
                ];
                for _ in 0..usize::from(w) * usize::from(h) {
                    payload.extend_from_slice(&rgba);
                }
                return true;
            }
            let Some(geom) = geom else {
                return false;
            };
            thumbs.rasterize(geom, w, h, frame.pixels(), payload);
            debug_assert_eq!(
                payload.len(),
                IMAGE_HEADER_LEN + usize::from(w) * usize::from(h) * 4
            );
            true
        }
    }
}

/// Frames `payload` as kind-3 LXB1 messages (every frame is a keyframe) and appends them to
/// `out`.
///
/// # Errors
/// [`Lxb1Error::FrameTooLarge`] if the payload needs more than the chunk limit.
pub fn encode_node_frame(
    stream_id: u16,
    seq: u32,
    frame: &PreviewFrame,
    payload: &[u8],
    out: &mut Vec<Arc<[u8]>>,
) -> Result<(), Lxb1Error> {
    let mut flags = FrameFlags(FrameFlags::KEYFRAME);
    if frame.frozen {
        flags = flags.with(FrameFlags::FROZEN);
    }
    #[allow(clippy::cast_possible_truncation)] // the header carries the low 32 bits
    let epoch_lo = frame.epoch.0 as u32;
    split(
        &FrameMeta {
            kind: StreamKind::NodeTap,
            flags,
            stream_id,
            seq,
            epoch_lo,
            frame_time_ns: frame.frame_time.0,
        },
        payload,
        MAX_CHUNK,
        out,
    )
}

/// Picks the geometry for a frame of `pixels` pixels rendered in `epoch`: the newest one not
/// newer than the frame with that pixel count, else any with that pixel count.
#[must_use]
pub fn geometry_for(
    geoms: &[Arc<ThumbGeometry>],
    epoch: Epoch,
    pixels: usize,
) -> Option<&Arc<ThumbGeometry>> {
    geoms
        .iter()
        .filter(|g| g.len() == pixels && g.epoch <= epoch)
        .max_by_key(|g| g.epoch)
        .or_else(|| {
            geoms
                .iter()
                .filter(|g| g.len() == pixels)
                .max_by_key(|g| g.epoch)
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::float_cmp)]

    use lux_api::stream::frame::Reassembler;
    use lux_core::id::Id;
    use proptest::prelude::*;

    use super::*;

    fn geom(xy: &[[f32; 2]]) -> ThumbGeometry {
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for p in xy {
            for a in 0..2 {
                min[a] = min[a].min(p[a]);
                max[a] = max[a].max(p[a]);
            }
        }
        ThumbGeometry {
            epoch: Epoch(1),
            xy: xy.into(),
            min,
            max,
        }
    }

    fn parsed(graph: GraphId, node: NodeId) -> ParsedTap {
        ParsedTap {
            graph,
            at: Vec::new(),
            node,
            port: "out".into(),
            instance: TapInstance::Auto,
            view: NodeTapView::Thumb { w: 8, h: 8 },
        }
    }

    #[test]
    fn a_line_maps_one_pixel_per_texel() {
        #[allow(clippy::cast_precision_loss)]
        let xy: Vec<[f32; 2]> = (0..10).map(|i| [i as f32 * 0.1 - 0.5, 0.0]).collect();
        let g = geom(&xy);
        let bins = g.bins(10, 1);
        assert_eq!(bins, (0..10).collect::<Vec<u32>>());
        // Taller thumbnail: the line is centred vertically.
        let bins = g.bins(10, 5);
        assert!(bins.iter().all(|b| b / 10 == 2), "{bins:?}");
    }

    #[test]
    fn y_up_maps_to_the_top_row_and_aspect_is_kept() {
        let g = geom(&[[0.0, 0.0], [1.0, 1.0]]);
        // 4 × 2: a square stage is fitted into the centre 2 × 2.
        let bins = g.bins(4, 2);
        assert_eq!(bins[1], 3, "top right");
        assert_eq!(bins[0] / 4, 1, "bottom row");
        assert_eq!(bins[1] / 4, 0, "top row");
    }

    #[test]
    fn a_point_stage_lands_in_the_centre() {
        let g = geom(&[[3.0, 3.0], [3.0, 3.0]]);
        assert_eq!(g.bins(5, 3), vec![7, 7]);
    }

    proptest! {
        #[test]
        fn bins_are_always_inside_the_thumbnail(
            pts in proptest::collection::vec((-1e3f32..1e3, -1e3f32..1e3), 1..64),
            w in 1u16..300, h in 1u16..300,
        ) {
            let xy: Vec<[f32; 2]> = pts.iter().map(|&(x, y)| [x, y]).collect();
            let g = geom(&xy);
            let n = u32::from(w) * u32::from(h);
            prop_assert!(g.bins(w, h).iter().all(|&b| b < n));
        }

        #[test]
        fn rasterized_texels_are_means_of_their_pixels(
            vals in proptest::collection::vec((0f32..1.0, 0f32..1.0, 0f32..1.0), 2..32),
        ) {
            // Every pixel in one texel: the texel is the mean.
            let xy = vec![[0.0f32, 0.0]; vals.len()];
            let g = Arc::new(geom(&xy));
            let px: Vec<[f32; 4]> = vals.iter().map(|&(r, gg, b)| [r, gg, b, 0.0]).collect();
            let mut t = Thumbnailer::default();
            let mut out = Vec::new();
            t.rasterize(&g, 1, 1, &px, &mut out);
            #[allow(clippy::cast_precision_loss)]
            let n = px.len() as f32;
            let mean = |c: usize| px.iter().map(|p| p[c]).sum::<f32>() / n;
            for (c, v) in out.iter().take(3).enumerate() {
                prop_assert!(v.abs_diff(linear_to_srgb8(mean(c))) <= 1);
            }
            prop_assert_eq!(out[3], 255);
        }
    }

    #[test]
    fn empty_texels_are_transparent_and_white_folds_into_rgb() {
        let g = Arc::new(geom(&[[0.0, 0.0], [1.0, 0.0]]));
        let mut t = Thumbnailer::default();
        let mut out = Vec::new();
        t.rasterize(
            &g,
            3,
            1,
            &[[0.0, 0.0, 0.0, 0.5], [1.0, 0.0, 0.0, 0.0]],
            &mut out,
        );
        let half = linear_to_srgb8(0.5);
        assert_eq!(out, vec![half, half, half, 255, 0, 0, 0, 0, 255, 0, 0, 255]);
    }

    fn name_of(c: ClientId) -> String {
        ["FOH editor", "Lighting desk", "Phone"]
            .get(c.0 as usize - 1)
            .map_or_else(|| format!("client {}", c.0), |s| (*s).to_owned())
    }

    fn busy_message(r: Result<NodeTapRequest, LuxError>) -> String {
        match r {
            Err(LuxError::Busy {
                message: Some(m),
                retry_after_ms,
            }) => {
                assert!(retry_after_ms > 0);
                m
            }
            other => panic!("expected Busy with a message, got {other:?}"),
        }
    }

    #[test]
    fn registry_allocates_slots_and_generations() {
        let mut reg = NodeTapRegistry::default();
        let (g, n) = (Id::from_u128(1), Id::from_u128(2));
        let tap = parsed(g, n);
        let mut gens = Vec::new();
        let per = u16::try_from(TAPS_PER_SESSION_INSTANCE).unwrap();
        for s in 0..per {
            let r = reg.open(ClientId(1), s + 10, &tap, &name_of).unwrap();
            assert_eq!(r.slot, s);
            gens.push(r.generation);
        }
        // Re-opening a stream keeps its slot with a new generation (within the budget).
        let again = reg.open(ClientId(1), 12, &tap, &name_of).unwrap();
        assert_eq!(again.slot, 2);
        assert!(!gens.contains(&again.generation));
        // A freed slot is reused with a new generation.
        let closed = reg.close(ClientId(1), 13).unwrap();
        assert_eq!(closed.slot, 3);
        let next = reg.open(ClientId(2), 1, &tap, &name_of).unwrap();
        assert_eq!(next.slot, 3);
        assert_ne!(next.generation, closed.generation);
        assert_eq!(next.session, 2);
        assert_eq!(reg.close_client(ClientId(1)), usize::from(per) - 1);
        assert_eq!(reg.len(), 1);
        assert!(reg.close(ClientId(1), 10).is_none());
        let reqs = reg.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].slot, 3);
    }

    #[test]
    fn each_session_has_its_own_budget_per_instance() {
        let mut reg = NodeTapRegistry::default();
        let (g, n) = (Id::from_u128(1), Id::from_u128(2));
        let tap = parsed(g, n);
        let per = u16::try_from(TAPS_PER_SESSION_INSTANCE).unwrap();
        // Two Studios × 8 fill the 16-slot pool; neither starves the other.
        for c in [1, 2] {
            for s in 0..per {
                reg.open(ClientId(c), s, &tap, &name_of).unwrap();
            }
        }
        assert_eq!(reg.len(), usize::from(NODE_SLOTS));
        // The 9th tap of one session on that instance: the session's own budget.
        let m = busy_message(reg.open(ClientId(1), 99, &tap, &name_of));
        assert!(m.contains("this session") && m.contains("8 of 8"), "{m}");
        // A third session is refused only because the pool is full, naming the holders.
        let m = busy_message(reg.open(ClientId(3), 1, &tap, &name_of));
        assert!(m.contains("all 16 preview slots"), "{m}");
        assert!(
            m.contains("FOH editor: 8") && m.contains("Lighting desk: 8"),
            "{m}"
        );
        // Closing frees exactly one slot.
        reg.close(ClientId(2), 0).unwrap();
        let third = reg.open(ClientId(3), 1, &tap, &name_of).unwrap();
        assert_eq!(third.slot, 8);
        assert!(reg.open(ClientId(3), 2, &tap, &name_of).is_err());
        // Disconnecting frees every slot of the session.
        assert_eq!(reg.close_client(ClientId(1)), usize::from(per));
        for s in 2..=8 {
            reg.open(ClientId(3), s, &tap, &name_of).unwrap();
        }
        let m = busy_message(reg.open(ClientId(3), 50, &tap, &name_of));
        assert!(m.contains("this session"), "{m}");
        // Another instance of the same graph has its own per-session budget (15 of 16 used).
        let mut other = tap.clone();
        other.instance = TapInstance::Every;
        reg.open(ClientId(3), 50, &other, &name_of).unwrap();
        let m = busy_message(reg.open(ClientId(3), 51, &other, &name_of));
        assert!(m.contains("all 16 preview slots"), "{m}");
    }

    #[test]
    fn inline_taps_resolve_to_runtime_ids_and_vanish_with_their_host() {
        let root =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let mut doc = lux_model::load_project(&root).unwrap().document;
        let g1: GraphId = "01JFG000000000000000GR0001".parse().unwrap();
        let nd1: NodeId = "01JFG000000000000000ND0001".parse().unwrap();
        let host: NodeId = Id::from_u128(0x40);
        // Move ND1 into an inline subgraph of host 0x40.
        {
            let g = Arc::make_mut(doc.graphs.get_mut(&g1).unwrap());
            let mut inner = g.clone();
            inner.id = Id::from_u128(0x41);
            inner.nodes.retain(|k, _| *k == nd1);
            inner.edges.clear();
            g.nodes.insert(
                host,
                serde_json::from_value(serde_json::json!({
                    "id": host.to_string(), "ty": "lux.struct.subgraph@1", "label": "Glow FX",
                    "subgraph": {"Inline": serde_json::to_value(&inner).unwrap()}
                }))
                .unwrap(),
            );
        }
        let tap = ParsedTap::parse(&serde_json::json!({
            "graph": g1.to_string(), "at": [host.to_string()], "node": nd1.to_string(),
            "port": "out", "preview": "scalar"
        }))
        .unwrap();
        tap.validate(&doc, None).unwrap();
        assert_eq!(
            tap.runtime_node(),
            lux_model::doc::subgraph::runtime_node_id(&[host], nd1)
        );
        let mut reg = NodeTapRegistry::default();
        let r = reg.open(ClientId(1), 1, &tap, &name_of).unwrap();
        assert_eq!(r.node, tap.runtime_node());
        assert_eq!(r.document_node(), nd1);
        assert!(r.target().contains("/subgraph/Inline/nodes/"));
        assert!(reg.vanished(&doc).is_empty());
        // A host that is not an inline subgraph is refused by name.
        let mut bad = tap.clone();
        bad.at = vec![nd1];
        let e = bad.validate(&doc, None).unwrap_err().to_string();
        assert!(
            e.contains("is not an inline subgraph") && !crate::names::contains_ulid(&e),
            "{e}"
        );
        // Removing the host makes the tap vanish.
        Arc::make_mut(doc.graphs.get_mut(&g1).unwrap())
            .nodes
            .shift_remove(&host);
        assert_eq!(reg.vanished(&doc).len(), 1);
    }

    #[test]
    fn params_are_parsed_and_checked() {
        let g = "01JGD0000000000000000GR002";
        let n = "01JGD0000000000000000ND011";
        let ok = ParsedTap::parse(&serde_json::json!({
            "graph": g, "node": n, "port": "out", "preview": {"thumb": [128, 72]}
        }))
        .unwrap();
        assert_eq!(ok.view, NodeTapView::Thumb { w: 128, h: 72 });
        assert_eq!(ok.instance, TapInstance::Auto);
        let scalar = ParsedTap::parse(&serde_json::json!({
            "graph": g, "node": n, "port": "out", "preview": "scalar"
        }))
        .unwrap();
        assert_eq!(scalar.view, NodeTapView::Scalar);
        for bad in [
            serde_json::json!({"graph": "x", "node": n, "port": "out", "preview": "scalar"}),
            serde_json::json!({"graph": g, "node": n, "port": "", "preview": "scalar"}),
            serde_json::json!({"graph": g, "node": n, "port": "out", "preview": "big"}),
            serde_json::json!({"graph": g, "node": n, "port": "out", "preview": {"thumb": [0, 4]}}),
            serde_json::json!({"graph": g, "node": n, "port": "out", "preview": "scalar",
                               "instance": {"Nope": {}}}),
        ] {
            assert!(ParsedTap::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tap_plan_targets_primary_and_preview_instances() {
        let (g, other) = (Id::from_u128(1), Id::from_u128(9));
        let (t, c1, c2) = (Id::from_u128(2), Id::from_u128(3), Id::from_u128(4));
        let clip = |clip| GraphOwner::Clip {
            track: t,
            clip,
            voice: 0,
        };
        let insts = [(clip(c1), other), (clip(c2), g)];
        let req = |slot, instance| NodeTapRequest {
            slot,
            generation: u32::from(slot) + 1,
            session: 7,
            graph: g,
            node: Id::from_u128(5),
            at: Box::default(),
            doc_node: None,
            port: "out".into(),
            instance,
        };
        let reqs = [
            req(0, TapInstance::Auto),
            req(1, TapInstance::Owner(clip(c1))),
            req(u16::MAX, TapInstance::Every),
        ];
        let plan = TapPlan::new(&reqs, insts.iter().copied());
        let prev = GraphOwner::Preview {
            session: 7,
            graph: g,
        };
        assert_eq!(plan.previews(), vec![(prev, g, 7)]);
        // Auto picks the first instance of the graph; Owner(c1) is of another graph.
        assert_eq!(plan.primary, vec![Some(clip(c2)), None, None]);
        assert_eq!(plan.instance_taps(clip(c2), g).len(), 1);
        assert_eq!(plan.instance_taps(prev, g).len(), 1);
        assert!(plan.instance_taps(clip(c1), other).is_empty());
    }

    /// Render copies a tap from the runtime of the instance it reads, so a binding only ever
    /// names instances whose own program holds the tap as the binding's kind of value (a copy
    /// from any other would be empty and the stream would send nothing).
    #[test]
    fn a_tap_is_only_copied_from_an_instance_whose_program_holds_it() {
        use TapValue::{Control, Frame};
        assert_eq!(
            tap_sources((Some(1), Some(Frame)), (Some(4), Some(Frame))),
            Some((Frame, Some(1), Some(4)))
        );
        // The primary's program lacks the tap: only the preview instance is a source.
        assert_eq!(
            tap_sources((Some(1), None), (Some(4), Some(Frame))),
            Some((Frame, None, Some(4)))
        );
        assert_eq!(
            tap_sources((Some(1), Some(Control)), (Some(4), None)),
            Some((Control, Some(1), None))
        );
        // Different kinds: the primary's wins, the other is never read as it.
        assert_eq!(
            tap_sources((Some(1), Some(Control)), (Some(4), Some(Frame))),
            Some((Control, Some(1), None))
        );
        assert_eq!(tap_sources((Some(1), None), (None, None)), None);
    }

    #[test]
    fn node_frames_round_trip_through_lxb1() {
        let mut f = PreviewFrame::with_capacity(PreviewTap::Node(2), 4);
        f.epoch = Epoch(0x1_0000_0005);
        f.frame_time = MonoNs(77);
        f.len = 2;
        f.rgba[0] = [1.0, 0.0, 0.0, 0.0];
        f.rgba[1] = [0.0, 0.0, 0.0, 1.0];
        let g = Arc::new(geom(&[[0.0, 0.0], [1.0, 0.0]]));
        let mut payload = Vec::new();
        let mut thumbs = Thumbnailer::default();
        assert!(encode_node_payload(
            NodeTapView::Thumb { w: 2, h: 1 },
            &f,
            Some(&g),
            &mut thumbs,
            &mut payload
        ));
        assert!(!encode_node_payload(
            NodeTapView::Thumb { w: 2, h: 1 },
            &f,
            None,
            &mut thumbs,
            &mut payload
        ));
        assert!(!encode_node_payload(
            NodeTapView::Scalar,
            &f,
            Some(&g),
            &mut thumbs,
            &mut payload
        ));
        assert!(encode_node_payload(
            NodeTapView::Thumb { w: 2, h: 1 },
            &f,
            Some(&g),
            &mut thumbs,
            &mut payload
        ));
        let mut msgs = Vec::new();
        encode_node_frame(9, 3, &f, &payload, &mut msgs).unwrap();
        let mut re = Reassembler::new();
        let a = re.push(&msgs[0]).unwrap().unwrap();
        assert_eq!(a.header.kind, StreamKind::NodeTap);
        assert_eq!(a.header.stream_id, 9);
        assert_eq!(a.header.seq, 3);
        assert_eq!(a.header.epoch_lo, 5);
        assert_eq!(a.header.frame_time_ns, 77);
        assert!(a.header.flags.has(FrameFlags::KEYFRAME));
        let (h, data) = ImageHeader::split(a.payload).unwrap();
        assert_eq!((h.w, h.h, h.codec), (2, 1, ImageCodec::Rgba8));
        assert_eq!(data, &[255, 0, 0, 255, 255, 255, 255, 255]);

        f.node_scalar = true;
        f.len = 1;
        f.rgba[0] = [0.25, -1.0, 3.0, 0.5];
        assert!(encode_node_payload(
            NodeTapView::Scalar,
            &f,
            None,
            &mut thumbs,
            &mut payload
        ));
        let (h, data) = ImageHeader::split(&payload).unwrap();
        assert_eq!(h.codec, ImageCodec::RgbaF32);
        let v: Vec<f32> = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        assert_eq!(v, vec![0.25, -1.0, 3.0, 0.5]);
    }

    #[test]
    fn geometry_follows_the_frame_epoch_and_pixel_count() {
        let mut a = geom(&[[0.0, 0.0]; 3]);
        a.epoch = Epoch(2);
        let mut b = geom(&[[0.0, 0.0]; 3]);
        b.epoch = Epoch(5);
        let mut c = geom(&[[0.0, 0.0]; 4]);
        c.epoch = Epoch(6);
        let gs = [Arc::new(a), Arc::new(b), Arc::new(c)];
        assert_eq!(geometry_for(&gs, Epoch(4), 3).unwrap().epoch, Epoch(2));
        assert_eq!(geometry_for(&gs, Epoch(9), 3).unwrap().epoch, Epoch(5));
        assert_eq!(geometry_for(&gs, Epoch(1), 3).unwrap().epoch, Epoch(5));
        assert_eq!(geometry_for(&gs, Epoch(6), 4).unwrap().epoch, Epoch(6));
        assert!(geometry_for(&gs, Epoch(6), 7).is_none());
    }
}
