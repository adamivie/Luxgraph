//! User WGSL shader nodes (02 §10): `Field`, `Pixel`, `Image` and `Compute` shaders written in
//! WGSL with `//! @param` / `//! @input` / `//! @output` directives.
//!
//! Compile path: [`parse_directives`] → [`reflect`] (naga `wgsl-in` front end + validator, so a
//! bad shader is an `E0701` diagnostic at compile time, never a GPU validation error at run
//! time) → a [`ShaderNodeType`] registered as an ordinary `NodeType` whose ports and params come
//! from the reflection ([`ShaderNodeType`], type ref [`shader_type_ref`]). The compiler
//! registers the shader types of each graph it compiles from their `source` params
//! (`NodeRegistry::with_shader_nodes`), so a source edit is a new type picked up by the next
//! compile. There is no CPU interpreter for user WGSL in M1: a shader node outputs transparent
//! black and raises `W0702` (deliberate deviation, M1d-interfaces V4).
//! `Image`/`Compute` shaders are `GpuPass` nodes.
//!
//! Deviation: 02 §2 places the naga glue in `lux-render`; it lives here because reflection is
//! compile-side and must run without a GPU device (M1d-interfaces D6).
//!
//! **Directives.** `//! @kind field`, `//! @param gain: f32 = 0.5 [0, 2]` (types `f32`, `i32`,
//! `bool`, `color`, `vec2`..`vec4`), `//! @input src: texture` (`frame`, `field`, `texture`,
//! `scalar`, `color`), `//! @output out: texture 512x512`, `//! @loop_guard 4096`. Other `//!`
//! lines are documentation.
//!
//! **Loop guard (02 §10.4).** Every `loop`, `for` and `while` body gets
//! `lx_guard += 1u; if (lx_guard > N) { break; }` at its start (`N` from `@loop_guard`,
//! default [`DEFAULT_LOOP_GUARD`]), with `var<private> lx_guard: u32` declared once, so a user
//! shader cannot hang the GPU. The rewritten text is re-validated.
//!
//! Descriptor strings are `&'static str` (the registry's descriptor type); keys parsed from
//! shaders are interned once per distinct text, so re-parsing a shader does not grow memory.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use std::borrow::Cow;

use lux_core::Diagnostic;
use lux_model::doc::graph::{
    Elem, ErrorPolicy, Graph, ParamKey, PortType, PortTypeSpec, SHADER_FILE_PARAM,
    SHADER_SOURCE_PARAM, SHADER_TYPE_PREFIX,
};
use smol_str::SmolStr;
use thiserror::Error;

use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeType, ParamDescriptor, ParamKind,
    PortDescriptor, Unit,
};

/// Loop-guard iteration limit when the shader declares none.
pub const DEFAULT_LOOP_GUARD: u32 = 1024;

/// Interns a parsed identifier as `&'static str` (bounded by the distinct identifiers seen).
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

/// Shader node flavour (02 §10.1).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShaderKind {
    /// `fn field(p: vec3<f32>, ctx: Ctx) -> vec4<f32>`: a lazy `Field(Color)`.
    Field,
    /// `fn pixel(px: PixelCtx, ctx: Ctx) -> vec4<f32>`: a `PixelSignal(Color)`.
    Pixel,
    /// Fragment-style texture shader producing a `Texture` (ISF-like).
    Image,
    /// Free compute shader over declared buffers/textures.
    Compute,
}

/// One parsed directive line.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Directive {
    /// `//! @kind field|pixel|image|compute`.
    Kind(ShaderKind),
    /// `//! @param name: f32 = 0.5 [0, 1]` etc.
    Param(ParamDescriptor),
    /// `//! @input name: texture`.
    Input(PortDescriptor),
    /// `//! @output name: texture 512x512`.
    Output(PortDescriptor),
    /// `//! @loop_guard 1024` (max loop iterations injected by the loop guard, 02 §10.4).
    LoopGuard(u32),
}

