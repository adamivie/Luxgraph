//! Reflection, spec 02 §10.3 steps 1–7 (M1c-B1 §2): directives, naga parse + validate,
//! flavour and signature, the params struct and its type matching, texture / frame inputs,
//! the `LuxCtx` field mask and the `lux_load` classification. Every diagnostic carries a user
//! span ([`super::source_map`]).

use lux_core::{Diagnostic, SourceSpan};
use naga::{
    AddressSpace, Expression, Handle, ImageClass, ImageDimension, Module, ScalarKind, Statement,
    TypeInner,
};
use smol_str::SmolStr;

use super::directives::{self, DefaultVal, Directives, InputKind, PType};
use super::prelude;
use super::source_map::{Located, SourceMap};
use super::template::{CtxField, CtxMask, Flavour, MemberType};

/// One member of the user's params struct.
#[derive(Clone, Debug, PartialEq)]
pub struct ReflectedMember {
    /// Name.
    pub name: SmolStr,
    /// WGSL type.
    pub ty: MemberType,
    /// Declared type (directive, or the default for the WGSL type).
    pub ptype: PType,
    /// Offset in the shader's param slots.
    pub offset: u32,
}

/// The facts of a reflected shader.
#[derive(Clone, Debug)]
pub struct Reflection {
    /// Directives.
    pub directives: Directives,
    /// Flavour.
    pub flavour: Flavour,
    /// The Field function returns `f32`.
    pub scalar_out: bool,
    /// Type name of the params struct (`None`: no params global).
    pub params_type: Option<String>,
    /// Name of the user's params global.
    pub params_global: Option<String>,
    /// Params members in declaration order.
    pub members: Vec<ReflectedMember>,
    /// Param slots.
    pub param_len: u32,
    /// `texture_2d<f32>` globals in declaration order (= texture input ports).
    pub textures: Vec<SmolStr>,
    /// Frame inputs (Pixel).
    pub frames: Vec<SmolStr>,
    /// Neighbour `lux_load`s present.
    pub opaque: bool,
    /// `LuxCtx` fields read.
    pub ctx_mask: CtxMask,
    /// Non-error diagnostics (`W0703`, `I0705`).
    pub notes: Vec<Diagnostic>,
}

impl Reflection {
    /// True if a pixel-table field is read.
    #[must_use]
    pub fn pixel_bound(&self) -> bool {
        self.ctx_mask.fields().any(CtxField::pixel_bound)
    }
}

/// Formats a naga error chain (outermost first).
fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        let t = c.to_string();
        if !s.contains(&t) {
            s.push_str(": ");
            s.push_str(&t);
        }
        cur = c.source();
    }
    s
}

/// Parses `text` (`prefix ++ user ++ suffix`) and validates it, mapping errors to user spans.
///
/// # Errors
/// `E0701` diagnostics.
pub fn parse_validate(
    text: &str,
    map: &SourceMap,
    caps: naga::valid::Capabilities,
) -> Result<(Module, naga::valid::ModuleInfo), Vec<Diagnostic>> {
    let parse_error = |e: &naga::front::wgsl::ParseError| {
        let span = e.labels().next().map(|(s, _)| s);
        let mut msg = format!("WGSL parse error: {}", e.message());
        if let Some((_, label)) = e.labels().next()
            && !label.is_empty()
        {
            msg.push_str(&format!(" ({label})"));
        }
        (Diagnostic::error("E0701", msg), span)
    };
    let module = naga::front::wgsl::parse_str(text).map_err(|e| {
        let (mut d, mut span) = parse_error(&e);
        // A construct the user left open at the end of the source (`fn f(`, `{`, `/*`)
        // swallows the generated suffix, so naga reports it inside the call wrapper. The
        // user's part on its own (`prefix ++ user`, which never refers to the suffix) then
        // fails too, at a user offset: report that error instead.
        let user_end = map.prefix_len() + map.user_len();
        if matches!(
            span.and_then(|s| map.locate_span(s)),
            Some(Located::Generated)
        ) && let Some(head) = text.get(..user_end)
            && let Err(e2) = naga::front::wgsl::parse_str(head)
        {
            (d, span) = parse_error(&e2);
        }
        vec![match span {
            Some(s) => map.attach(d, s),
            None => d,
        }]
    })?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps)
        .validate(&module)
        .map_err(|e| {
            let span = e.spans().last().map(|(s, _)| *s);
            let inner = e.into_inner();
            let d = Diagnostic::error("E0701", format!("WGSL validation error: {}", chain(&inner)));
            vec![match span {
                Some(s) => map.attach(d, s),
                None => d,
            }]
        })?;
    Ok((module, info))
}

