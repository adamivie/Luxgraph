//! Builds the [`ShaderTemplate`] of a reflected shader (M1c-B1 §2.2): the naga IR rewrite.
//!
//! 1. The template text is `prefix ++ user ++ suffix` ([`super::prelude`]): the prefix
//!    carries the opaque or own-pixel `lux_load`, the suffix the call wrapper, a private
//!    params store and a probe entry point.
//! 2. **Params.** Every use of the user's `var<uniform>` params global is redirected to the
//!    private store the wrapper fills from the kernel's param block (§2.2 step 2; equivalent
//!    per invocation to the function-local copy with pointer threading the design sketches,
//!    without changing any user function signature). The unused uniform is then compacted
//!    away.
//! 3. **Loop guards** at IR level ([`super::loop_guard`]).
//! 4. **Compaction** to what the probe reaches (unused prelude helpers drop out), then the
//!    probe is removed.
//! 5. **Re-validation**; a failure is an internal error (`E0701 internal rewrite error`).
//! 6. **Probe emission**: one instance is emitted at slot 0, wrapped in a kernel-like entry
//!    point and validated again, so emitter edge cases surface when the shader is prepared,
//!    before any GPU work (§2.2 step 7).

use std::sync::Arc;

use lux_core::Diagnostic;
use naga::{AddressSpace, Expression};

use super::emit::{self, EmitBindings};
use super::prelude::{self, PARAMS_STORE, WrapperSpec};
use super::reflect::{Reflection, parse_validate};
use super::source_map::SourceMap;
use super::template::{Flavour, ParamMember, ShaderTemplate};

fn internal(msg: impl std::fmt::Display) -> Vec<Diagnostic> {
    vec![Diagnostic::error(
        "E0701",
        format!("internal rewrite error: {msg}"),
    )]
}

/// Builds the template of `r` (reflected from `src`, semantic hash `hash`).
///
/// # Errors
/// `E0701` diagnostics (a user error that only shows in the executable form, e.g.
/// `textureSample` outside the Image flavour, or an internal error).
pub fn build(
    src: &str,
    r: &Reflection,
    hash: [u8; 32],
) -> Result<Arc<ShaderTemplate>, Vec<Diagnostic>> {
    debug_assert!(r.flavour != Flavour::Compute);
    let params: Vec<ParamMember> = r
        .members
        .iter()
        .map(|m| ParamMember {
            name: m.name.clone(),
            ty: m.ty,
            offset: m.offset,
        })
        .collect();
    let pre = prelude::prefix(&r.frames, r.opaque);
    let suf = prelude::suffix(&WrapperSpec {
        flavour: r.flavour,
        scalar_out: r.scalar_out,
        params: &params,
        param_len: r.param_len,
        params_type: r.params_type.as_deref(),
        frames: r.frames.len(),
        loop_budget: r.directives.node.loop_budget,
    });
    let text = format!("{pre}{src}\n{suf}");
    let map = SourceMap::new(&pre, src);
    // Parse only (validation runs after the redirect: the store and the uniform alias).
    let (mut m, _) = parse_validate(&text, &map, naga::valid::Capabilities::default())?;
    // Params: redirect the uniform global to the private store.
    if let Some(name) = &r.params_global {
        let find = |n: &str| {
            m.global_variables
                .iter()
                .find(|(_, g)| g.name.as_deref() == Some(n))
                .map(|(h, _)| h)
        };
        let (Some(uniform), Some(store)) = (find(name), find(PARAMS_STORE)) else {
            return Err(internal("params globals not found"));
        };
        if m.global_variables[uniform].space != (AddressSpace::Uniform) {
            return Err(internal("params global is not a uniform"));
        }
        let redirect = |f: &mut naga::Function| {
            for (_, e) in f.expressions.iter_mut() {
                if let Expression::GlobalVariable(g) = e
                    && *g == uniform
                {
                    *g = store;
                }
            }
        };
        for (_, f) in m.functions.iter_mut() {
            redirect(f);
        }
        for ep in &mut m.entry_points {
            redirect(&mut ep.function);
        }
    }
    super::loop_guard::apply(&mut m, r.directives.node.loop_limit).map_err(internal)?;
    naga::compact::compact(&mut m, naga::compact::KeepUnused::No);
    m.entry_points.clear();
    // Template-local bindings (rebound per instance at emission).
    let caps = naga::valid::Capabilities::default();
    let flags = naga::valid::ValidationFlags::all();
    naga::valid::Validator::new(flags, caps)
        .validate(&m)
        .map_err(|e| internal(format!("revalidation: {}", e.into_inner())))?;
    let ctx_mask = r.ctx_mask;
    let template = ShaderTemplate {
        semantic_hash: hash,
        flavour: r.flavour,
        scalar_out: r.scalar_out,
        opaque: r.opaque,
        pixel_bound: r.pixel_bound(),
        ctx_mask,
        params: params.into(),
        param_len: r.param_len,
        textures: r.textures.clone().into(),
        frames: r.frames.clone().into(),
        loop_limit: r.directives.node.loop_limit,
        loop_budget: r.directives.node.loop_budget,
        module: m,
    };
    probe_emit(&template).map_err(internal)?;
    Ok(Arc::new(template))
}

/// Emits `t` at slot 0 inside a kernel-like entry point and validates the result.
///
/// # Errors
/// A message for an emission failure.
pub fn probe_emit(t: &ShaderTemplate) -> Result<(), String> {
    let p = emit::prefix(t, 0);
    let body = emit::emit_template(t, 0, EmitBindings { group: 2, first: 0 })?;
    let n = t.param_len.max(1);
    let k = t.frames.len().max(1);
    let entry = match t.flavour {
        Flavour::Image => format!(
            "@fragment fn lux_probe_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{\n    \
             return {p}lux_call(pos.xy, pos.xy, array<f32, {n}>(), {p}LuxFrame());\n}}\n"
        ),
        _ => format!(
            "@compute @workgroup_size(64) fn lux_probe_main(@builtin(global_invocation_id) gid: vec3<u32>) {{\n    \
             _ = {p}lux_call({p}LuxCtx(), gid.x, 64u, array<f32, {n}>(), array<vec4<f32>, {k}>(), 0u);\n}}\n"
        ),
    };
    let text = format!("{body}\n{entry}");
    let m = naga::front::wgsl::parse_str(&text).map_err(|e| e.emit_to_string(&text))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&m)
    .map_err(|e| e.emit_to_string(&text))?;
    Ok(())
}
