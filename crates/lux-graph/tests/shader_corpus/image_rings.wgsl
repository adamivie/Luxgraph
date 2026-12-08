//! lux.output out : texture size(256, 256)
//! lux.param rings : f32 = 8 range(1, 64)
//! lux.input src : texture
struct Params { rings: f32 }
@group(0) @binding(0) var<uniform> params: Params;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    let d = distance(uv, vec2<f32>(0.5));
    let r = 0.5 + 0.5 * cos(d * params.rings * 6.2831853 - lux_frame.time);
    let base = textureSample(src, smp, uv);
    return vec4<f32>(base.rgb * r, 1.0);
}
