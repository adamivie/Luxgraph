//! Kernel binding ABI (02 §7.4). Normative constants shared by codegen (graph owner), the GPU
//! executor (gpu owner) and the mixer GPU kernels (mixer owner).
//!
//! | Group | Binding | Content |
//! |---|---|---|
//! | 0 | 0 | `Params` uniform (ParamBlock slice of the graph) |
//! | 0 | 1 | `FrameU` uniform (time, phases as Derived, seed, N) |
//! | 0 | 2 | `domain_idx: array<u32>` (selection → pixel index) |
//! | 1 | 0.. | shared PixelTable columns (pos, uv, strand, index …) |
//! | 2 | 0.. | per-kernel I/O ([`IoBinding`]) |
//!
//! Frames are stored as `rgbw: array<vec2<u32>>` (two `pack2x16float` words per pixel) plus
//! `alpha: array<f32>`.

/// Group of the uniforms.
pub const GROUP_UNIFORMS: u32 = 0;
/// Group of the shared PixelTable columns.
pub const GROUP_PIXELS: u32 = 1;
/// Group of the per-kernel I/O.
pub const GROUP_IO: u32 = 2;
/// Entry point of every generated kernel.
pub const ENTRY_POINT: &str = "main";
/// Pixels-domain workgroup size (1-D).
pub const WORKGROUP_PIXELS: u32 = 256;
/// Texels-domain workgroup size (2-D, each side).
pub const WORKGROUP_TEXELS: u32 = 16;
/// Storage buffers per stage the codegen assumes when the adapter reports at least this many.
pub const MAX_STORAGE_BUFFERS: u32 = 8;
/// Bytes per pixel of a GPU frame (`vec2<u32>` rgbw + f32 α).
pub const FRAME_BYTES_PER_PIXEL: u64 = 12;

/// One group-2 binding of a kernel.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IoBinding {
    /// Read-only frame (rgbw + α = 2 storage buffers).
    FrameIn,
    /// Read-write frame output.
    FrameOut,
    /// Read-only materialized field (`array<f32>` × elem width).
    FieldIn,
    /// Read-write materialized field.
    FieldOut,
    /// Per-pixel state buffer (read-write).
    State,
    /// Sampled texture + sampler.
    TextureIn,
    /// `texture_storage_2d<rgba16float, write>`.
    TextureOut,
}
