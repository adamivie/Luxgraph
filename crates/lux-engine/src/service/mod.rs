//! The Control-thread service loop (01 §6.3, §9 C5), M1a owner key **api** (with the
//! **commands** owner for the processor and **compiler** owner for compile publication).
//!
//! [`ControlService`] `select!`s: C5 requests ([`lux_api::ControlRequest`]), compile outcomes,
//! persistence events, the retired ring, and its timer. It owns the
//! [`lux_commands::CommandProcessor`], the [`CompileScheduler`](crate::compiler::CompileScheduler)
//! and the persistence worker handle, and implements [`lux_api::EngineHandle`] through
//! [`EngineLink`].

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender};
use lux_api::{ControlRequest, ControlTx, EngineHandle, Outbound, ReadbackSnapshot, ShowInfo};
use lux_commands::{NodeCatalog, ParamCheck, ParamCheckError};
use lux_core::DocRev;
use lux_graph::NodeRegistry;
use lux_graph::params::ParamVal;
use lux_graph::registry::{ParamDescriptor, ParamKind};
use lux_model::doc::graph::NodeTypeRef;
use serde_json::Value;

mod control;
pub mod telemetry_frames;

pub use control::{ControlHost, ControlService, NullHost, ProjectDone, ProjectStart};

/// Shared state between the Control thread and the API.
#[derive(Debug)]
pub struct EngineLink {
    control: ControlTx,
    readback: ArcSwap<Option<Arc<ReadbackSnapshot>>>,
    show: ArcSwap<ShowInfo>,
    doc_rev: AtomicU64,
    outbound_rx: std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<Outbound>>>,
    overrides: Arc<lux_core::rt::OutputOverrides>,
}

impl EngineLink {
    /// Create the link and the Control-side ends: C5 receiver and the outbound sender.
    #[must_use]
    pub fn new(
        overrides: Arc<lux_core::rt::OutputOverrides>,
    ) -> (
        Arc<Self>,
        Receiver<ControlRequest>,
        tokio::sync::mpsc::Sender<Outbound>,
    ) {
        let (c5_tx, c5_rx): (Sender<ControlRequest>, _) =
            crossbeam_channel::bounded(lux_api::C5_CAPACITY);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel(lux_api::C5_CAPACITY);
        let link = Arc::new(Self {
            control: c5_tx,
            readback: ArcSwap::from_pointee(None),
            show: ArcSwap::from_pointee(ShowInfo::default()),
            doc_rev: AtomicU64::new(0),
            outbound_rx: std::sync::Mutex::new(Some(out_rx)),
            overrides,
        });
        (link, c5_rx, out_tx)
    }

    /// Publish a readback view (Control).
    pub fn publish_readback(&self, snap: Arc<ReadbackSnapshot>) {
        self.readback.store(Arc::new(Some(snap)));
    }

    /// Publish show facts (Control, after install).
    pub fn publish_show(&self, info: Arc<ShowInfo>) {
        self.show.store(info);
    }

    /// Publish the doc rev (Control, after each batch).
    pub fn publish_rev(&self, rev: DocRev) {
        self.doc_rev.store(rev.0, Ordering::Release);
    }
}

impl EngineHandle for EngineLink {
    fn control(&self) -> &ControlTx {
        &self.control
    }

    fn readback(&self) -> Option<Arc<ReadbackSnapshot>> {
        self.readback.load().as_ref().clone()
    }

    fn show_info(&self) -> Arc<ShowInfo> {
        self.show.load_full()
    }

    fn doc_rev(&self) -> DocRev {
        DocRev(self.doc_rev.load(Ordering::Acquire))
    }

    fn take_outbound(&self) -> Option<tokio::sync::mpsc::Receiver<Outbound>> {
        self.outbound_rx.lock().ok().and_then(|mut g| g.take())
    }

    fn blackout(&self, on: bool) {
        self.overrides.set_blackout(on);
    }
}

/// [`NodeCatalog`] over the graph crate's registry (keeps `lux-commands` free of `lux-graph`).
#[derive(Debug)]
pub struct RegistryCatalog(pub Arc<NodeRegistry>);

impl RegistryCatalog {
    fn param(&self, type_id: &str, param: &str) -> Result<ParamDescriptor, ParamCheckError> {
        let find = |d: &lux_graph::NodeDescriptor| {
            d.params
                .iter()
                .find(|p| p.key == param)
                .cloned()
                .ok_or(ParamCheckError::UnknownParam)
        };
        if let Some(ty) = self.0.get(&NodeTypeRef(type_id.into())) {
            return find(ty.descriptor());
        }
        // Shader node types are prepared by `prepare_shader` (02 §10).
        let ty = lux_graph::shader_node::cached(type_id).ok_or(ParamCheckError::UnknownType)?;
        find(lux_graph::NodeType::descriptor(ty.as_ref()))
    }
}

