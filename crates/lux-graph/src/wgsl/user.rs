//! Kernel-side hooks for user WGSL shader calls (02 §10, M1c-B1 §3.4), called by
//! [`super::emit_program`]:
//!
//! * [`bindings`]: the extra group-2 entries of a kernel's user shader sites (one `TextureIn`
//!   per texture global, one `FrameIn` per frame input of an *opaque* Pixel shader), appended
//!   to `WgslKernel::io` right after the kernel's own textures, with their kernel input port in
//!   `WgslKernel::io_ports`. A port of `u16::MAX` is unconnected: the executor binds a dummy
//!   (1×1 transparent texture / a zero frame), which the shader never reads as data (texture:
//!   transparent black; frame: the call passes the own value instead, see `mode` below).
//! * [`module_items`]: each site's module, renamed per slot (`u<h8>_n<slot>_`) and written
//!   through naga's WGSL backend ([`crate::shader::emit`]), with its globals bound from the
//!   given first binding on.
//! * [`emit_insn`]: the three IR ops. `CallArg` binds its two values to `let` locals named by
//!   section and instruction position (`ca{u|v}{pos}_{0|1}`), so later register reuse cannot
//!   clobber them; `ShaderCall` walks its argument chain back through the instructions that
//!   wrote each link's register (a register is never reused while a later instruction still
//!   reads it, so the latest earlier writer is the link) and emits
//!   `let sc{pos} = u<h8>_n<slot>_lux_call(ctx, i, n, params, own, mode);`; `ShaderOut` reads
//!   one component of the call it names.
//!
//! The `lux_call` wrapper is part of the shader module (validated with it): it fills the
//! shader's private `params` from the kernel's param block values, initialises the loop
//! budget, the own-pixel frame values and `lux_frame`, and calls the flavour function. A Field
//! `f32` result comes back as `vec4(v, 0, 0, 0)` (RGBW; the node's α is 1).

use std::fmt::Write as _;
use std::sync::Arc;

use super::CodegenError;
use super::abi::IoBinding;
use crate::ir::{Insn, Op, ShaderCallSite, Src, VmProgram};
use crate::shader::{CtxField, Flavour};

/// One extra group-2 entry of a kernel's user shader sites.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UserIo {
    /// Binding kind (`TextureIn` or `FrameIn`).
    pub binding: IoBinding,
    /// Kernel input port (`u16::MAX`: unconnected, bind a dummy).
    pub port: u16,
}

/// The extra group-2 entries of `calls`, in binding order (per site: textures, then the
/// frames of an opaque Pixel shader).
#[must_use]
pub fn bindings(calls: &[Arc<ShaderCallSite>]) -> Vec<UserIo> {
    let mut out = Vec::new();
    for site in calls {
        out.extend(site.textures.iter().map(|&port| UserIo {
            binding: IoBinding::TextureIn,
            port,
        }));
        if site.template.opaque {
            out.extend(site.frames.iter().map(|&port| UserIo {
                binding: IoBinding::FrameIn,
                port,
            }));
        }
    }
    out
}

/// Writes every site's renamed module (bindings from `first_binding` on in group `group`).
///
/// # Errors
/// [`CodegenError::UnsupportedOp`] if a site cannot be emitted (an internal error: templates
/// are validated by a probe emission when the shader is prepared).
pub fn module_items(
    calls: &[Arc<ShaderCallSite>],
    group: u32,
    first_binding: u32,
    out: &mut String,
) -> Result<(), CodegenError> {
    let mut b = first_binding;
    for site in calls {
        let text = crate::shader::emit::emit_site(site, group, b)
            .map_err(|_| CodegenError::UnsupportedOp("user shader emission"))?;
        out.push_str(&text);
        out.push('\n');
        b += 2 * u32::try_from(site.textures.len()).unwrap_or(0);
        if site.template.opaque {
            b += 2 * u32::try_from(site.frames.len()).unwrap_or(0);
        }
    }
    Ok(())
}

fn section_char(varying: bool) -> char {
    if varying { 'v' } else { 'u' }
}

fn operand(s: Src) -> String {
    match s {
        Src::U(r) => format!("ur{r}"),
        Src::V(r) => format!("vr{r}"),
        Src::None => "0.0".to_owned(),
    }
}

/// The instruction that last wrote `src` before the reader at position `pos` of the varying
/// (`reader_varying`) or uniform section. A uniform register read from the varying section
/// may have been written anywhere in the uniform section (it runs first). Returns
/// `(varying, position)` of the writer.
fn writer(prog: &VmProgram, src: Src, reader_varying: bool, pos: usize) -> Option<(bool, usize)> {
    let last = |insns: &[Insn], r: u16| {
        insns
            .iter()
            .rposition(|i| i.dst == r && !matches!(i.op, Op::StStore))
    };
    match src {
        Src::U(r) => {
            let end = if reader_varying {
                prog.uniform.len()
            } else {
                pos.min(prog.uniform.len())
            };
            last(&prog.uniform[..end], r).map(|p| (false, p))
        }
        Src::V(r) if reader_varying => {
            last(&prog.varying[..pos.min(prog.varying.len())], r).map(|p| (true, p))
        }
        _ => None,
    }
}