/// Result of reflecting a shader.
#[derive(Clone, Debug, PartialEq)]
pub struct ShaderReflection {
    /// Flavour.
    pub kind: ShaderKind,
    /// Params in declaration order (become `ParamBlock` fields in group 0).
    pub params: Box<[ParamDescriptor]>,
    /// Input ports.
    pub inputs: Box<[PortDescriptor]>,
    /// Output ports.
    pub outputs: Box<[PortDescriptor]>,
    /// WGSL after loop-guard injection and binding renumbering to the kernel ABI.
    pub rewritten: String,
}

/// Shader errors (`E0701` with a line/column).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ShaderError {
    /// Malformed directive.
    #[error("line {line}: bad directive: {msg}")]
    Directive {
        /// 1-based line.
        line: u32,
        /// Message.
        msg: SmolStr,
    },
    /// naga parse error.
    #[error("WGSL parse error at {line}:{col}: {msg}")]
    Parse {
        /// 1-based line.
        line: u32,
        /// 1-based column.
        col: u32,
        /// Message.
        msg: String,
    },
    /// naga validation error.
    #[error("WGSL validation error: {0}")]
    Validate(String),
    /// Entry point signature does not match the declared kind.
    #[error("entry point does not match @kind {kind:?}: expected {expected}")]
    Signature {
        /// Kind.
        kind: ShaderKind,
        /// Expected signature text.
        expected: &'static str,
    },
    /// Port type a shader cannot produce or consume.
    #[error("unsupported port type {0:?}")]
    PortType(PortType),
}

/// Parse the `//!` directive header.
///
/// # Errors
/// [`ShaderError::Directive`].
pub fn parse_directives(src: &str) -> Result<Vec<Directive>, ShaderError> {
    let mut out = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let line = u32::try_from(i + 1).unwrap_or(u32::MAX);
        let Some(rest) = raw.trim_start().strip_prefix("//!") else {
            continue;
        };
        let rest = rest.trim();
        let Some(rest) = rest.strip_prefix('@') else {
            continue;
        };
        let err = |msg: &str| ShaderError::Directive {
            line,
            msg: SmolStr::new(msg),
        };
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let args = args.trim();
        out.push(match name {
            "kind" => Directive::Kind(match args {
                "field" => ShaderKind::Field,
                "pixel" => ShaderKind::Pixel,
                "image" => ShaderKind::Image,
                "compute" => ShaderKind::Compute,
                _ => return Err(err("expected field | pixel | image | compute")),
            }),
            "param" => Directive::Param(parse_param(args).map_err(|m| err(&m))?),
            "input" | "output" => {
                let (key, ty) = args
                    .split_once(':')
                    .ok_or_else(|| err("expected `name: type`"))?;
                let key = ident(key.trim()).ok_or_else(|| err("bad port name"))?;
                let ty = ty.split_whitespace().next().unwrap_or("");
                let ty = match ty {
                    "texture" => PortType::Texture,
                    "frame" => PortType::Frame,
                    "field" => PortType::Field(Elem::Color),
                    "scalar" => PortType::Scalar,
                    "color" => PortType::Color,
                    _ => return Err(err("expected texture | frame | field | scalar | color")),
                };
                let p = PortDescriptor {
                    key,
                    label: key,
                    ty: PortTypeSpec::Exact(ty),
                    required: false,
                };
                if name == "input" {
                    Directive::Input(p)
                } else {
                    Directive::Output(p)
                }
            }
            "loop_guard" => Directive::LoopGuard(
                args.parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| err("expected a positive iteration count"))?,
            ),
            _ => return Err(err("unknown directive")),
        });
    }
    Ok(out)
}

/// `[a-z][a-z0-9_]*`, interned.
fn ident(s: &str) -> Option<&'static str> {
    let ok = s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    ok.then(|| intern(s))
}

