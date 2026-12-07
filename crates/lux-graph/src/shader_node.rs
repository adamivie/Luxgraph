//! User WGSL shader nodes (02 §10): `Field`, `Pixel`, `Image` and `Compute` shaders written in
//! WGSL with `//! @param` / `//! @input` / `//! @output` directives.
//!
//! Compile path: [`parse_directives`] → [`reflect`] (naga `wgsl-in` front end + validator, so a
//! bad shader is an `E0701` diagnostic at compile time, never a GPU validation error at run
//! time) → a [`ShaderNodeType`] registered as an ordinary `NodeType` whose ports and params come
//! from the reflection. `Field`/`Pixel` shaders are kernel nodes (inlined by fusion on the GPU).
//! There is no CPU interpreter for user WGSL in M1: on the CPU backend a shader node outputs
//! transparent black and raises `W0702` (deliberate deviation, M1d-interfaces §10).
//! `Image`/`Compute` shaders are `GpuPass` nodes.
//!
//! Deviation: 02 §2 places the naga glue in `lux-render`; it lives here because reflection is
//! compile-side and must run without a GPU device (M1d-interfaces D6).
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_model::doc::graph::PortType;
use smol_str::SmolStr;
use thiserror::Error;

use crate::registry::{ParamDescriptor, PortDescriptor};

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
    let _ = src;
    unimplemented!("owner: graph agent")
}

/// Parse + validate with naga, check the entry point against the kind, inject loop guards.
///
/// # Errors
/// [`ShaderError`].
pub fn reflect(src: &str) -> Result<ShaderReflection, ShaderError> {
    let _ = src;
    unimplemented!("owner: graph agent")
}

/// A registered shader node type (one per distinct shader source hash).
#[derive(Clone, Debug)]
pub struct ShaderNodeType {
    /// Source hash (blake3 of the original text), part of the node type ref.
    pub hash: [u8; 32],
    /// Reflection.
    pub reflection: ShaderReflection,
}
