//! User WGSL shader nodes (02 §10, M1c-B1).
//!
//! A shader node's type ref is `user.shader:<sha256(source)>`; its WGSL is the node's
//! `source` param. [`prepare`] reflects a source ([`reflect`]: directives, naga parse +
//! validate, flavour, params struct, inputs, `LuxCtx` mask, `lux_load` classification), builds
//! the shared [`ShaderTemplate`] ([`rewrite`]: params store, IR loop guards, compaction,
//! re-validation, probe emission) and caches the resulting [`ShaderNodeType`]. Templates are
//! cached by *semantic* hash (directive lines blanked), so a directive-only edit reuses the
//! template, emits identical WGSL and hits the GPU pipeline cache.
//!
//! Flavours (02 §10.1): Field and Pixel shaders are kernel nodes ([`lower`]) that fuse into
//! GPU kernels (an opaque Pixel shader — one with neighbour `lux_load`s — gets its own
//! kernel); Image shaders are render passes (`Step::ShaderImage`, `raster::ImagePass`);
//! Compute shaders are reflected but not executable in M1 (`E0706`).
//!
//! Backends (M1c-B1 §5): shader nodes are GPU-only ([`NodeType::backends`]). On the CPU
//! backend the compiler reports `E0501` and the node renders black.
//!
//! Device-loss guard (§7.2): the engine marks shader types suspected of losing the GPU with
//! [`set_suspect`]; suspect shaders build black with `W0704` until re-enabled. The
//! [`suspect_generation`] is part of the engine's compile cache key.
//!
//! Deviation (M1d-interfaces D6): 02 §2 places the naga glue in `lux-render`; it lives here
//! because reflection is compile-side and runs without a GPU device.

pub mod directives;
pub mod emit;
pub mod loop_guard;
pub mod lower;
pub mod prelude;
pub mod prelude_ref;
pub mod reflect;
pub mod rewrite;
pub mod source_map;
pub mod template;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{
    Elem, ErrorPolicy, Graph, ParamKey, PortType, PortTypeSpec, SHADER_FILE_PARAM,
    SHADER_SOURCE_PARAM, SHADER_TYPE_PREFIX,
};
use smol_str::SmolStr;

pub use template::{
    CtxField, CtxMask, Flavour, ImageShaderNode, MemberType, ParamMember, ShaderBuilt,
    ShaderTemplate,
};

use crate::registry::{
    BackendSet, BuildRequest, BuiltNode, Category, CheckCx, NodeDescriptor, NodeType, ParamCurve,
    ParamDescriptor, ParamKind, ParamUi, PortDescriptor, Unit,
};
use directives::{DefaultVal, PType, ParamDirective};
use reflect::{ReflectedMember, Reflection};

/// Interns an identifier as `&'static str` (bounded by the distinct identifiers seen).
fn intern(s: &str) -> &'static str {
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashSet::new()));
    let mut g = match pool.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some(v) = g.get(s) {
        return v;
    }
    let v: &'static str = Box::leak(s.to_owned().into_boxed_str());
    g.insert(v);
    v
}

/// A shader that does not reflect: its diagnostics (`E0701` with spans, plus warnings).
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderError(pub Vec<Diagnostic>);

impl std::fmt::Display for ShaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut first = true;
        for d in self.0.iter().filter(|d| d.is_error()) {
            if !first {
                f.write_str("; ")?;
            }
            first = false;
            write!(f, "{}", d.message)?;
            if let Some(s) = d.span.as_deref() {
                write!(f, " [{}:{}]", s.line, s.col)?;
            }
        }
        if first {
            f.write_str("shader rejected")?;
        }
        Ok(())
    }
}

impl std::error::Error for ShaderError {}

