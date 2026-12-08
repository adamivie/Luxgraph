/**
 * Starter sources for "New shader node" (07 §8.2 palette, 02 §10.1
 * flavours): one per M1 flavour, each documented inline, reflecting clean on
 * the real engine (pinned by `tests/real/shader-editor.spec.ts`) and showing
 * the directive grammar (params with range/label/unit, a texture input for
 * Image). No caps: ranges are UI defaults, values are unbounded.
 */

/** The executable flavours (Compute reflects but is E0706 in M1, so it has no template). */
export type ShaderFlavour = 'field' | 'pixel' | 'image';

export const SHADER_FLAVOURS: readonly ShaderFlavour[] = ['field', 'pixel', 'image'];

export interface ShaderTemplate {
  readonly flavour: ShaderFlavour;
  /** Palette label, e.g. "Field shader". */
  readonly label: string;
  /** One line for the template chooser. */
  readonly description: string;
  /** The WGSL source with `//! lux.*` directives. */
  readonly source: string;
}

const FIELD = `//! lux.node name="Gradient field" doc="Animated two-colour gradient across the stage."
//! lux.param gain : f32 = 1 range(0, 4) label("Gain")
//! lux.param speed : f32 = 0.25 range(-4, 4) unit(hz) label("Speed")
//! lux.param color : color = (1, 0.044, 0.107, 1) label("Colour")
//! lux.param color_b : color = (0.107, 0.479, 1, 1) label("Second colour")

// Field shader: field(ctx) runs for every pixel position of the stage and
// returns linear RGBW (vec4<f32>) or a scalar (f32).
//   ctx.uv      stage-normalised position (0..1)
//   ctx.pos     position in stage metres
//   ctx.time    seconds; ctx.beat beats
// Ranges are slider defaults, not limits: type any value in the inspector.
// Every lux.param names a member of struct Params (same order, same type).

struct Params { gain: f32, speed: f32, color: vec4<f32>, color_b: vec4<f32> }
@group(0) @binding(0) var<uniform> params: Params;

fn field(ctx: LuxCtx) -> vec4<f32> {
    let t = fract(ctx.uv.x + ctx.time * params.speed);
    let wave = 0.5 + 0.5 * sin(t * 6.2831853);
    return mix(params.color_b, params.color, wave) * params.gain;
}
`;

const PIXEL = `//! lux.node name="Chaser" doc="A comet that runs along every strand over its input."
//! lux.input src : frame
//! lux.param tail : f32 = 0.15 range(0.01, 1) label("Tail length")
//! lux.param speed : f32 = 0.5 range(-4, 4) unit(hz) label("Speed")
//! lux.param color : color = (0.202, 0.896, 1, 1) label("Colour")
//! lux.param under : f32 = 0.5 range(0, 1) label("Input level")

// Pixel shader: pixel(ctx, i) runs once per fixture pixel i and returns
// linear RGBW. It sees the patched layout: ctx.strand_u runs 0..1 along a
// strand, ctx.strand_index / ctx.prop_index identify it, ctx.prop_rand is a
// stable random per prop. lux_load(src, j) reads pixel j of the frame input.
// Ranges are slider defaults, not limits.

struct Params { tail: f32, speed: f32, color: vec4<f32>, under: f32 }
@group(0) @binding(0) var<uniform> params: Params;

fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    let head = fract(ctx.time * params.speed);
    let d = fract(head - ctx.strand_u);
    let comet = max(0.0, 1.0 - d / max(params.tail, 0.0001));
    return lux_load(src, i) * params.under + params.color * comet;
}
`;

const IMAGE = `//! lux.node name="Plasma image" doc="Palette plasma rendered as a texture, blended over its input."
//! lux.output out : texture size(512, 512)
//! lux.input src : texture
//! lux.param scale : f32 = 6 range(0.5, 32) curve(log) label("Scale")
//! lux.param speed : f32 = 0.5 range(-4, 4) unit(hz) label("Speed")
//! lux.param blend : f32 = 0 range(0, 1) label("Input blend")

// Image shader: image(uv, px) runs per texel of the output texture
// (size(512, 512) above; any size the GPU supports) and returns RGBA.
//   uv   0..1 across the texture, px the texel coordinate
//   lux_frame.time / lux_frame.beat for animation
// lux_sample(src, uv) reads the texture input with bilinear filtering.
// Ranges are slider defaults, not limits.

struct Params { scale: f32, speed: f32, blend: f32 }
@group(0) @binding(0) var<uniform> params: Params;
@group(1) @binding(0) var src: texture_2d<f32>;

fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    let t = lux_frame.time * params.speed;
    let p = (uv - vec2<f32>(0.5)) * params.scale;
    let v = sin(p.x + t) + sin(p.y * 1.3 - t) + sin(length(p) * 1.7 + t * 0.7);
    let plasma = lux_palette(v * 0.25 + 0.5);
    return vec4<f32>(mix(plasma, lux_sample(src, uv).rgb, params.blend), 1.0);
}
`;

const TEMPLATES: readonly ShaderTemplate[] = [
  {
    flavour: 'field',
    label: 'Field shader',
    description: 'WGSL per stage position: an animated two-colour gradient to start from.',
    source: FIELD,
  },
  {
    flavour: 'pixel',
    label: 'Pixel shader',
    description: 'WGSL per fixture pixel: a strand chaser over a frame input.',
    source: PIXEL,
  },
  {
    flavour: 'image',
    label: 'Image shader',
    description: 'WGSL per texel of a texture: a palette plasma over a texture input.',
    source: IMAGE,
  },
];

/** The templates, in chooser order (Field, Pixel, Image). */
export function shaderTemplates(): readonly ShaderTemplate[] {
  return TEMPLATES;
}

/** The template of a flavour. */
export function shaderTemplate(flavour: ShaderFlavour): ShaderTemplate {
  const t = TEMPLATES.find((x) => x.flavour === flavour);
  if (t === undefined) throw new Error(`no shader template for ${flavour}`);
  return t;
}

/** The flavour a source declares by its entry function (`fn field|pixel|image`), else null (Compute or none). */
export function flavourOf(source: string): ShaderFlavour | null {
  const found = SHADER_FLAVOURS.filter((f) => new RegExp(`\\bfn\\s+${f}\\s*\\(`).test(source));
  return found.length === 1 ? (found[0] ?? null) : null;
}
