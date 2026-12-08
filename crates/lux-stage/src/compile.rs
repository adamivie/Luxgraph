//! Stage compile driver and its product, [`CompiledStage`] (03 §17, errata E4).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lux_core::{Diagnostic, Severity};
use lux_model::doc::stage::{EmitterId, NodeRangeSet, Prop, PropModel, Stage};

use crate::buffer::{BufferTables, build_buffers};
use crate::canvas::{CanvasHistory, CanvasTables, GeometryMap, compile_canvases};
use crate::geometry::{
    ASSET_UNAVAILABLE, AssetSource, ModelError, NoAssets, PropGeometry, prop_geometry_with,
};
use crate::hash::StableHasher;
use crate::knn::{GridMaps, KnnTable, build_grid, build_knn};
use crate::patch::{PatchTable, compile_patch};
use crate::pixel_table::{PixelTable, compile_pixel_table, effective_emitter_order};
use crate::remap::{PixelRemap, build_remap};
use crate::requests::{
    BufferRequest, RequestedBuffers, StageRequests, build_request, build_requests,
};

/// RT-visible stage data (03 §17.1 `StageRt`; M0: CPU PixelTable only).
#[derive(Clone, Debug)]
pub struct StageRt {
    /// The pixel table.
    pub table: PixelTable,
}