/// Node type ref of a shader source: `user.shader:` + the lowercase hex sha256 of the text.
#[must_use]
pub fn shader_type_ref(src: &str) -> String {
    use std::fmt::Write as _;
    let digest = <sha2::Sha256 as sha2::Digest>::digest(src.as_bytes());
    let mut out = String::with_capacity(SHADER_TYPE_PREFIX.len() + 64);
    out.push_str(SHADER_TYPE_PREFIX);
    for b in &digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Reserved param keys of shader nodes (not usable as params struct members).
const RESERVED: [&str; 4] = [SHADER_SOURCE_PARAM, SHADER_FILE_PARAM, "width", "height"];

/// A registered shader node type (one per distinct source text).
#[derive(Clone, Debug)]
pub struct ShaderNodeType {
    /// sha256 of the source text (the hex form is the type ref suffix).
    pub hash: [u8; 32],
    /// sha256 of the source with directive lines blanked (template / pipeline identity).
    pub semantic_hash: [u8; 32],
    /// Flavour.
    pub flavour: Flavour,
    /// Executable template (`None` for Compute).
    pub template: Option<Arc<ShaderTemplate>>,
    /// Non-error reflection diagnostics (`W0703`, `I0705`), reported by `check`.
    pub notes: Vec<Diagnostic>,
    /// Image output size from `lux.output … size(W, H)`.
    pub image_size: (u32, u32),
    descriptor: NodeDescriptor,
    first_param: Option<SmolStr>,
}

fn num_default(d: Option<&DefaultVal>) -> f64 {
    match d {
        Some(DefaultVal::Num(v)) => *v,
        Some(DefaultVal::Bool(b)) => f64::from(u8::from(*b)),
        _ => 0.0,
    }
}

fn to_i32(v: f64) -> i32 {
    v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn param_kind(m: &ReflectedMember, d: Option<&ParamDirective>) -> (ParamKind, bool) {
    let def = d.and_then(|d| d.default.as_ref());
    let range = d.and_then(|d| d.range);
    let unit = d.map_or(Unit::None, |d| d.unit);
    match &m.ptype {
        PType::F32 => (
            ParamKind::Float {
                min: range.map_or(f32::MIN, |r| r.0 as f32),
                max: range.map_or(f32::MAX, |r| r.1 as f32),
                default: num_default(def) as f32,
                unit,
            },
            true,
        ),
        PType::I32 => (
            ParamKind::Int {
                min: range.map_or(i32::MIN, |r| to_i32(r.0)),
                max: range.map_or(i32::MAX, |r| to_i32(r.1)),
                default: to_i32(num_default(def)),
            },
            true,
        ),
        PType::U32 => (
            ParamKind::Int {
                min: range.map_or(0, |r| to_i32(r.0).max(0)),
                max: range.map_or(i32::MAX, |r| to_i32(r.1).max(0)),
                default: to_i32(num_default(def)).max(0),
            },
            true,
        ),
        PType::Bool => (
            ParamKind::Bool {
                default: num_default(def) != 0.0,
            },
            false,
        ),
        PType::Enum(opts) => {
            let options: Vec<(&'static str, &'static str)> =
                opts.iter().map(|o| (intern(o), intern(o))).collect();
            let default = match def {
                Some(DefaultVal::Ident(s)) => opts.iter().position(|o| o == s).unwrap_or(0) as u32,
                Some(DefaultVal::Num(v)) => *v as u32,
                _ => 0,
            };
            (
                ParamKind::Enum {
                    options: Box::leak(options.into_boxed_slice()),
                    default,
                },
                false,
            )
        }
        PType::Color => {
            // `(r, g, b[, a])` / `#rrggbb[aa]`; the WGSL vec4 carries RGBW (W = 0 default).
            let c = match def {
                Some(DefaultVal::Hex(c)) => *c,
                Some(DefaultVal::Tuple(t)) => [
                    t.first().copied().unwrap_or(0.0) as f32,
                    t.get(1).copied().unwrap_or(0.0) as f32,
                    t.get(2).copied().unwrap_or(0.0) as f32,
                    t.get(3).copied().unwrap_or(1.0) as f32,
                ],
                _ => [0.0, 0.0, 0.0, 1.0],
            };
            (
                ParamKind::Color {
                    default: LinColor {
                        r: c[0],
                        g: c[1],
                        b: c[2],
                        w: 0.0,
                        a: c[3],
                    },
                },
                true,
            )
        }
        PType::Vec(n) => {
            let mut v = [0.0f32; 4];
            match def {
                Some(DefaultVal::Tuple(t)) => {
                    for (k, x) in t.iter().take(4).enumerate() {
                        v[k] = *x as f32;
                    }
                }
                Some(DefaultVal::Num(x)) => v = [*x as f32; 4],
                _ => {}
            }
            (
                ParamKind::Vec {
                    n: *n,
                    default: v,
                    unit,
                },
                true,
            )
        }
    }
}

impl ShaderNodeType {
    /// Reflects `src` and builds the node type (`ty` = [`shader_type_ref`]).
    ///
    /// # Errors
    /// [`ShaderError`] (`E0701` diagnostics with spans).
    pub fn from_source(src: &str) -> Result<Self, ShaderError> {
        let r = reflect::reflect(src).map_err(ShaderError)?;
        let semantic_hash = directives::semantic_hash(src);
        let mut errors = Vec::new();
        for m in &r.members {
            if RESERVED.contains(&m.name.as_str()) {
                errors.push(Diagnostic::error(
                    "E0701",
                    format!(
                        "params member name '{}' is reserved by shader nodes",
                        m.name
                    ),
                ));
            }
        }
        if !errors.is_empty() {
            return Err(ShaderError(errors));
        }
        let template = if r.flavour == Flavour::Compute {
            None
        } else {
            Some(template_cached(src, &r, semantic_hash).map_err(ShaderError)?)
        };
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&<sha2::Sha256 as sha2::Digest>::digest(src.as_bytes()));
        let image_size = r
            .directives
            .outputs
            .first()
            .and_then(|o| o.size)
            .unwrap_or((
                directives::DEFAULT_IMAGE_SIZE,
                directives::DEFAULT_IMAGE_SIZE,
            ));
        let descriptor = descriptor(src, &r, image_size);
        Ok(Self {
            hash,
            semantic_hash,
            flavour: r.flavour,
            template,
            notes: r.notes.clone(),
            image_size,
            descriptor,
            first_param: r.members.first().map(|m| m.name.clone()),
        })
    }
}

fn descriptor(src: &str, r: &Reflection, image_size: (u32, u32)) -> NodeDescriptor {
    let category = match (r.flavour, r.frames.is_empty()) {
        (Flavour::Field, _) => Category::Field,
        (Flavour::Pixel, true) | (Flavour::Image, _) => Category::Generator,
        _ => Category::Filter,
    };
    let text = |key: &'static str, label: &'static str, doc: &'static str| ParamDescriptor {
        ui: ParamUi::DEFAULT,
        key,
        label,
        kind: ParamKind::Text { default: "" },
        modulatable: false,
        doc,
    };
    let mut params = vec![
        text(
            SHADER_SOURCE_PARAM,
            "Source",
            "WGSL source of the shader (02 §10).",
        ),
        text(
            SHADER_FILE_PARAM,
            "File",
            "WGSL file the source is reloaded from when it changes (02 §10.4).",
        ),
    ];
    for m in &r.members {
        let d = r.directives.param(&m.name);
        let (kind, modulatable) = param_kind(m, d);
        params.push(ParamDescriptor {
            ui: ParamUi {
                curve: d.map_or(ParamCurve::Linear, |d| d.curve),
            },
            key: intern(&m.name),
            label: intern(d.and_then(|d| d.label.as_deref()).unwrap_or(&m.name)),
            kind,
            modulatable,
            doc: intern(d.and_then(|d| d.doc.as_deref()).unwrap_or("")),
        });
    }
    if r.flavour == Flavour::Image {
        for (key, label, v) in [
            ("width", "Width", image_size.0),
            ("height", "Height", image_size.1),
        ] {
            params.push(ParamDescriptor {
                ui: ParamUi::DEFAULT,
                key,
                label,
                kind: ParamKind::Int {
                    min: 1,
                    max: i32::MAX,
                    default: i32::try_from(v).unwrap_or(i32::MAX),
                },
                modulatable: false,
                doc: "Output texture size in texels (02 §10.3 lux.output size).",
            });
        }
    }
    let port = |key: &str, ty: PortType| PortDescriptor {
        key: intern(key),
        label: intern(key),
        ty: PortTypeSpec::Exact(ty),
        required: false,
    };
    let mut inputs = Vec::new();
    if r.flavour == Flavour::Pixel {
        inputs.extend(r.frames.iter().map(|f| port(f, PortType::Frame)));
    }
    inputs.extend(r.textures.iter().map(|t| port(t, PortType::Texture)));
    let out_ty = match r.flavour {
        Flavour::Field if r.scalar_out => PortType::Field(Elem::Scalar),
        Flavour::Field => PortType::Field(Elem::Color),
        Flavour::Image => PortType::Texture,
        Flavour::Pixel | Flavour::Compute => PortType::Frame,
    };
    let out_name = r
        .directives
        .outputs
        .first()
        .map_or("out", |o| intern(&o.name));
    NodeDescriptor {
        ty: intern(&shader_type_ref(src)),
        category,
        label: intern(r.directives.node.name.as_deref().unwrap_or("Shader")),
        doc: intern(
            r.directives
                .node
                .doc
                .as_deref()
                .unwrap_or("User WGSL shader node (02 §10)."),
        ),
        inputs: Cow::Owned(inputs),
        outputs: Cow::Owned(vec![PortDescriptor {
            key: out_name,
            label: if out_name == "out" { "Out" } else { out_name },
            ty: PortTypeSpec::Exact(out_ty),
            required: false,
        }]),
        params: Cow::Owned(params),
        default_on_error: ErrorPolicy::default(),
        deterministic: true,
    }
}

