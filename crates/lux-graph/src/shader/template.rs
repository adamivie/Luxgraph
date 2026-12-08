//! The rewritten, per-semantic-hash shader template shared by every instance of a shader
//! (M1c-B1 §2.2) and the reflection facts lowering and emission need.

use smol_str::SmolStr;

/// Shader flavour (02 §10.1).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Flavour {
    /// `fn field(ctx: LuxCtx) -> vec4<f32> | f32`: a lazy `Field·Color` / `Field·Scalar`.
    Field,
    /// `fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32>`: `Frame → Frame`.
    Pixel,
    /// `fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32>`: a `Texture` (render pass).
    Image,
    /// A free `@compute` entry point (reflected; not executable in M1, `E0706`).
    Compute,
}

impl Flavour {
    /// Name of the flavour function the user writes.
    #[must_use]
    pub const fn entry_name(self) -> &'static str {
        match self {
            Self::Field => "field",
            Self::Pixel => "pixel",
            Self::Image => "image",
            Self::Compute => "main",
        }
    }
}

/// One `LuxCtx` field (02 §10.2), in declaration order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CtxField {
    /// `pos: vec3<f32>`.
    Pos,
    /// `pos_norm: vec3<f32>`.
    PosNorm,
    /// `normal: vec3<f32>` (zero in M1, `I0705`).
    Normal,
    /// `uv: vec2<f32>`.
    Uv,
    /// `strand_u: f32`.
    StrandU,
    /// `strand_index: u32`.
    StrandIndex,
    /// `strand_len: u32`.
    StrandLen,
    /// `grid: vec2<f32>`.
    Grid,
    /// `grid_size: vec2<f32>`.
    GridSize,
    /// `prop_index: u32`.
    PropIndex,
    /// `prop_rand: f32`.
    PropRand,
    /// `pixel_rand: f32`.
    PixelRand,
    /// `time: f32`.
    Time,
    /// `beat: f32`.
    Beat,
    /// `dt: f32`.
    Dt,
}

impl CtxField {
    /// Every field in declaration order.
    pub const ALL: [Self; 15] = [
        Self::Pos,
        Self::PosNorm,
        Self::Normal,
        Self::Uv,
        Self::StrandU,
        Self::StrandIndex,
        Self::StrandLen,
        Self::Grid,
        Self::GridSize,
        Self::PropIndex,
        Self::PropRand,
        Self::PixelRand,
        Self::Time,
        Self::Beat,
        Self::Dt,
    ];

    /// Member name in `LuxCtx`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pos => "pos",
            Self::PosNorm => "pos_norm",
            Self::Normal => "normal",
            Self::Uv => "uv",
            Self::StrandU => "strand_u",
            Self::StrandIndex => "strand_index",
            Self::StrandLen => "strand_len",
            Self::Grid => "grid",
            Self::GridSize => "grid_size",
            Self::PropIndex => "prop_index",
            Self::PropRand => "prop_rand",
            Self::PixelRand => "pixel_rand",
            Self::Time => "time",
            Self::Beat => "beat",
            Self::Dt => "dt",
        }
    }

    /// Scalar component count.
    #[must_use]
    pub const fn width(self) -> u32 {
        match self {
            Self::Pos | Self::PosNorm | Self::Normal => 3,
            Self::Uv | Self::Grid | Self::GridSize => 2,
            _ => 1,
        }
    }

    /// True for `u32` members (passed as exact integer-valued f32 call arguments).
    #[must_use]
    pub const fn is_u32(self) -> bool {
        matches!(self, Self::StrandIndex | Self::StrandLen | Self::PropIndex)
    }

    /// True for fields that need the pixel table (topology), so a shader reading them cannot
    /// be evaluated on a texel grid (`E0202`).
    #[must_use]
    pub const fn pixel_bound(self) -> bool {
        matches!(
            self,
            Self::StrandU
                | Self::StrandIndex
                | Self::StrandLen
                | Self::Grid
                | Self::GridSize
                | Self::PropIndex
                | Self::PropRand
                | Self::PixelRand
        )
    }
}

/// Set of [`CtxField`]s a shader reads (bit = field index).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CtxMask(pub u16);

impl CtxMask {
    /// Every field.
    pub const ALL: Self = Self((1 << 15) - 1);

    /// True if `f` is read.
    #[must_use]
    pub const fn has(self, f: CtxField) -> bool {
        self.0 & (1 << f as u16) != 0
    }

    /// Adds `f`.
    pub fn insert(&mut self, f: CtxField) {
        self.0 |= 1 << f as u16;
    }