impl NodeCatalog for RegistryCatalog {
    fn has_type(&self, type_id: &str) -> bool {
        self.0.get(&NodeTypeRef(type_id.into())).is_some()
            || lux_graph::shader_node::cached(type_id).is_some()
    }

    fn prepare_shader(&self, source: &str) -> Result<String, String> {
        lux_graph::shader_node::prepare(source)
            .map(|t| lux_graph::NodeType::descriptor(t.as_ref()).ty.to_owned())
            .map_err(|e| format!("E0701: {e}"))
    }

    fn materialize_converter(
        &self,
        graph: &lux_model::doc::graph::Graph,
        edge: lux_core::id::EdgeId,
    ) -> Result<lux_commands::MaterializedChain, String> {
        // Shader nodes are typed by their source: infer with this graph's shader types, as the
        // compiler does.
        let (registry, _) = self.0.with_shader_nodes(graph);
        let c = lux_graph::autoconv::chain_for_edge(graph, &registry, edge)?;
        Ok(lux_commands::MaterializedChain {
            nodes: c.nodes,
            edges: c.edges,
        })
    }

    fn param_default(&self, type_id: &str, param: &str) -> Option<Value> {
        let p = self.param(type_id, param).ok()?;
        Some(canonical_param_json(&p.kind, &p.kind.default_value(), None))
    }

    fn check_param(
        &self,
        type_id: &str,
        param: &str,
        value: &Value,
    ) -> Result<ParamCheck, ParamCheckError> {
        let p = self.param(type_id, param)?;
        let decoded = p.kind.decode(value).map_err(ParamCheckError::Invalid)?;
        let stored = canonical_param_json(&p.kind, &decoded, Some(value));
        let clamped = numbers_f32(value) != numbers_f32(&stored)
            && matches!(
                stored,
                Value::Number(_) | Value::Array(_) | Value::Object(_)
            );
        let live = match (&decoded, p.modulatable && p.kind.slot_meta().is_some()) {
            (ParamVal::Num(v), true) => Some(slot_json(&p.kind, *v)),
            _ => None,
        };
        Ok(ParamCheck {
            stored,
            clamped,
            live,
        })
    }
}

/// Number of meaningful slot components of a numeric kind.
fn components(kind: &ParamKind) -> usize {
    usize::try_from(kind.slot_len()).unwrap_or(1).clamp(1, 4)
}

/// The value in the slot encoding `ParamMetaRt::encode_json` accepts.
fn slot_json(kind: &ParamKind, v: [f32; 4]) -> Value {
    let n = components(kind);
    if n == 1 {
        f32_json(v[0])
    } else {
        Value::Array(v[..n].iter().map(|x| f32_json(*x)).collect())
    }
}

/// JSON number of an `f32` param component: the shortest decimal that round-trips the `f32`
/// (`0.4`, not the widened `0.4000000059604645`), so documents and saved files keep the
/// values users typed and an unchanged value compares equal to its request.
fn f32_json(x: f32) -> Value {
    // `f32`'s `Display` is the shortest round-trip form; it always parses as an `f64`.
    let shortest = x
        .to_string()
        .parse::<f64>()
        .unwrap_or_else(|_| f64::from(x));
    Value::from(shortest)
}

/// Canonical document JSON (02 §4.1 `ParamValue`) of a decoded value. `request` keeps the
/// caller's shape where the kind allows several (3- vs 4-component colours, colour objects).
fn canonical_param_json(kind: &ParamKind, v: &ParamVal, request: Option<&Value>) -> Value {
    let v = match v {
        ParamVal::Text(t) => return Value::from(t.as_str()),
        ParamVal::Num(v) => *v,
    };
    let num = f32_json;
    #[allow(clippy::cast_possible_truncation)] // clamped to the kind's i32 / u32 range
    let int = |x: f32| Value::from(x.round() as i64);
    match kind {
        ParamKind::Float { .. } => num(v[0]),
        ParamKind::Int { .. } | ParamKind::Seed => int(v[0]),
        ParamKind::Bool { .. } => Value::Bool(v[0] > 0.5),
        ParamKind::Enum { options, .. } => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped index
            let i = v[0].round().max(0.0) as usize;
            options
                .get(i)
                .map_or_else(|| int(v[0]), |(key, _)| Value::from(*key))
        }
        ParamKind::Color { .. } => match request {
            Some(Value::Object(_)) => serde_json::json!({
                "r": f32_json(v[0]), "g": f32_json(v[1]), "b": f32_json(v[2]), "w": f32_json(v[3])
            }),
            Some(Value::Array(a)) if a.len() == 3 => {
                Value::Array(v[..3].iter().map(|x| num(*x)).collect())
            }
            _ => Value::Array(v.iter().map(|x| num(*x)).collect()),
        },
        ParamKind::Vec { .. } => {
            Value::Array(v[..components(kind)].iter().map(|x| num(*x)).collect())
        }
        _ => slot_json(kind, v),
    }
}