fn find_fn(m: &Module, name: &str) -> Option<Handle<naga::Function>> {
    m.functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some(name))
        .map(|(h, _)| h)
}

fn is_vec_f32(inner: &TypeInner, n: u8) -> bool {
    matches!(inner, TypeInner::Vector { size, scalar } if *size as u8 == n && scalar.kind == ScalarKind::Float && scalar.width == 4)
}

fn is_scalar(inner: &TypeInner, kind: ScalarKind) -> bool {
    matches!(inner, TypeInner::Scalar(s) if s.kind == kind && s.width == 4)
}

fn type_name(m: &Module, h: Handle<naga::Type>) -> String {
    let t = &m.types[h];
    if let Some(n) = &t.name {
        return n.clone();
    }
    match &t.inner {
        TypeInner::Scalar(s) => match (s.kind, s.width) {
            (ScalarKind::Float, 4) => "f32".into(),
            (ScalarKind::Sint, 4) => "i32".into(),
            (ScalarKind::Uint, 4) => "u32".into(),
            (ScalarKind::Bool, _) => "bool".into(),
            _ => format!("{s:?}"),
        },
        TypeInner::Vector { size, scalar } => {
            let s = match scalar.kind {
                ScalarKind::Float => "f32",
                ScalarKind::Sint => "i32",
                ScalarKind::Uint => "u32",
                _ => "bool",
            };
            format!("vec{}<{s}>", *size as u8)
        }
        other => format!("{other:?}"),
    }
}

fn member_type(inner: &TypeInner) -> Option<MemberType> {
    match inner {
        TypeInner::Scalar(s) if s.width == 4 || s.kind == ScalarKind::Bool => match s.kind {
            ScalarKind::Float => Some(MemberType::F32),
            ScalarKind::Sint => Some(MemberType::I32),
            ScalarKind::Uint => Some(MemberType::U32),
            ScalarKind::Bool => Some(MemberType::Bool),
            _ => None,
        },
        TypeInner::Vector { size, scalar }
            if scalar.kind == ScalarKind::Float && scalar.width == 4 =>
        {
            Some(MemberType::VecF(*size as u8))
        }
        _ => None,
    }
}

/// The default declared type of a WGSL member type.
fn default_ptype(t: MemberType) -> PType {
    match t {
        MemberType::F32 => PType::F32,
        MemberType::I32 => PType::I32,
        MemberType::U32 => PType::U32,
        MemberType::Bool => PType::Bool,
        MemberType::VecF(n) => PType::Vec(n),
    }
}

/// The §1.1 type table: may member type `t` carry declared type `p`?
fn compatible(t: MemberType, p: &PType) -> bool {
    match (t, p) {
        (MemberType::F32, PType::F32)
        | (MemberType::I32, PType::I32)
        | (MemberType::U32, PType::U32 | PType::Enum(_) | PType::Bool)
        | (MemberType::Bool, PType::Bool)
        | (MemberType::VecF(4), PType::Color) => true,
        (MemberType::VecF(n), PType::Vec(m)) => n == *m,
        _ => false,
    }
}

