//! lux.node name="Chase" loop_limit=4096 loop_budget=1048576
//! lux.param span : f32 = 0.1 range(0, 1) label("Width")
//! lux.param mode : enum(forward, backward) = forward
//! lux.param tint : color = #ff8000
//! Free text after `//!` is documentation.
struct Params { span: f32, mode: u32, tint: vec4<f32> }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    let head = fract(ctx.time * 0.25);
    let d = abs(ctx.strand_u - head);
    return params.tint * select(0.0, 1.0 - d / params.span, d < params.span);
}
