//! lux.param octaves : i32 = 5 range(1, 12)
struct Params { octaves: i32 }
@group(0) @binding(0) var<uniform> p: Params;
fn field(ctx: LuxCtx) -> f32 {
    return lux_fbm3(ctx.pos * 2.0 + vec3<f32>(0.0, 0.0, ctx.time), p.octaves, 2.0, 0.5);
}
