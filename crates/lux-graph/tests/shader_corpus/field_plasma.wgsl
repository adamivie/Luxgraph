//! lux.node name="Plasma" category="field"
//! lux.param speed : f32 = 0.5 range(0, 4) unit(hz)
//! lux.param scale : f32 = 3 range(0.1, 20) curve(log)
//! lux.param tint : color = #ff8000
struct Params { speed: f32, scale: f32, tint: vec4<f32> }
@group(0) @binding(0) var<uniform> params: Params;

fn wave(p: vec2<f32>, t: f32) -> f32 {
    return 0.5 + 0.5 * sin(p.x * params.scale + t) * cos(p.y * params.scale - t);
}

fn field(ctx: LuxCtx) -> vec4<f32> {
    let v = wave(ctx.uv, ctx.time * params.speed);
    return vec4<f32>(params.tint.xyz * v, 0.0);
}