fn insn_at(prog: &VmProgram, varying: bool, pos: usize) -> Option<&Insn> {
    if varying {
        prog.varying.get(pos)
    } else {
        prog.uniform.get(pos)
    }
}

/// Emits the WGSL of shader op instruction `pos` of the varying (`true`) or uniform section.
///
/// # Errors
/// [`CodegenError::UnsupportedOp`] for a malformed call (unknown site, broken chain).
pub fn emit_insn(
    prog: &VmProgram,
    varying: bool,
    pos: usize,
    out: &mut String,
) -> Result<(), CodegenError> {
    let insn = insn_at(prog, varying, pos).ok_or(CodegenError::UnsupportedOp("shader op"))?;
    let sec = section_char(varying);
    match insn.op {
        Op::CallArg => {
            let _ = writeln!(
                out,
                "    let ca{sec}{pos}_0: f32 = {};\n    let ca{sec}{pos}_1: f32 = {};",
                operand(insn.b),
                operand(insn.c)
            );
        }
        Op::ShaderCall => {
            if !varying {
                return Err(CodegenError::UnsupportedOp("uniform shader call"));
            }
            let site = prog
                .shader_calls
                .get(insn.imm as usize)
                .ok_or(CodegenError::UnsupportedOp("shader call site"))?;
            // Walk the chain back: newest link first.
            let mut links: Vec<String> = Vec::new();
            let mut src = insn.a;
            let (mut rv, mut at) = (true, pos);
            while let Some((v, p)) = writer(prog, src, rv, at) {
                let Some(w) = insn_at(prog, v, p) else { break };
                if w.op != Op::CallArg {
                    break;
                }
                let s = section_char(v);
                links.push(format!("ca{s}{p}_1"));
                links.push(format!("ca{s}{p}_0"));
                src = w.a;
                (rv, at) = (v, p);
            }
            links.reverse();
            let call = call_expr(site, &links)?;
            let _ = writeln!(out, "    let sc{pos} = {call};");
        }
        Op::ShaderOut => {
            let (v, p) = writer(prog, insn.a, true, pos)
                .filter(|(v, _)| *v)
                .ok_or(CodegenError::UnsupportedOp("shader output without call"))?;
            if insn_at(prog, v, p).map(|i| i.op) != Some(Op::ShaderCall) {
                return Err(CodegenError::UnsupportedOp("shader output without call"));
            }
            let c = ["x", "y", "z", "w"]
                .get(insn.imm as usize)
                .copied()
                .unwrap_or("x");
            let _ = writeln!(out, "    vr{} = sc{p}.{c};", insn.dst);
        }
        _ => return Err(CodegenError::UnsupportedOp("not a shader op")),
    }
    Ok(())
}

/// The `lux_call` expression of `site` from its scalar argument names (chain order).
fn call_expr(site: &ShaderCallSite, args: &[String]) -> Result<String, CodegenError> {
    let t = &site.template;
    let need = t.arg_count() as usize;
    if args.len() < need {
        return Err(CodegenError::UnsupportedOp("shader call argument chain"));
    }
    let p = format!("u{}_n{}_", t.h8(), site.slot);
    let mut it = args.iter();
    let mut next = || it.next().cloned().unwrap_or_else(|| "0.0".to_owned());
    let mut ctx: Vec<String> = Vec::with_capacity(CtxField::ALL.len());
    for f in CtxField::ALL {
        let masked = site.ctx_mask.has(f);
        ctx.push(match (f.width(), f.is_u32(), masked) {
            (_, true, true) => format!("u32(max({}, 0.0))", next()),
            (_, true, false) => "0u".to_owned(),
            (1, false, true) => next(),
            (1, false, false) => "0.0".to_owned(),
            (n, false, true) => {
                let c: Vec<String> = (0..n).map(|_| next()).collect();
                format!("vec{n}<f32>({})", c.join(", "))
            }
            (n, false, false) => format!("vec{n}<f32>()"),
        });
    }
    let n_params = t.param_len.max(1);
    let params: Vec<String> = (0..n_params)
        .map(|k| {
            if k < t.param_len {
                format!("params[{}u]", site.param_base + k)
            } else {
                "0.0".to_owned()
            }
        })
        .collect();
    let n_frames = t.frames.len().max(1);
    let own: Vec<String> = (0..n_frames)
        .map(|k| {
            if t.flavour == Flavour::Pixel && k < t.frames.len() {
                let c: Vec<String> = (0..4).map(|_| next()).collect();
                format!("vec4<f32>({})", c.join(", "))
            } else {
                "vec4<f32>()".to_owned()
            }
        })
        .collect();
    let mut mode = 0u32;
    if t.opaque {
        for (k, &port) in site.frames.iter().enumerate().take(32) {
            if port != u16::MAX {
                mode |= 1 << k;
            }
        }
    }
    Ok(format!(
        "{p}lux_call({p}LuxCtx({}), i, frame_u.n, array<f32, {n_params}>({}), \
         array<vec4<f32>, {n_frames}>({}), {mode}u)",
        ctx.join(", "),
        params.join(", "),
        own.join(", ")
    ))
}
