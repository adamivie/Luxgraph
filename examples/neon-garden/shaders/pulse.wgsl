//! @kind pixel
//! @param speed: f32 = 1.0 [0, 8]
//! @param tint: color = (1, 0.3, 0.1, 1)
//! A pulse that travels along each strand. Edit this file while the engine runs: the node
//! reloads (02 §10.4).
struct PixelCtx { index: u32, strand_u: f32 }
struct Ctx { t: f32 }
fn pixel(px: PixelCtx, ctx: Ctx) -> vec4<f32> {
    let w = 0.5 + 0.5 * sin(6.2831855 * (px.strand_u - ctx.t));
    return vec4<f32>(w, w * 0.3, w * 0.1, 1.0);
}