/// The numeric components of a JSON value as `f32`s (clamp detection).
fn numbers_f32(v: &Value) -> Vec<f32> {
    #[allow(clippy::cast_possible_truncation)] // comparison happens in the slot precision
    let f = |v: &Value| v.as_f64().map(|x| x as f32);
    match v {
        Value::Number(_) => f(v).into_iter().collect(),
        Value::Array(a) => a.iter().filter_map(f).collect(),
        Value::Object(o) => ["r", "g", "b", "w"]
            .iter()
            .map(|k| o.get(*k).and_then(f).unwrap_or(0.0))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod registry_catalog_tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn catalog() -> RegistryCatalog {
        RegistryCatalog(Arc::new(NodeRegistry::builtin()))
    }

    #[test]
    fn types_and_defaults() {
        let c = catalog();
        assert!(c.has_type("lux.gen.rainbow@1"));
        assert!(!c.has_type("lux.gen.nope@1"));
        assert_eq!(
            c.param_default("lux.gen.rainbow@1", "mode"),
            Some(json!("x"))
        );
        assert_eq!(
            c.param_default("lux.gen.solid@1", "intensity"),
            Some(json!(1.0))
        );
        assert_eq!(
            c.param_default("lux.gen.solid@1", "color"),
            Some(json!([1.0, 1.0, 1.0, 0.0]))
        );
        assert_eq!(c.param_default("lux.gen.solid@1", "nope"), None);
    }

    #[test]
    fn check_param_clamps_canonicalizes_and_classifies() {
        let c = catalog();
        let r = c
            .check_param("lux.gen.solid@1", "intensity", &json!(9.0))
            .unwrap();
        assert!(r.clamped);
        assert_eq!(r.stored, json!(4.0));
        assert_eq!(r.live, Some(json!(4.0)));

        let r = c
            .check_param("lux.gen.solid@1", "intensity", &json!(0.1))
            .unwrap();
        assert!(!r.clamped, "f32 widening is not a clamp");
        // Stored and live values keep the typed decimal, not the widened f32.
        assert_eq!(r.stored, json!(0.1));
        assert_eq!(r.live, Some(json!(0.1)));
        let r = c
            .check_param("lux.gen.solid@1", "color", &json!([0.4, 0.3, 0.7, 0.0]))
            .unwrap();
        assert_eq!(r.stored, json!([0.4, 0.3, 0.7, 0.0]));
        assert!(!r.clamped);

        // Non-modulatable enum: canonical key, compile-rate (no live value).
        let r = c
            .check_param("lux.gen.rainbow@1", "mode", &json!(3))
            .unwrap();
        assert_eq!(r.stored, json!("strand"));
        assert!(!r.clamped);
        assert_eq!(r.live, None);

        let r = c
            .check_param("lux.gen.solid@1", "color", &json!([0.5, 0.25, 1.0]))
            .unwrap();
        assert_eq!(r.stored, json!([0.5, 0.25, 1.0]));
        assert_eq!(r.live.unwrap().as_array().unwrap().len(), 4);

        assert_eq!(
            c.check_param("lux.gen.nope@1", "x", &json!(1)),
            Err(ParamCheckError::UnknownType)
        );
        assert_eq!(
            c.check_param("lux.gen.solid@1", "nope", &json!(1)),
            Err(ParamCheckError::UnknownParam)
        );
        assert!(matches!(
            c.check_param("lux.gen.rainbow@1", "mode", &json!("sideways")),
            Err(ParamCheckError::Invalid(_))
        ));
    }

    #[test]
    fn processor_takes_the_value_only_path_for_live_node_params() {
        use lux_commands::{ClientId, CommandEnvelope, CommandProcessor, Origin, ProcessorConfig};

        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let doc = lux_model::load_project(&root).unwrap().document;
        let mut p = CommandProcessor::new(
            doc,
            ProcessorConfig::default(),
            lux_core::IdGen::deterministic(1, 0),
        );
        let mut env: CommandEnvelope = serde_json::from_value(json!({
            "seq": 1,
            "commands": [{"kind": "graph", "args": {"op": "set_param",
                "graph": "01JFG000000000000000GR0001", "node": "01JFG000000000000000ND0001",
                "param": "speed", "value": 0.25}}]
        }))
        .unwrap();
        env.client = ClientId(1);
        let out = p
            .apply(
                env,
                &Origin::system(),
                &catalog(),
                false,
                std::time::Instant::now(),
            )
            .unwrap();
        assert!(!out.dirty.needs_compile());
        let (path, value) = &out.dirty.value_updates[0];
        assert_eq!(
            path.as_str(),
            "/tracks/01JFG000000000000000TR0001/clips/01JFG000000000000000CP0001/graph/nodes/01JFG000000000000000ND0001/params/speed"
        );
        assert_eq!(value, &json!(0.25));
    }
}