/// Everything 03 publishes per epoch as `CompiledShow.stage: Arc<CompiledStage>`.
/// The DMX channel table and surfaces arrive with fixtures (M3).
#[derive(Clone, Debug)]
pub struct CompiledStage {
    /// Pixel table.
    pub rt: Arc<StageRt>,
    /// Patch.
    pub patch: Arc<PatchTable>,
    /// Stage diagnostics.
    pub diagnostics: Arc<[Diagnostic]>,
    /// Per-pixel state remap from the previous compile's table (03 §9.4, M1e). `Some` only
    /// when the topology version changed and a previous table existed. The engine must check
    /// `remap.from` against the *live* table's topology version (a discarded compile in
    /// between makes it stale) and rebuild with [`crate::remap::build_remap`] if it differs.
    pub remap: Option<Arc<PixelRemap>>,
    /// k nearest neighbours per pixel (`k = StageSettings.knn_k`, 03 §9.3).
    pub knn: Arc<KnnTable>,
    /// Uniform grid over the pixels for radius queries.
    pub grid: Arc<GridMaps>,
    /// Buffer tables of every emitter, group and subprop (03 §9).
    pub buffers: Arc<BufferTables>,
    /// Compiled canvases in slot order (03 §10).
    pub canvases: Arc<CanvasTables>,
    /// Generated geometry of every emitter of the table (wire order, prop-local positions
    /// before the prop's transform; 03 §5.1): the source of the preview's `pos_local`,
    /// wire-node and bulb-size data.
    pub geometry: Arc<GeometryMap>,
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
/// fallback when the stage exceeds the hard pixel limit, and the canvas Auto resolution
/// history of 03 L10).
///
/// Only the canvas history changes *results*: every other cache returns exactly what a fresh
/// compiler would. [`StageCompiler::with_canvas_history`] seeds a fresh compiler with a given
/// history so a full compile can be compared with an incremental one.
pub struct StageCompiler {
    prev: Option<Arc<CompiledStage>>,
    seed: CanvasHistory,
    requests: StageRequests,
    geometry: HashMap<u64, Vec<CachedGeometry>>,
    assets: Arc<dyn AssetSource>,
}

impl Default for StageCompiler {
    fn default() -> Self {
        Self {
            prev: None,
            seed: CanvasHistory::new(),
            requests: StageRequests::new(),
            geometry: HashMap::new(),
            assets: Arc::new(NoAssets),
        }
    }
}

impl std::fmt::Debug for StageCompiler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StageCompiler")
            .field("prev", &self.prev.is_some())
            .field("geometry_entries", &self.geometry.len())
            .finish_non_exhaustive()
    }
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

    /// A compiler whose first compile uses `history` as the canvas Auto resolution history
    /// (03 L10) instead of none. Later compiles use their predecessor's, as usual.
    #[must_use]
    pub fn with_canvas_history(mut self, history: CanvasHistory) -> Self {
        self.seed = history;
        self
    }

    /// The canvas history the next compile reads: the previous result's, else the seed.
    #[must_use]
    pub fn canvas_history(&self) -> CanvasHistory {
        self.prev
            .as_ref()
            .map_or_else(|| self.seed.clone(), |p| p.canvases.history())
    }

    /// Replaces the graph programs' requests (03 §17.2 step 5) used by every later compile.
    pub fn set_requests(&mut self, requests: StageRequests) {
        self.requests = requests;
    }

    /// The requests later compiles answer.
    #[must_use]
    pub fn requests(&self) -> &StageRequests {
        &self.requests
    }

    /// Answers a buffer request discovered while graph programs compile (03 §17.2): built at
    /// once over the last compiled table, and remembered so every later compile carries it in
    /// [`BufferTables::requested`](crate::buffer::BufferTables::requested). `None` before the
    /// first compile or for an unknown target (`S0141` in `diags`).
    pub fn ensure(
        &mut self,
        stage: &Stage,
        request: BufferRequest,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<RequestedBuffers> {
        self.requests.request_buffer(request);
        let prev = self.prev.as_ref()?;
        if let Some(done) = prev.buffers.requested(&request) {
            return Some(done.clone());
        }
        build_request(stage, prev.table(), &request, diags)
    }

    /// Sets the asset store used by asset-backed models (meshes, `.lxpts` point clouds).
    /// Results that failed because an asset was unavailable are never cached.
    pub fn set_assets(&mut self, assets: Arc<dyn AssetSource>) {
        self.assets = assets;
        self.geometry.retain(|_, v| {
            v.retain(|c| !matches!(&c.result, Err(ModelError::Invalid { code, .. }) if *code == ASSET_UNAVAILABLE));
            !v.is_empty()
        });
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
        let result = prop_geometry_with(prop, self.assets.as_ref()).map(Arc::new);
        if matches!(&result, Err(ModelError::Invalid { code, .. }) if *code == ASSET_UNAVAILABLE) {
            // The asset may arrive later (import in progress): retry on the next compile.
            return result;
        }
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

        let geometry_published = match (&self.prev, over_limit) {
            (Some(prev), true) => prev.geometry.clone(),
            _ => Arc::new(geometry.clone()),
        };
        let (rt, patch) = match (&self.prev, over_limit) {
            (Some(prev), true) => (prev.rt.clone(), prev.patch.clone()),
            _ => {
                let (patch, patch_diags) =
                    compile_patch(stage, &table, self.prev.as_ref().map(|p| p.patch.as_ref()));
                diags.extend(patch_diags);
                // Every controller unchanged (shared `Arc`s): keep the previous table `Arc`.
                let patch = match &self.prev {
                    Some(prev)
                        if prev.patch.controllers.len() == patch.controllers.len()
                            && prev
                                .patch
                                .controllers
                                .iter()
                                .zip(patch.controllers.iter())
                                .all(|(a, b)| Arc::ptr_eq(a, b)) =>
                    {
                        prev.patch.clone()
                    }
                    _ => Arc::new(patch),
                };
                (Arc::new(StageRt { table }), patch)
            }
        };
        let remap = match &self.prev {
            Some(prev) if prev.rt.table.topo_version != rt.table.topo_version => {
                Some(Arc::new(build_remap(&prev.rt.table, &rt.table)))
            }
            _ => None,
        };
        // Derived tables follow the published table (the previous one when over the limit).
        let reuse = self
            .prev
            .as_ref()
            .filter(|p| Arc::ptr_eq(&p.rt, &rt))
            .cloned();
        let (knn, grid, buffers, canvases) = match reuse {
            Some(p) => (
                p.knn.clone(),
                p.grid.clone(),
                p.buffers.clone(),
                p.canvases.clone(),
            ),
            None => {
                let table = &rt.table;
                let k = crate::requests::knn_k(stage, &self.requests, &mut diags);
                let knn = build_knn(table, k);
                let grid = build_grid(table, &knn);
                let mut buffers = build_buffers(stage, table);
                buffers.requested = build_requests(stage, table, &self.requests, &mut diags);
                let canvases =
                    compile_canvases(stage, table, &self.canvas_history(), &geometry, &mut diags);
                (
                    Arc::new(knn),
                    Arc::new(grid),
                    Arc::new(buffers),
                    Arc::new(canvases),
                )
            }
        };
        let compiled = Arc::new(CompiledStage {
            rt,
            patch,
            diagnostics: diags.into(),
            remap,
            knn,
            grid,
            buffers,
            canvases,
            geometry: geometry_published,
        });
        self.prev = Some(compiled.clone());
        compiled
    }
}