impl NodeType for ShaderNodeType {
    fn descriptor(&self) -> &NodeDescriptor {
        &self.descriptor
    }

    fn backends(&self) -> BackendSet {
        BackendSet::GPU
    }

    fn check(&self, _cx: &CheckCx<'_>) -> Vec<Diagnostic> {
        let mut out = self.notes.clone();
        if self.flavour == Flavour::Compute {
            out.push(e0706());
        }
        if is_suspect(&self.semantic_hash) {
            out.push(w0704());
        }
        out
    }

    fn build(&self, req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
        let Some(t) = &self.template else {
            return Err(e0706());
        };
        if is_suspect(&self.semantic_hash) {
            return Err(w0704());
        }
        let n_frames = if t.flavour == Flavour::Pixel {
            t.frames.len()
        } else {
            0
        };
        match t.flavour {
            Flavour::Field | Flavour::Pixel => {
                Ok(BuiltNode::Kernel(Box::new(lower::ShaderKernelNode {
                    template: Arc::clone(t),
                    frame_ports: (0..n_frames).collect(),
                    texture_ports: (n_frames..n_frames + t.textures.len()).collect(),
                    first_param: self.first_param.clone(),
                    tables: lower::CtxTables::build(t, req.stage.table()),
                })))
            }
            Flavour::Image => {
                let dim = |k: &str| req.params.index(k).max(1);
                Ok(BuiltNode::Shader(ShaderBuilt::Image(ImageShaderNode {
                    template: Arc::clone(t),
                    width: dim("width"),
                    height: dim("height"),
                    param_local: self
                        .first_param
                        .as_deref()
                        .and_then(|k| req.params.offset(k))
                        .unwrap_or(0),
                    derived: 0,
                })))
            }
            Flavour::Compute => Err(e0706()),
        }
    }
}

