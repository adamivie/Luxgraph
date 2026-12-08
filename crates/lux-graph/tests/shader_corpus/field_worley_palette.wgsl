fn field(ctx: LuxCtx) -> vec4<f32> {
    let w = lux_worley3(ctx.pos * 4.0);
    let c = lux_palette(w.x + ctx.beat * 0.125);
    let lab = lux_lin_to_oklab(c);
    let back = lux_oklab_to_lin(lab);
    let r = lux_rotate2(ctx.uv - vec2<f32>(0.5), ctx.time);
    return vec4<f32>(back * (0.5 + 0.5 * r.x), lux_hashf11(ctx.pixel_rand));
}