/// Checks a directive default against its declared type.
fn check_default(p: &directives::ParamDirective) -> Result<(), String> {
    let Some(d) = &p.default else { return Ok(()) };
    let ok = match (&p.ty, d) {
        (PType::F32 | PType::I32 | PType::U32, DefaultVal::Num(_)) => true,
        (PType::Bool, DefaultVal::Bool(_)) => true,
        (PType::Bool, DefaultVal::Num(v)) => *v == 0.0 || *v == 1.0,
        (PType::Enum(opts), DefaultVal::Ident(s)) => opts.contains(s),
        (PType::Enum(opts), DefaultVal::Num(v)) => {
            v.fract() == 0.0 && *v >= 0.0 && (*v as usize) < opts.len()
        }
        (PType::Color, DefaultVal::Hex(_)) => true,
        (PType::Color, DefaultVal::Tuple(t)) => t.len() == 3 || t.len() == 4,
        (PType::Vec(n), DefaultVal::Tuple(t)) => t.len() == usize::from(*n),
        (PType::Vec(_), DefaultVal::Num(_)) => true,
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "default of lux.param '{}' does not fit its type {}",
            p.name,
            p.ty.name()
        ))
    }
}

/// Visits every statement of `block`, recursively.
pub(crate) fn walk(block: &naga::Block, f: &mut dyn FnMut(&Statement)) {
    for s in block {
        f(s);
        match s {
            Statement::Block(b) => walk(b, f),
            Statement::If { accept, reject, .. } => {
                walk(accept, f);
                walk(reject, f);
            }
            Statement::Switch { cases, .. } => {
                for c in cases {
                    walk(&c.body, f);
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                walk(body, f);
                walk(continuing, f);
            }
            _ => {}
        }
    }
}

/// The frame index a `lux_load` first argument names (`None`: dynamic).
fn frame_index(m: &Module, f: &naga::Function, e: Handle<Expression>) -> Option<u32> {
    match &f.expressions[e] {
        Expression::Literal(naga::Literal::U32(k)) => Some(*k),
        Expression::Constant(c) => match &m.global_expressions[m.constants[*c].init] {
            Expression::Literal(naga::Literal::U32(k)) => Some(*k),
            _ => None,
        },
        _ => None,
    }
}

/// Reflects `src`.
///
/// # Errors
/// Every `E0701` found (with spans), plus the warnings seen so far.
pub fn reflect(src: &str) -> Result<Reflection, Vec<Diagnostic>> {
    let dirs = directives::parse(src);
    let mut errors: Vec<Diagnostic> = dirs
        .diags
        .iter()
        .filter(|d| d.is_error())
        .cloned()
        .collect();
    let mut notes: Vec<Diagnostic> = dirs
        .diags
        .iter()
        .filter(|d| !d.is_error())
        .cloned()
        .collect();
    let frames: Vec<SmolStr> = dirs.frames().map(|i| i.name.clone()).collect();
    let pre = prelude::prefix(&frames, false);
    let text = format!("{pre}{src}\n");
    let map = SourceMap::new(&pre, src);
    let (m, info) = match parse_validate(&text, &map, naga::valid::Capabilities::default()) {
        Ok(x) => x,
        Err(mut e) => {
            errors.append(&mut e);
            errors.append(&mut notes);
            return Err(errors);
        }
    };
    let err = |msg: String, span: Option<SourceSpan>| {
        let d = Diagnostic::error("E0701", msg);
        match span {
            Some(s) => d.with_span(s),
            None => d,
        }
    };
    let fspan = |h: Handle<naga::Function>| match map.locate_span(m.functions.get_span(h)) {
        Some(Located::User(s)) => Some(s),
        _ => None,
    };
    // ---- step 3: flavour ----
    let mut found: Vec<(Flavour, Option<Handle<naga::Function>>)> = Vec::new();
    for fl in [Flavour::Field, Flavour::Pixel, Flavour::Image] {
        if let Some(h) = find_fn(&m, fl.entry_name()) {
            found.push((fl, Some(h)));
        }
    }
    for ep in &m.entry_points {
        if ep.stage == naga::ShaderStage::Compute {
            if !found.iter().any(|(f, _)| *f == Flavour::Compute) {
                found.push((Flavour::Compute, None));
            }
        } else {
            errors.push(err(
                format!(
                    "unsupported {:?} entry point '{}' (write fn field / fn pixel / fn image, or \
                     a @compute entry point)",
                    ep.stage, ep.name
                ),
                None,
            ));
        }
    }
    let (flavour, entry) = match found.as_slice() {
        [one] => *one,
        [] => {
            errors.push(err(
                "no shader flavour function: write fn field(ctx: LuxCtx) -> vec4<f32>, \
                 fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32>, fn image(uv: vec2<f32>, \
                 px: vec2<f32>) -> vec4<f32>, or a @compute entry point"
                    .into(),
                None,
            ));
            errors.append(&mut notes);
            return Err(errors);
        }
        many => {
            let names: Vec<&str> = many.iter().map(|(f, _)| f.entry_name()).collect();
            errors.push(err(
                format!("ambiguous flavour: the shader defines {}", names.join(", ")),
                many.iter().find_map(|(_, h)| h.and_then(fspan)),
            ));
            errors.append(&mut notes);
            return Err(errors);
        }
    };
    // Signature.
    let mut scalar_out = false;
    if let Some(h) = entry {
        let f = &m.functions[h];
        let arg = |k: usize| f.arguments.get(k).map(|a| &m.types[a.ty]);
        let is_ctx = |k: usize| {
            f.arguments
                .get(k)
                .is_some_and(|a| m.types[a.ty].name.as_deref() == Some("LuxCtx"))
        };
        let ret = f.result.as_ref().map(|r| &m.types[r.ty].inner);
        let (ok, expected) = match flavour {
            Flavour::Field => {
                scalar_out = ret.is_some_and(|r| is_scalar(r, ScalarKind::Float));
                (
                    f.arguments.len() == 1
                        && is_ctx(0)
                        && ret.is_some_and(|r| is_vec_f32(r, 4) || is_scalar(r, ScalarKind::Float)),
                    "fn field(ctx: LuxCtx) -> vec4<f32> (or -> f32)",
                )
            }
            Flavour::Pixel => (
                f.arguments.len() == 2
                    && is_ctx(0)
                    && arg(1).is_some_and(|t| is_scalar(&t.inner, ScalarKind::Uint))
                    && ret.is_some_and(|r| is_vec_f32(r, 4)),
                "fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32>",
            ),
            Flavour::Image => (
                f.arguments.len() == 2
                    && arg(0).is_some_and(|t| is_vec_f32(&t.inner, 2))
                    && arg(1).is_some_and(|t| is_vec_f32(&t.inner, 2))
                    && ret.is_some_and(|r| is_vec_f32(r, 4)),
                "fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32>",
            ),
            Flavour::Compute => (true, ""),
        };
        if !ok {
            errors.push(err(
                format!(
                    "{} has the wrong signature: expected {expected}",
                    flavour.entry_name()
                ),
                fspan(h),
            ));
        }
    }
    // ---- steps 3–5: globals ----
    let mut params_global: Option<(Handle<naga::GlobalVariable>, String)> = None;
    let mut textures: Vec<SmolStr> = Vec::new();
    let mut samplers = 0usize;
    for (h, g) in m.global_variables.iter() {
        let name = g.name.clone().unwrap_or_default();
        let gspan = match map.locate_span(m.global_variables.get_span(h)) {
            Some(Located::User(s)) => Some(s),
            _ => None,
        };
        let inner = &m.types[g.ty].inner;
        match (g.space, inner) {
            (AddressSpace::Private | AddressSpace::WorkGroup | AddressSpace::Function, _) => {}
            (
                AddressSpace::Handle,
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class:
                        ImageClass::Sampled {
                            kind: ScalarKind::Float,
                            multi: false,
                        },
                },
            ) => textures.push(SmolStr::new(&name)),
            (AddressSpace::Handle, TypeInner::Sampler { comparison: false }) => samplers += 1,
            (AddressSpace::Uniform, TypeInner::Struct { .. }) if params_global.is_none() => {
                params_global = Some((h, name));
            }
            _ if flavour == Flavour::Compute => {}
            _ => errors.push(err(
                format!(
                    "unsupported resource '{name}' (shader nodes take one var<uniform> params \
                     struct, texture_2d<f32> inputs and at most one sampler)"
                ),
                gspan,
            )),
        }
    }
    if flavour != Flavour::Compute {
        if samplers > 1 {
            errors.push(err(
                format!(
                    "{samplers} samplers declared: the node binds one linear clamp-to-edge \
                     sampler per texture, declare at most one"
                ),
                None,
            ));
        } else if samplers == 1 && textures.is_empty() {
            errors.push(err("a sampler needs a texture_2d<f32> input".into(), None));
        }
    }
    // Params members and type matching.
    let mut members: Vec<ReflectedMember> = Vec::new();
    let mut params_type = None;
    let mut offset = 0u32;
    if let Some((h, _)) = &params_global {
        let ty = m.global_variables[*h].ty;
        params_type = m.types[ty].name.clone();
        // naga keeps no member spans: errors about a member point at its struct.
        let struct_span = match map.locate_span(m.types.get_span(ty)) {
            Some(Located::User(s)) => Some(s),
            _ => None,
        };
        if let TypeInner::Struct { members: ms, .. } = &m.types[ty].inner {
            for mem in ms {
                let name = SmolStr::new(mem.name.as_deref().unwrap_or(""));
                let Some(mt) = member_type(&m.types[mem.ty].inner) else {
                    errors.push(err(
                        format!(
                            "params member '{name}' has unsupported type {} (f32, i32, u32 or \
                             vecN<f32>)",
                            type_name(&m, mem.ty)
                        ),
                        struct_span,
                    ));
                    continue;
                };
                let ptype = match dirs.param(&name) {
                    Some(p) if compatible(mt, &p.ty) => {
                        if let Err(e) = check_default(p) {
                            errors.push(err(e, Some(p.span)));
                        }
                        p.ty.clone()
                    }
                    Some(p) => {
                        errors.push(err(
                            format!(
                                "lux.param '{name}' is declared {} but the params member is {} \
                                 (f32 ↔ f32, i32 ↔ i32, u32 ↔ u32/enum/bool, vec4 ↔ color, \
                                 vecN ↔ vecN)",
                                p.ty.name(),
                                type_name(&m, mem.ty)
                            ),
                            Some(p.span),
                        ));
                        default_ptype(mt)
                    }
                    None => default_ptype(mt),
                };
                members.push(ReflectedMember {
                    name,
                    ty: mt,
                    ptype,
                    offset,
                });
                offset += mt.slots();
            }
        }
    }
    for p in &dirs.params {
        if !members.iter().any(|m| m.name == p.name) {
            errors.push(err(
                format!(
                    "lux.param '{}' names no member of the params struct{}",
                    p.name,
                    params_type
                        .as_deref()
                        .map(|t| format!(" {t}"))
                        .unwrap_or_default()
                ),
                Some(p.span),
            ));
        }
    }
    // Inputs.
    for i in &dirs.inputs {
        match &i.kind {
            InputKind::Texture(canvas) => {
                if !textures.contains(&i.name) {
                    errors.push(err(
                        format!(
                            "lux.input '{}' : texture names no texture_2d<f32> global",
                            i.name
                        ),
                        Some(i.span),
                    ));
                } else if let Some(c) = canvas {
                    notes.push(
                        Diagnostic::warning(
                            "W0703",
                            format!(
                                "canvas({c}) is not supported in M1: lux_sample uses the default \
                                 canvas UV (ctx.uv)"
                            ),
                        )
                        .with_span(i.span),
                    );
                }
            }
            InputKind::Frame if flavour != Flavour::Pixel => errors.push(err(
                format!(
                    "frame input '{}' is valid in the Pixel flavour only",
                    i.name
                ),
                Some(i.span),
            )),
            InputKind::Frame => {}
        }
    }
    if flavour == Flavour::Image && !dirs.outputs.is_empty() {
        // Sizes are validated by the grammar; the adapter maximum is checked at GPU build.
    } else if let Some(o) = dirs.outputs.first()
        && flavour != Flavour::Compute
    {
        errors.push(err(
            "lux.output is valid in the Image flavour only".into(),
            Some(o.span),
        ));
    }
    // ---- ctx mask and lux_load classification ----
    let mut ctx_mask = CtxMask::default();
    let mut opaque = false;
    let mut frame_used = vec![false; frames.len()];
    if let Some(h) = entry
        && matches!(flavour, Flavour::Field | Flavour::Pixel)
    {
        let f = &m.functions[h];
        let fi = &info[h];
        let args: Vec<Handle<Expression>> = f
            .expressions
            .iter()
            .filter(|(_, e)| matches!(e, Expression::FunctionArgument(0)))
            .map(|(h, _)| h)
            .collect();
        let mut indexed = 0usize;
        let mut refs = 0usize;
        for &a in &args {
            refs += fi[a].ref_count;
        }
        for (_, e) in f.expressions.iter() {
            if let Expression::AccessIndex { base, index } = e
                && args.contains(base)
            {
                indexed += 1;
                if let Some(fld) = CtxField::ALL.get(*index as usize) {
                    ctx_mask.insert(*fld);
                }
            }
        }
        if indexed != refs {
            ctx_mask = CtxMask::ALL;
        }
    }
    if ctx_mask.has(CtxField::Normal) {
        notes.push(Diagnostic::info(
            "I0705",
            "ctx.normal is zero in M1 (no stage normals)",
        ));
    }
    if let Some(load) = find_fn(&m, "lux_load") {
        let i_args: Vec<Handle<Expression>> = entry
            .filter(|_| flavour == Flavour::Pixel)
            .map(|h| {
                m.functions[h]
                    .expressions
                    .iter()
                    .filter(|(_, e)| matches!(e, Expression::FunctionArgument(1)))
                    .map(|(h, _)| h)
                    .collect()
            })
            .unwrap_or_default();
        let mut scan = |fh: Option<Handle<naga::Function>>, f: &naga::Function| {
            walk(&f.body, &mut |s| {
                if let Statement::Call {
                    function,
                    arguments,
                    ..
                } = s
                    && *function == load
                {
                    let own = fh.is_some()
                        && fh == entry
                        && arguments.get(1).is_some_and(|j| i_args.contains(j));
                    if !own {
                        opaque = true;
                    }
                    match arguments.first().and_then(|a| frame_index(&m, f, *a)) {
                        Some(k) => {
                            if let Some(u) = frame_used.get_mut(k as usize) {
                                *u = true;
                            }
                        }
                        None => frame_used.iter_mut().for_each(|u| *u = true),
                    }
                }
            });
        };
        for (fh, f) in m.functions.iter() {
            if fh != load {
                scan(Some(fh), f);
            }
        }
        for ep in &m.entry_points {
            scan(None, &ep.function);
        }
    }
    for (k, used) in frame_used.iter().enumerate() {
        if !used && let Some(i) = dirs.frames().nth(k) {
            notes.push(
                Diagnostic::warning(
                    "W0703",
                    format!("frame input '{}' is never read with lux_load", i.name),
                )
                .with_span(i.span),
            );
        }
    }
    if !errors.is_empty() {
        errors.append(&mut notes);
        return Err(errors);
    }
    Ok(Reflection {
        directives: dirs,
        flavour,
        scalar_out,
        params_type,
        params_global: params_global.map(|(_, n)| n),
        members,
        param_len: offset,
        textures,
        frames,
        opaque,
        ctx_mask,
        notes,
    })
}