    /// The read fields in declaration order.
    pub fn fields(self) -> impl Iterator<Item = CtxField> {
        CtxField::ALL.into_iter().filter(move |f| self.has(*f))
    }

    /// Scalar argument count of the read fields.
    #[must_use]
    pub fn width(self) -> u32 {
        self.fields().map(CtxField::width).sum()
    }
}

/// WGSL type of one `Params` member and how it is filled from the f32 param block.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MemberType {
    /// `f32`: `p[o]`.
    F32,
    /// `i32`: `i32(floor(p[o] + 0.5))`.
    I32,
    /// `u32` (enum, bool-as-u32 or plain): `u32(max(floor(p[o] + 0.5), 0.0))`.
    U32,
    /// `bool`: `p[o] > 0.5`.
    Bool,
    /// `vecN<f32>` (N consecutive slots; colour = `vec4`).
    VecF(u8),
}

impl MemberType {
    /// Param block slots.
    #[must_use]
    pub const fn slots(self) -> u32 {
        match self {
            Self::VecF(n) => n as u32,
            _ => 1,
        }
    }
}

/// One member of the user's `Params` struct.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamMember {
    /// Member name (= param key).
    pub name: SmolStr,
    /// WGSL type.
    pub ty: MemberType,
    /// Offset relative to the shader's first user param slot.
    pub offset: u32,
}

/// The rewritten shader shared by every instance with the same semantic hash (M1c-B1 §2.2):
/// prelude + user code parsed with naga, `params` turned into a private variable filled by the
/// call wrapper, loop guards inserted at IR level (§7.1), compacted to what the flavour
/// function reaches and re-validated. Emission ([`crate::shader::emit`]) renames every
/// module-scope item with the per-instance prefix and writes WGSL through naga's backend.
#[derive(Clone, Debug)]
pub struct ShaderTemplate {
    /// `sha256` of the source with `//!` lines blanked (directive-only edits keep it).
    pub semantic_hash: [u8; 32],
    /// Flavour.
    pub flavour: Flavour,
    /// The Field function returns `f32` (`Field·Scalar`).
    pub scalar_out: bool,
    /// A Pixel shader with neighbour `lux_load`s (own kernel, inputs materialized).
    pub opaque: bool,
    /// Reads pixel-table fields (not texel-evaluable).
    pub pixel_bound: bool,
    /// LuxCtx fields read.
    pub ctx_mask: CtxMask,
    /// `Params` members in declaration order.
    pub params: Box<[ParamMember]>,
    /// Param block slots of all members.
    pub param_len: u32,
    /// Texture globals (input ports), in port order.
    pub textures: Box<[SmolStr]>,
    /// Frame inputs (Pixel), in port order.
    pub frames: Box<[SmolStr]>,
    /// Per-loop iteration limit (§7.1).
    pub loop_limit: u32,
    /// Per-invocation total loop iteration budget (§7.1).
    pub loop_budget: u32,
    /// The rewritten, validated module.
    pub module: naga::Module,
}

impl ShaderTemplate {
    /// Scalar call-argument count: masked ctx fields, then 4 per frame input (own-pixel
    /// values, Pixel only).
    #[must_use]
    pub fn arg_count(&self) -> u32 {
        let frames = if self.flavour == Flavour::Pixel {
            4 * u32::try_from(self.frames.len()).unwrap_or(0)
        } else {
            0
        };
        self.ctx_mask.width() + frames
    }

    /// First 8 hex digits of the semantic hash (the emission prefix `u<h8>_n<slot>_`).
    #[must_use]
    pub fn h8(&self) -> String {
        use std::fmt::Write as _;
        let mut s = String::with_capacity(8);
        for b in &self.semantic_hash[..4] {
            let _ = write!(s, "{b:02x}");
        }
        s
    }
}

/// A built Image-flavour shader node (02 §10.1): one render pass into its output texture
/// (`Step::ShaderImage`), executed by the GPU backend only.
#[derive(Clone, Debug)]
pub struct ImageShaderNode {
    /// The rewritten template.
    pub template: std::sync::Arc<ShaderTemplate>,
    /// Output width in texels.
    pub width: u32,
    /// Output height in texels.
    pub height: u32,
    /// Node-local offset of the first user param in the node's param block.
    pub param_local: u32,
    /// Absolute offset of the node's clock (`time`, `beat`, `dt`) in the instance's derived
    /// values (set by the compiler).
    pub derived: u32,
}

/// A built shader node that is not a pixel kernel.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ShaderBuilt {
    /// Image flavour.
    Image(ImageShaderNode),
}