/// `name: ty = default [min, max]`.
fn parse_param(args: &str) -> Result<ParamDescriptor, String> {
    let (key, rest) = args.split_once(':').ok_or("expected `name: type`")?;
    let key = ident(key.trim()).ok_or("bad param name")?;
    let (ty_def, range) = match rest.split_once('[') {
        Some((a, b)) => (a, Some(b.trim_end().trim_end_matches(']'))),
        None => (rest, None),
    };
    let (ty, def) = match ty_def.split_once('=') {
        Some((t, d)) => (t.trim(), Some(d.trim())),
        None => (ty_def.trim(), None),
    };
    let nums = |s: &str| -> Result<Vec<f32>, String> {
        s.split(',')
            .map(|x| x.trim().trim_matches(|c| c == '(' || c == ')'))
            .filter(|x| !x.is_empty())
            .map(|x| x.parse::<f32>().map_err(|_| format!("bad number {x:?}")))
            .collect()
    };
    let range = range.map(nums).transpose()?;
    let kind = match ty {
        "f32" => {
            let (min, max) = match range.as_deref() {
                Some([a, b]) => (*a, *b),
                None => (0.0, 1.0),
                _ => return Err("range must be [min, max]".into()),
            };
            let default = def
                .map(str::parse::<f32>)
                .transpose()
                .map_err(|_| "bad default")?;
            ParamKind::Float {
                min,
                max,
                default: default.unwrap_or(min).clamp(min.min(max), max.max(min)),
                unit: Unit::None,
            }
        }
        "i32" => {
            let (min, max) = match range.as_deref() {
                Some([a, b]) => (*a as i32, *b as i32),
                None => (0, 100),
                _ => return Err("range must be [min, max]".into()),
            };
            let default = def
                .map(str::parse::<i32>)
                .transpose()
                .map_err(|_| "bad default")?;
            ParamKind::Int {
                min,
                max,
                default: default.unwrap_or(min),
            }
        }
        "bool" => ParamKind::Bool {
            default: def == Some("true"),
        },
        "color" | "vec2" | "vec3" | "vec4" => {
            let mut d = [0.0f32; 4];
            if let Some(def) = def {
                for (k, v) in nums(def)?.into_iter().take(4).enumerate() {
                    d[k] = v;
                }
            }
            if ty == "color" {
                ParamKind::Color {
                    default: lux_core::LinColor {
                        a: if def.is_some() { d[3] } else { 1.0 },
                        ..lux_core::LinColor::rgb(d[0], d[1], d[2])
                    },
                }
            } else {
                ParamKind::Vec {
                    n: ty[3..].parse().unwrap_or(4),
                    default: d,
                    unit: Unit::None,
                }
            }
        }
        _ => return Err(format!("unsupported param type {ty:?}")),
    };
    Ok(ParamDescriptor {
        ui: crate::registry::ParamUi::DEFAULT,
        key,
        label: key,
        kind,
        modulatable: true,
        doc: "",
    })
}

/// Inserts the loop guard at the start of every `loop` / `for` / `while` body.
fn inject_loop_guard(src: &str, limit: u32) -> String {
    let guard = format!(" lx_guard += 1u; if (lx_guard > {limit}u) {{ break; }}");
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 256);
    out.push_str("var<private> lx_guard: u32 = 0u;\n");
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    let mut pending = false;
    let mut depth = 0i32;
    let mut in_comment = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if b == b'\n' {
                in_comment = false;
            }
            out.push(char::from(b));
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            in_comment = true;
            out.push('/');
            i += 1;
            continue;
        }
        if !pending && (i == 0 || !is_ident(bytes[i - 1])) {
            for kw in ["loop", "for", "while"] {
                let end = i + kw.len();
                if src.get(i..end) == Some(kw) && bytes.get(end).is_none_or(|c| !is_ident(*c)) {
                    pending = true;
                    depth = 0;
                }
            }
        }
        if pending {
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'{' if depth == 0 => {
                    out.push('{');
                    out.push_str(&guard);
                    pending = false;
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        // Copy one UTF-8 char.
        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&src[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn parse_and_validate(src: &str) -> Result<naga::Module, ShaderError> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| {
        let loc = e.location(src);
        ShaderError::Parse {
            line: loc.map_or(0, |l| l.line_number),
            col: loc.map_or(0, |l| l.line_position),
            msg: e.message().to_owned(),
        }
    })?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|e| ShaderError::Validate(format!("{:?}", e.into_inner())))?;
    Ok(module)
}

