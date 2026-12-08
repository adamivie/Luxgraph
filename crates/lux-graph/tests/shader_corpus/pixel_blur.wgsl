//! lux.input src : frame
//! lux.param radius : i32 = 2 range(0, 64)
struct Params { radius: i32 }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    var acc = vec4<f32>(0.0);
    var n = 0.0;
    for (var k = -params.radius; k <= params.radius; k++) {
        let j = i32(i) + k;
        if (j >= 0) {
            acc += lux_load(src, u32(j));
            n += 1.0;
        }
    }
    return acc / max(n, 1.0);
}
