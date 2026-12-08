//! lux.input a : frame
//! lux.input b : frame
//! lux.param mix_amt : f32 = 0.5 range(0, 1)
struct Params { mix_amt: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    return mix(lux_load(a, i), lux_load(b, i), params.mix_amt);
}