fn is_vec4_f32(module: &naga::Module, ty: naga::Handle<naga::Type>) -> bool {
    matches!(
        module.types[ty].inner,
        naga::TypeInner::Vector {
            size: naga::VectorSize::Quad,
            scalar: naga::Scalar::F32,
        }
    )
}

/// Checks the entry function of `kind`.
fn check_signature(module: &naga::Module, kind: ShaderKind) -> Result<(), ShaderError> {
    let (name, expected) = match kind {
        ShaderKind::Field => ("field", "fn field(p: vec3<f32>, ctx: Ctx) -> vec4<f32>"),
        ShaderKind::Pixel => ("pixel", "fn pixel(px: PixelCtx, ctx: Ctx) -> vec4<f32>"),
        ShaderKind::Image => ("image", "fn image(uv: vec2<f32>, ctx: Ctx) -> vec4<f32>"),
        ShaderKind::Compute => {
            return if module
                .entry_points
                .iter()
                .any(|e| e.stage == naga::ShaderStage::Compute)
            {
                Ok(())
            } else {
                Err(ShaderError::Signature {
                    kind,
                    expected: "@compute entry point",
                })
            };
        }
    };
    let ok = module.functions.iter().any(|(_, f)| {
        f.name.as_deref() == Some(name)
            && f.arguments.len() == 2
            && f.result.as_ref().is_some_and(|r| is_vec4_f32(module, r.ty))
    });
    if ok {
        Ok(())
    } else {
        Err(ShaderError::Signature { kind, expected })
    }
}

/// Parse + validate with naga, check the entry point against the kind, inject loop guards.
///
/// # Errors
/// [`ShaderError`].
pub fn reflect(src: &str) -> Result<ShaderReflection, ShaderError> {
    let directives = parse_directives(src)?;
    let mut kind = None;
    let mut params = Vec::new();
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut guard = DEFAULT_LOOP_GUARD;
    for d in directives {
        match d {
            Directive::Kind(k) => kind = Some(k),
            Directive::Param(p) => params.push(p),
            Directive::Input(p) => inputs.push(p),
            Directive::Output(p) => outputs.push(p),
            Directive::LoopGuard(n) => guard = n,
        }
    }
    let kind = kind.ok_or(ShaderError::Directive {
        line: 0,
        msg: SmolStr::new("missing //! @kind"),
    })?;
    let module = parse_and_validate(src)?;
    check_signature(&module, kind)?;
    for p in &inputs {
        if let PortTypeSpec::Exact(t) = p.ty
            && kind != ShaderKind::Compute
            && matches!(t, PortType::Frame)
            && kind == ShaderKind::Field
        {
            // A lazy field cannot read a materialized frame at arbitrary points.
            return Err(ShaderError::PortType(t));
        }
    }
    if outputs.is_empty() {
        let ty = match kind {
            ShaderKind::Field => PortType::Field(Elem::Color),
            ShaderKind::Pixel => PortType::PixelSignal(Elem::Color),
            ShaderKind::Image | ShaderKind::Compute => PortType::Texture,
        };
        outputs.push(PortDescriptor {
            key: "out",
            label: "Out",
            ty: PortTypeSpec::Exact(ty),
            required: false,
        });
    }
    let rewritten = inject_loop_guard(src, guard);
    parse_and_validate(&rewritten)?;
    Ok(ShaderReflection {
        kind,
        params: params.into_boxed_slice(),
        inputs: inputs.into_boxed_slice(),
        outputs: outputs.into_boxed_slice(),
        rewritten,
    })
}