fn e0706() -> Diagnostic {
    Diagnostic::error("E0706", "compute flavour not executable in M1")
}

fn w0704() -> Diagnostic {
    Diagnostic::warning(
        "W0704",
        "shader suspected of losing the GPU; enable with shader.enable",
    )
}

// ---- caches ----

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn template_cache() -> &'static Mutex<HashMap<[u8; 32], Arc<ShaderTemplate>>> {
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], Arc<ShaderTemplate>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The template of semantic hash `hash`, built once. Two sources with the same semantic hash
/// differ only in directive lines; the template depends on directives only through the loop
/// limits, the frame names and param kinds, which are part of the cache identity below.
fn template_cached(
    src: &str,
    r: &Reflection,
    hash: [u8; 32],
) -> Result<Arc<ShaderTemplate>, Vec<Diagnostic>> {
    if let Some(t) = lock(template_cache()).get(&hash).cloned()
        && t.loop_limit == r.directives.node.loop_limit
        && t.loop_budget == r.directives.node.loop_budget
        && *t.frames == *r.frames
    {
        return Ok(t);
    }
    let t = rewrite::build(src, r, hash)?;
    lock(template_cache()).insert(hash, Arc::clone(&t));
    Ok(t)
}

fn shader_cache() -> &'static Mutex<HashMap<&'static str, Arc<ShaderNodeType>>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<ShaderNodeType>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reflects `src` (cached by its type ref) and makes its node type known to [`cached`]. The
/// command layer calls this to validate a shader edit before it enters the document, so an
/// invalid edit is rejected and the last good source keeps rendering (02 §10.4). Compile /
/// command thread only, never Render.
///
/// # Errors
/// [`ShaderError`].
pub fn prepare(src: &str) -> Result<Arc<ShaderNodeType>, ShaderError> {
    let ty = shader_type_ref(src);
    if let Some(t) = cached(&ty) {
        return Ok(t);
    }
    let t = Arc::new(ShaderNodeType::from_source(src)?);
    lock(shader_cache()).insert(t.descriptor.ty, Arc::clone(&t));
    Ok(t)
}

