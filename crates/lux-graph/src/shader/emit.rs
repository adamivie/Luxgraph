//! Per-instance WGSL emission of a shader template (M1c-B1 §2.2 step 1, §3.4).
//!
//! Every module-scope name (functions, globals, named constants and overrides, named types —
//! including the prelude's `LuxCtx`, `LuxFrame` and helpers) gets the prefix `u<h8>_n<slot>_`,
//! so several instances of one shader, or different shaders, coexist in one fused kernel with
//! their own params and bindings. The prefix contains no `__` and does not end in `_` after a
//! name is appended (naga's `Namer` would rewrite either), so the names the kernel refers to
//! (`…lux_call`, `…LuxCtx`, `…lux_image_call`) come out verbatim. The module is then written
//! through naga's WGSL backend (`naga::back::wgsl`).
//!
//! **Deviation (recorded in M1d-interfaces):** spec 02 §10.3 names the function
//! `user_<hash>_field`; per-instance prefixes are needed because two instances of one shader
//! can share a kernel with different param offsets and texture bindings.

use naga::{AddressSpace, ResourceBinding, TypeInner, UniqueArena};

use super::template::ShaderTemplate;
use crate::ir::ShaderCallSite;

/// Emission prefix of `template` at `slot`.
#[must_use]
pub fn prefix(template: &ShaderTemplate, slot: u16) -> String {
    format!("u{}_n{slot}_", template.h8())
}

/// Bindings of one emission: group and first binding of the template's resource globals
/// (textures at `first + 2k` with their sampler slot at `first + 2k + 1`; then, for an opaque
/// Pixel shader, frame `k`'s `rgbw` / `a` buffers at the next two bindings each).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EmitBindings {
    /// Bind group of every resource global.
    pub group: u32,
    /// First binding.
    pub first: u32,
}

/// The renamed, rebound module of `template` at `slot` (validated; not yet written).
///
/// # Errors
/// A message if the module does not validate after rebinding (internal error).
pub fn instance_module(
    template: &ShaderTemplate,
    slot: u16,
    bindings: EmitBindings,
) -> Result<(naga::Module, naga::valid::ModuleInfo), String> {
    let mut m = template.module.clone();
    let p = prefix(template, slot);
    // Resource bindings (by original names, before renaming).
    let tex_binding = |name: &str| {
        template
            .textures
            .iter()
            .position(|t| t == name)
            .map(|k| bindings.first + 2 * k as u32)
    };
    let tex_count = template.textures.len() as u32;
    let frame_binding = |name: &str| -> Option<u32> {
        for (k, _) in template.frames.iter().enumerate() {
            let base = bindings.first + 2 * tex_count + 2 * k as u32;
            if name == format!("lux_fin{k}_rgbw") {
                return Some(base);
            }
            if name == format!("lux_fin{k}_a") {
                return Some(base + 1);
            }
        }
        None
    };
    for (_, g) in m.global_variables.iter_mut() {
        let name = g.name.clone().unwrap_or_default();
        let binding = match m.types[g.ty].inner {
            TypeInner::Image { .. } => tex_binding(&name),
            // The user's (at most one) sampler takes the first texture's sampler slot.
            TypeInner::Sampler { .. } => Some(bindings.first + 1),
            _ if matches!(g.space, AddressSpace::Storage { .. }) => frame_binding(&name),
            _ => None,
        };
        if let Some(b) = binding {
            g.binding = Some(ResourceBinding {
                group: bindings.group,
                binding: b,
            });
        } else if g.binding.is_some() {
            return Err(format!("unexpected resource global {name:?}"));
        }
        g.name = Some(format!("{p}{name}"));
    }
    for (_, f) in m.functions.iter_mut() {
        if let Some(n) = &f.name {
            f.name = Some(format!("{p}{n}"));
        }
    }
    for (_, c) in m.constants.iter_mut() {
        if let Some(n) = &c.name {
            c.name = Some(format!("{p}{n}"));
        }
    }
    for (_, o) in m.overrides.iter_mut() {
        if let Some(n) = &o.name {
            o.name = Some(format!("{p}{n}"));
        }
    }
    // Types live in a unique arena: rebuild it in order (renamed names are distinct, so every
    // handle maps to itself).
    let mut types = UniqueArena::new();
    for (h, ty) in m.types.iter() {
        let mut t = ty.clone();
        if let Some(n) = &t.name {
            t.name = Some(format!("{p}{n}"));
        }
        let nh = types.insert(t, m.types.get_span(h));
        if nh != h {
            return Err("type arena renaming changed a handle".to_owned());
        }
    }
    m.types = types;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&m)
    .map_err(|e| format!("{:?}", e.into_inner()))?;
    Ok((m, info))
}

/// WGSL text of `template` at `slot` with the given bindings.
///
/// # Errors
/// A message for an internal emission failure.
pub fn emit_template(
    template: &ShaderTemplate,
    slot: u16,
    bindings: EmitBindings,
) -> Result<String, String> {
    let (m, info) = instance_module(template, slot, bindings)?;
    naga::back::wgsl::write_string(&m, &info, naga::back::wgsl::WriterFlags::empty())
        .map_err(|e| e.to_string())
}

/// WGSL text of kernel call site `site` (its slot), resource globals in group `group` from
/// binding `first` on.
///
/// # Errors
/// A message for an internal emission failure.
pub fn emit_site(site: &ShaderCallSite, group: u32, first: u32) -> Result<String, String> {
    emit_template(&site.template, site.slot, EmitBindings { group, first })
}
