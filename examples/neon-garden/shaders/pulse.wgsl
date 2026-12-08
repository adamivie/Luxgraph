//! lux.node name="Pulse"
//! lux.param speed : f32 = 1.0 range(0, 8) label("Speed") unit(hz)
//! A pulse that travels along each strand. Edit this file while the engine runs: the node
//! reloads (02 §10.4).
struct Params { speed: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    // 0.5 + 0.5·sin(2π(u − t·speed)), with the sine's argument kept in [−π, π].
    let ph = fract(ctx.strand_u - ctx.time * params.speed);
    let w = 0.5 - 0.5 * sin(6.2831855 * ph - 3.1415927);
    return vec4<f32>(w, w * 0.3, w * 0.1, 0.0);
}