/// The shader node type registered by [`prepare`] under type ref `ty`.
#[must_use]
pub fn cached(ty: &str) -> Option<Arc<ShaderNodeType>> {
    lock(shader_cache()).get(ty).cloned()
}

/// Number of prepared shader node types held by the cache.
#[must_use]
pub fn cached_len() -> usize {
    lock(shader_cache()).len()
}

/// The shader type refs (`user.shader:…`) used anywhere in `graphs`, inline subgraph content
/// included.
#[must_use]
pub fn shader_type_refs<'a>(graphs: impl IntoIterator<Item = &'a Graph>) -> HashSet<String> {
    fn walk(g: &Graph, out: &mut HashSet<String>) {
        for n in g.nodes.values() {
            if n.ty.0.starts_with(SHADER_TYPE_PREFIX) {
                out.insert(n.ty.0.to_string());
            }
            if let Some(inner) = n.subgraph.as_ref().and_then(|s| s.inline()) {
                walk(inner, out);
            }
        }
    }
    let mut out = HashSet::new();
    for g in graphs {
        walk(g, &mut out);
    }
    out
}

/// Drops the prepared shader types whose type ref `keep` rejects, and the templates no
/// remaining type uses (M1c-B1 audit: every hot-reload save prepares a new type of ~40 KB,
/// so a long live-coding session would otherwise grow without bound). Compiled programs keep
/// their own `Arc`s, and a dropped type is simply prepared again from its source when a
/// document uses it later (undo, reopen), so this only trades memory for a re-reflection.
/// Compile / command thread only. Returns the number of types dropped.
pub fn retain_types(keep: impl Fn(&str) -> bool) -> usize {
    let (dropped, live): (usize, HashSet<[u8; 32]>) = {
        let mut c = lock(shader_cache());
        let before = c.len();
        c.retain(|ty, _| keep(ty));
        (
            before - c.len(),
            c.values().map(|t| t.semantic_hash).collect(),
        )
    };
    lock(template_cache()).retain(|h, _| live.contains(h));
    dropped
}