/// Node type ref of a shader source: `user.shader:` + the lowercase hex sha256 of the text
/// (`lux_model::doc::graph::SHADER_TYPE_PREFIX`). Editing the source changes the type, so a
/// recompile picks up the new reflection (hot reload, 02 §10.4).
#[must_use]
pub fn shader_type_ref(src: &str) -> String {
    use std::fmt::Write as _;
    let digest = <sha2::Sha256 as sha2::Digest>::digest(src.as_bytes());
    let mut out = String::with_capacity(SHADER_TYPE_PREFIX.len() + 64);
    out.push_str(SHADER_TYPE_PREFIX);
    for b in &digest {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A registered shader node type (one per distinct shader source hash): an ordinary
/// [`NodeType`] whose ports and params come from [`reflect`]. The node's WGSL text is its
/// `source` param ([`SHADER_SOURCE_PARAM`], a `Text` param, never live).
///
/// Build (02 §10, M1d-interfaces V4): there is no CPU interpreter for user WGSL, so building
/// reports `W0702` and the compiler disables the node — its outputs are transparent black on
/// every backend in M1.
#[derive(Clone, Debug)]
pub struct ShaderNodeType {
    /// sha256 of the original text (the hex form is part of the node type ref).
    pub hash: [u8; 32],
    /// Reflection.
    pub reflection: ShaderReflection,
    descriptor: NodeDescriptor,
}

impl ShaderNodeType {
    /// Reflects `src` and builds the node type (`ty` = [`shader_type_ref`]).
    ///
    /// # Errors
    /// [`ShaderError`] (reported as `E0701`).
    pub fn from_source(src: &str) -> Result<Self, ShaderError> {
        let reflection = reflect(src)?;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&<sha2::Sha256 as sha2::Digest>::digest(src.as_bytes()));
        let category = match reflection.kind {
            ShaderKind::Field => Category::Field,
            ShaderKind::Pixel => Category::Generator,
            ShaderKind::Image | ShaderKind::Compute => Category::Filter,
        };
        let source = ParamDescriptor {
            ui: crate::registry::ParamUi::DEFAULT,
            key: SHADER_SOURCE_PARAM,
            label: "Source",
            kind: ParamKind::Text { default: "" },
            modulatable: false,
            doc: "WGSL source of the shader (02 §10).",
        };
        let file = ParamDescriptor {
            ui: crate::registry::ParamUi::DEFAULT,
            key: SHADER_FILE_PARAM,
            label: "File",
            kind: ParamKind::Text { default: "" },
            modulatable: false,
            doc: "WGSL file the source is reloaded from when it changes (02 §10.4).",
        };
        let params: Vec<ParamDescriptor> = [source, file]
            .into_iter()
            .chain(
                reflection
                    .params
                    .iter()
                    .filter(|p| p.key != SHADER_SOURCE_PARAM && p.key != SHADER_FILE_PARAM)
                    .cloned(),
            )
            .collect();
        let descriptor = NodeDescriptor {
            ty: intern(&shader_type_ref(src)),
            category,
            label: "Shader",
            doc: "User WGSL shader node (02 §10).",
            inputs: Cow::Owned(reflection.inputs.to_vec()),
            outputs: Cow::Owned(reflection.outputs.to_vec()),
            params: Cow::Owned(params),
            default_on_error: ErrorPolicy::default(),
            deterministic: true,
        };
        Ok(Self {
            hash,
            reflection,
            descriptor,
        })
    }
}

impl NodeType for ShaderNodeType {
    fn descriptor(&self) -> &NodeDescriptor {
        &self.descriptor
    }

    fn build(&self, _req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
        Err(Diagnostic::warning(
            "W0702",
            "shader nodes have no CPU implementation in M1; the node outputs transparent black",
        ))
    }
}

/// Process-wide shader type cache by type ref: one entry per distinct shader text, like the
/// interned descriptor strings (M1d-interfaces §5: bounded by the distinct sources seen).
fn shader_cache() -> &'static Mutex<HashMap<&'static str, Arc<ShaderNodeType>>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Arc<ShaderNodeType>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reflects `src` (cached by its type ref) and makes its node type known to [`cached`]: the
/// command layer calls this to validate a shader edit before it enters the document, so an
/// invalid edit is rejected and the last good source keeps rendering (02 §10.4). Compile
/// thread / command thread only, never Render.
///
/// # Errors
/// [`ShaderError`] (reported as `E0701`).
pub fn prepare(src: &str) -> Result<Arc<ShaderNodeType>, ShaderError> {
    let ty = shader_type_ref(src);
    if let Some(t) = cached(&ty) {
        return Ok(t);
    }
    let t = Arc::new(ShaderNodeType::from_source(src)?);
    let mut cache = match shader_cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    cache.insert(t.descriptor.ty, Arc::clone(&t));
    Ok(t)
}

/// The shader node type registered by [`prepare`] under type ref `ty`.
#[must_use]
pub fn cached(ty: &str) -> Option<Arc<ShaderNodeType>> {
    let cache = match shader_cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    cache.get(ty).cloned()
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
            Err(e) => diags.push(Diagnostic::error("E0701", e.to_string()).with_target(target)),
        }
    }
    (types, diags)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const FIELD: &str = "//! @kind field
