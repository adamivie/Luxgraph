//! Stage compile driver and its product, [`CompiledStage`] (03 §17, errata E4).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lux_core::{Diagnostic, Severity};
use lux_model::doc::stage::{EmitterId, NodeRangeSet, Prop, PropModel, Stage};

use crate::geometry::{ModelError, PropGeometry, prop_geometry};
use crate::hash::StableHasher;
use crate::patch::{PatchTable, compile_patch};
use crate::pixel_table::{PixelTable, compile_pixel_table, effective_emitter_order};

/// RT-visible stage data (03 §17.1 `StageRt`; M0: CPU PixelTable only).
#[derive(Clone, Debug)]
pub struct StageRt {
    /// The pixel table.
    pub table: PixelTable,
}

/// Everything 03 publishes per epoch as `CompiledShow.stage: Arc<CompiledStage>`.
/// M0: no canvases, buffer sets, channel table, surfaces, remap or kNN.
#[derive(Clone, Debug)]
pub struct CompiledStage {
    /// Pixel table.
    pub rt: Arc<StageRt>,
    /// Patch.
    pub patch: Arc<PatchTable>,
    /// Stage diagnostics.
    pub diagnostics: Arc<[Diagnostic]>,
}

impl CompiledStage {
    /// The pixel table.
    #[must_use]
    pub fn table(&self) -> &PixelTable {
        &self.rt.table
    }
}

/// Geometry cache entry: the inputs (compared exactly on lookup) and the result.
#[derive(Debug)]
struct CachedGeometry {
    model: PropModel,
    hidden: NodeRangeSet,
    reverse: bool,
    result: Result<Arc<PropGeometry>, ModelError>,
}

/// Stage compiler (03 SC-03-1). Holds caches across compiles: per-prop geometry keyed by
/// `(model, hidden_nodes, reverse)` (03 §5.1) and the previous result (patch `Arc` reuse,
/// fallback when the stage exceeds the hard pixel limit).
#[derive(Debug, Default)]
pub struct StageCompiler {
    prev: Option<Arc<CompiledStage>>,
    geometry: HashMap<u64, Vec<CachedGeometry>>,
}

fn geometry_key(prop: &Prop) -> u64 {
    let mut h = StableHasher::new();
    // Stable JSON of the inputs; equal inputs give equal bytes.
    let bytes =
        serde_json::to_vec(&(&prop.model, &prop.hidden_nodes, prop.reverse)).unwrap_or_default();
    h.bytes(&bytes);
    h.finish()
}

impl StageCompiler {
    /// New compiler with empty caches.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The last compiled stage.
    #[must_use]
    pub fn previous(&self) -> Option<&Arc<CompiledStage>> {
        self.prev.as_ref()
    }

    fn geometry_for(&mut self, prop: &Prop) -> Result<Arc<PropGeometry>, ModelError> {
        let key = geometry_key(prop);
        let bucket = self.geometry.entry(key).or_default();
        if let Some(hit) = bucket.iter().find(|c| {
            c.reverse == prop.reverse && c.hidden == prop.hidden_nodes && c.model == prop.model
        }) {
            return hit.result.clone();
        }
        let result = prop_geometry(prop).map(Arc::new);
        bucket.push(CachedGeometry {
            model: prop.model.clone(),
            hidden: prop.hidden_nodes.clone(),
            reverse: prop.reverse,
            result: result.clone(),
        });
        result
    }

    /// Full compile: geometry → PixelTable → patch. Never fails: invalid parts become
    /// diagnostics and contribute no pixels / dark nodes. When the stage exceeds the hard pixel
    /// limit (`S0001`), the previous table and patch are kept (an empty stage on the first
    /// compile).
    pub fn compile(&mut self, stage: &Stage) -> Arc<CompiledStage> {
        let mut diags: Vec<Diagnostic> = Vec::new();
        let mut geometry: HashMap<EmitterId, Arc<PropGeometry>> = HashMap::new();
        let mut used: HashSet<u64> = HashSet::new();
        for e in effective_emitter_order(stage) {
            let EmitterId::Prop(pid) = e else { continue };
            let Some(prop) = stage.props.get(&pid) else {
                continue;
            };
            used.insert(geometry_key(prop));
            match self.geometry_for(prop) {
                Ok(g) => {
                    geometry.insert(e, g);
                }
                Err(err) => {
                    let (sev, msg) = match &err {
                        ModelError::Unsupported => (
                            Severity::Warning,
                            "this model type is not supported yet".to_owned(),
                        ),
                        ModelError::Invalid { message, .. } => (Severity::Error, message.clone()),
                    };
                    diags.push(
                        Diagnostic::new(
                            sev,
                            err.code(),
                            format!("prop {:?}: {msg}; the prop has no pixels", prop.name),
                        )
                        .with_target(format!("/stage/props/{pid}/model")),
                    );
                }
            }
        }
        // Keep only the geometry this stage uses.
        self.geometry.retain(|k, _| used.contains(k));

        let (table, table_diags) = compile_pixel_table(stage, &geometry);
        let over_limit = table_diags
            .iter()
            .any(|d| d.code == "S0001" && d.is_error());
        diags.extend(table_diags);

        let (rt, patch) = match (&self.prev, over_limit) {
            (Some(prev), true) => (prev.rt.clone(), prev.patch.clone()),
            _ => {
                let (patch, patch_diags) =
                    compile_patch(stage, &table, self.prev.as_ref().map(|p| p.patch.as_ref()));
                diags.extend(patch_diags);
                (Arc::new(StageRt { table }), Arc::new(patch))
            }
        };
        let compiled = Arc::new(CompiledStage {
            rt,
            patch,
            diagnostics: diags.into(),
        });
        self.prev = Some(compiled.clone());
        compiled
    }
}
