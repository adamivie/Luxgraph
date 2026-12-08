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
    complete_resources(&mut m, template);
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
            // A synthesized sampler `lux_smp{k}` takes texture `k`'s sampler slot; the user's
            // (at most one) sampler takes the first texture's.
            TypeInner::Sampler { .. } => Some(
                bindings.first
                    + 1
                    + 2 * name
                        .strip_prefix(SYNTH_SAMPLER)
                        .and_then(|k| k.parse::<u32>().ok())
                        .unwrap_or(0),
            ),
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

/// Name prefix of a synthesized sampler global (`lux_smp{k}` for texture `k`).
const SYNTH_SAMPLER: &str = "lux_smp";

/// Declares every group-2 resource the kernel's binding layout expects of this template
/// (`IoBinding::TextureIn` = texture + sampler per texture input, `IoBinding::FrameIn` =
/// `rgbw` + `a` per frame input of an opaque Pixel shader) that the compacted module does not
/// declare: a texture the code never samples, a sampler slot no user sampler fills (a module
/// declares at most one sampler; it takes texture 0's slot), and the α buffer of a frame input
/// (`lux_load` returns RGBW only). The executor binds every slot, and the pipeline layout must
/// match the io list exactly; unused declarations cost nothing at run time.
fn complete_resources(m: &mut naga::Module, template: &ShaderTemplate) {
    use naga::{
        ArraySize, GlobalVariable, ImageClass, ImageDimension, Scalar, StorageAccess, Type,
    };
    let has = |m: &naga::Module, name: &str| {
        m.global_variables
            .iter()
            .any(|(_, g)| g.name.as_deref() == Some(name))
    };
    let has_sampler = |m: &naga::Module| {
        m.global_variables
            .iter()
            .any(|(_, g)| matches!(m.types[g.ty].inner, TypeInner::Sampler { .. }))
    };
    let add = |m: &mut naga::Module, name: String, inner: TypeInner, space: AddressSpace| {
        let ty = m
            .types
            .insert(Type { name: None, inner }, naga::Span::UNDEFINED);
        m.global_variables.append(
            GlobalVariable {
                name: Some(name),
                space,
                // Placeholder: rebound by name in `instance_module`.
                binding: Some(ResourceBinding {
                    group: 0,
                    binding: 0,
                }),
                ty,
                init: None,
                memory_decorations: naga::MemoryDecorations::empty(),
            },
            naga::Span::UNDEFINED,
        );
    };
    for (k, t) in template.textures.iter().enumerate() {
        if !has(m, t) {
            add(
                m,
                t.to_string(),
                TypeInner::Image {
                    dim: ImageDimension::D2,
                    arrayed: false,
                    class: ImageClass::Sampled {
                        kind: naga::ScalarKind::Float,
                        multi: false,
                    },
                },
                AddressSpace::Handle,
            );
        }
        if k > 0 || !has_sampler(m) {
            add(
                m,
                format!("{SYNTH_SAMPLER}{k}"),
                TypeInner::Sampler { comparison: false },
                AddressSpace::Handle,
            );
        }
    }
    if template.opaque {
        let ty = |m: &mut naga::Module, inner: TypeInner| {
            m.types
                .insert(Type { name: None, inner }, naga::Span::UNDEFINED)
        };
        let read = AddressSpace::Storage {
            access: StorageAccess::LOAD,
        };
        for k in 0..template.frames.len() {
            let rgbw = format!("lux_fin{k}_rgbw");
            if !has(m, &rgbw) {
                let v2 = ty(
                    m,
                    TypeInner::Vector {
                        size: naga::VectorSize::Bi,
                        scalar: Scalar::U32,
                    },
                );
                let inner = TypeInner::Array {
                    base: v2,
                    size: ArraySize::Dynamic,
                    stride: 8,
                };
                add(m, rgbw, inner, read);
            }
            let a = format!("lux_fin{k}_a");
            if !has(m, &a) {
                let f = ty(m, TypeInner::Scalar(Scalar::F32));
                let inner = TypeInner::Array {
                    base: f,
                    size: ArraySize::Dynamic,
                    stride: 4,
                };
                add(m, a, inner, read);
            }
        }
    }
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
