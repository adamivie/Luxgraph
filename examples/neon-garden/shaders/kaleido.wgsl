//! lux.node name="Kaleido" doc="Folds the projector texture into a turning kaleidoscope."
//! lux.output out : texture size(64, 32)
//! lux.input src : texture
//! lux.param segments : f32 = 6.0 range(1, 24) label("Segments")
//! lux.param twist : f32 = 1.0 range(0, 1) label("Twist") doc("0 passes the source through")
//! lux.param speed : f32 = 0.1 range(0, 2) label("Speed") unit(hz)
//! An Image shader (02 §10.1): it runs once per texel of its 64×32 output texture, reading
//! the projector texture through `lux_sample`. Edit this file while the engine runs.
struct Params { segments: f32, twist: f32, speed: f32 }
@group(0) @binding(0) var<uniform> params: Params;
@group(1) @binding(0) var src: texture_2d<f32>;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    let p = uv - vec2<f32>(0.5);
    let r = length(p);
    // Angle of the texel, turning at `speed` revolutions per second.
    let a = atan2(p.y, p.x) + 6.2831855 * fract(lux_frame.time * params.speed);
    // Fold into one mirrored segment (a triangle wave: continuous, no hard edge).
    let seg = 6.2831855 / max(params.segments, 1.0);
    let f = abs(a - seg * floor(a / seg) - 0.5 * seg);
    let k = vec2<f32>(cos(f), sin(f)) * r + vec2<f32>(0.5);
    return lux_sample(src, mix(uv, k, params.twist));
}