//! @param gain: f32 = 0.5 [0, 2]
//! @param tint: color = (1, 0.5, 0, 1)
//! Doc line, ignored.
struct Ctx { t: f32 }
fn field(p: vec3<f32>, ctx: Ctx) -> vec4<f32> {
    var acc = 0.0;
    for (var i = 0; i < 4; i++) { acc += p.x; }
    loop { if (acc > 1.0) { break; } acc += 0.5; }
    return vec4<f32>(acc, p.y, p.z, 1.0);
}
";

    #[test]
    fn directives_parse() {
        let d = parse_directives(FIELD).unwrap();
        assert_eq!(d[0], Directive::Kind(ShaderKind::Field));
        let Directive::Param(p) = &d[1] else { panic!() };
        assert_eq!(p.key, "gain");
        assert!(
            matches!(p.kind, ParamKind::Float { min, max, default, .. } if min == 0.0 && max == 2.0 && default == 0.5)
        );
        assert!(matches!(&d[2], Directive::Param(p) if matches!(p.kind, ParamKind::Color { .. })));
        let e = parse_directives("//! @kind blob").unwrap_err();
        assert!(matches!(e, ShaderError::Directive { line: 1, .. }));
        assert!(parse_directives("//! @frobnicate").is_err());
        assert!(parse_directives("//! @param X: f32").is_err());
    }

    #[test]
    fn reflect_field_shader_and_guard_loops() {
        let r = reflect(FIELD).unwrap();
        assert_eq!(r.kind, ShaderKind::Field);
        assert_eq!(r.params.len(), 2);
        assert_eq!(
            r.outputs[0].ty,
            PortTypeSpec::Exact(PortType::Field(Elem::Color))
        );
        assert_eq!(r.rewritten.matches("lx_guard += 1u").count(), 2);
        assert!(
            r.rewritten
                .contains(&format!("lx_guard > {DEFAULT_LOOP_GUARD}u"))
        );
    }

    #[test]
    fn reflect_errors() {
        let bad =
            "//! @kind field\nfn field(p: vec3<f32>) -> vec4<f32> { return vec4<f32>(p, 1.0) }";
        assert!(matches!(
            reflect(bad).unwrap_err(),
            ShaderError::Parse { line: 2, .. }
        ));
        let wrong =
            "//! @kind pixel\nfn field(a: f32, b: f32) -> vec4<f32> { return vec4<f32>(a); }";
        assert!(matches!(
            reflect(wrong).unwrap_err(),
            ShaderError::Signature { .. }
        ));
        let invalid =
            "//! @kind field\nfn field(a: f32, b: f32) -> vec4<f32> { return vec4<f32>(a, b); }";
        assert!(reflect(invalid).is_err());
        assert!(reflect("fn f() {}").is_err());
    }

    #[test]
    fn compute_and_guard_limit() {
        let src = "//! @kind compute\n//! @loop_guard 64\n//! @output out: texture 256x256\n@compute @workgroup_size(8) fn main() { var i = 0u; while (i < 10u) { i += 1u; } }";
        let r = reflect(src).unwrap();
        assert_eq!(r.outputs[0].ty, PortTypeSpec::Exact(PortType::Texture));
        assert!(r.rewritten.contains("lx_guard > 64u"));
    }
}
