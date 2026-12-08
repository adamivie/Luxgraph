//! lux.node name="Chase"
//! lux.param span : f32 = 0.1 label("Width")
//! lux.param mode : enum(forward, backward) = forward
struct Params { span: f32, mode: u32 }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    var u = ctx.strand_u;
    if (params.mode == 1u) { u = 1.0 - u; }
    let head = fract(ctx.time * 0.25);
    let d = abs(u - head);
    let v = select(0.0, 1.0 - d / max(params.span, 1e-4), d < params.span);
    return vec4<f32>(lux_hsv2rgb(vec3<f32>(ctx.prop_rand, 1.0, v)), 0.0);
}