/// Result of [`reflect_source`] (`shader.reflect`).
#[derive(Clone, Debug)]
pub struct ReflectReport {
    /// Type ref (`None` when the source does not reflect).
    pub ty: Option<String>,
    /// The node type (when it reflects).
    pub node_type: Option<Arc<ShaderNodeType>>,
    /// Every diagnostic, with spans.
    pub diagnostics: Vec<Diagnostic>,
}

/// Reflects `src` without mutating anything but the caches (`shader.reflect`).
#[must_use]
pub fn reflect_source(src: &str) -> ReflectReport {
    match prepare(src) {
        Ok(t) => {
            let mut diagnostics = t.notes.clone();
            if t.flavour == Flavour::Compute {
                diagnostics.push(e0706());
            }
            ReflectReport {
                ty: Some(t.descriptor.ty.to_owned()),
                node_type: Some(t),
                diagnostics,
            }
        }
        Err(e) => ReflectReport {
            ty: None,
            node_type: None,
            diagnostics: e.0,
        },
    }
}

/// The node types of the shader nodes of `graph` (`user.shader:` types whose `source`
/// reflects to that type), plus `E0701` for sources that do not reflect and for types that do
/// not match their source. Used by [`crate::NodeRegistry::with_shader_nodes`].
#[must_use]
pub fn shader_types_of(graph: &Graph) -> (Vec<Arc<ShaderNodeType>>, Vec<Diagnostic>) {
    let mut types: Vec<Arc<ShaderNodeType>> = Vec::new();
    let mut diags = Vec::new();
    for n in graph.nodes.values() {
        if !n.ty.0.starts_with(SHADER_TYPE_PREFIX)
            || types.iter().any(|t| t.descriptor.ty == n.ty.0.as_str())
        {
            continue;
        }
        let target = format!("/graphs/{}/nodes/{}", graph.id, n.id);
        let Some(src) = n
            .params
            .get(&ParamKey(SHADER_SOURCE_PARAM.into()))
            .and_then(|v| v.0.as_str())
        else {
            diags.push(
                Diagnostic::error("E0701", "shader node has no `source` param").with_target(target),
            );
            continue;
        };
        match prepare(src) {
            Ok(t) if t.descriptor.ty == n.ty.0.as_str() => types.push(t),
            Ok(t) => diags.push(
                Diagnostic::error(
                    "E0701",
                    format!(
                        "shader type {} does not match its source ({})",
                        n.ty.0, t.descriptor.ty
                    ),
                )
                .with_target(target),
            ),
            Err(e) => diags.extend(e.0.into_iter().map(|d| d.with_target(target.clone()))),
        }
    }
    (types, diags)
}

// ---- device-loss suspects (§7.2) ----

fn suspects() -> &'static Mutex<HashSet<[u8; 32]>> {
    static SET: OnceLock<Mutex<HashSet<[u8; 32]>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

static SUSPECT_GEN: AtomicU64 = AtomicU64::new(0);

/// Marks (or clears) semantic hash `hash` as suspected of losing the GPU (engine shader
/// guard). Suspect shaders build black with `W0704`.
pub fn set_suspect(hash: [u8; 32], suspect: bool) {
    let changed = {
        let mut s = lock(suspects());
        if suspect {
            s.insert(hash)
        } else {
            s.remove(&hash)
        }
    };
    if changed {
        SUSPECT_GEN.fetch_add(1, Ordering::AcqRel);
    }
}

/// True if `hash` is suspect.
#[must_use]
pub fn is_suspect(hash: &[u8; 32]) -> bool {
    lock(suspects()).contains(hash)
}

/// Changes on every suspect-set change (part of the engine's compile cache key).
#[must_use]
pub fn suspect_generation() -> u64 {
    SUSPECT_GEN.load(Ordering::Acquire)
}

/// Lowercase hex of a hash.
#[must_use]
pub fn hex(hash: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(64);
    for b in hash {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests;
