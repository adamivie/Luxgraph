/**
 * The names the LuxGraph shader prelude puts in scope of every user shader
 * (`crates/lux-graph/src/shader/prelude.wgsl`, M1c-B1 §1.3–§1.4), for
 * highlighting and completions. A unit test reads the prelude from the repo
 * and fails when a helper is missing here.
 */

export interface PreludeEntry {
  readonly name: string;
  /** Signature or type shown in completions. */
  readonly detail: string;
  readonly doc: string;
}

/** `lux_*` helper functions (pure; Rust twins in `prelude_ref.rs`). */
export const PRELUDE_FUNCTIONS: readonly PreludeEntry[] = [
  { name: 'lux_hash_u32', detail: '(x: u32) -> u32', doc: 'PCG hash, bit-exact on every backend.' },
  { name: 'lux_hash11', detail: '(x: u32) -> f32', doc: 'Hash to [0, 1).' },
  { name: 'lux_hash21', detail: '(v: vec2<u32>) -> f32', doc: 'Hash to [0, 1).' },
  { name: 'lux_hash31', detail: '(v: vec3<u32>) -> f32', doc: 'Hash to [0, 1).' },
  { name: 'lux_hash33', detail: '(v: vec3<u32>) -> vec3<f32>', doc: 'Three hashes to [0, 1).' },
  { name: 'lux_hashf11', detail: '(x: f32) -> f32', doc: 'Hash of the float bits to [0, 1).' },
  { name: 'lux_hashf21', detail: '(v: vec2<f32>) -> f32', doc: 'Hash of the float bits to [0, 1).' },
  { name: 'lux_hashf31', detail: '(v: vec3<f32>) -> f32', doc: 'Hash of the float bits to [0, 1).' },
  { name: 'lux_hashf33', detail: '(v: vec3<f32>) -> vec3<f32>', doc: 'Three hashes of the float bits.' },
  { name: 'lux_noise3', detail: '(p: vec3<f32>) -> f32', doc: 'Gradient noise, same as the Noise node.' },
  {
    name: 'lux_fbm3',
    detail: '(p: vec3<f32>, octaves: i32, lacunarity: f32, gain: f32) -> f32',
    doc: 'Fractal noise normalised to [0, 1]; no octave cap.',
  },
  { name: 'lux_worley3', detail: '(p: vec3<f32>) -> vec2<f32>', doc: 'Cellular noise: (F1, F2).' },
  { name: 'lux_hsv2rgb', detail: '(hsv: vec3<f32>) -> vec3<f32>', doc: 'HSV (hue in turns) to linear RGB.' },
  { name: 'lux_rgb2hsv', detail: '(rgb: vec3<f32>) -> vec3<f32>', doc: 'Linear RGB to HSV (hue in turns).' },
  { name: 'lux_lin_to_oklab', detail: '(c: vec3<f32>) -> vec3<f32>', doc: 'Linear RGB to OKLab.' },
  { name: 'lux_oklab_to_lin', detail: '(lab: vec3<f32>) -> vec3<f32>', doc: 'OKLab to linear RGB.' },
  { name: 'lux_rotate2', detail: '(p: vec2<f32>, rad: f32) -> vec2<f32>', doc: 'Counter-clockwise rotation.' },
  {
    name: 'lux_palette_cos',
    detail: '(t: f32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, d: vec3<f32>) -> vec3<f32>',
    doc: 'Cosine palette with explicit coefficients.',
  },
  { name: 'lux_palette', detail: '(t: f32) -> vec3<f32>', doc: 'Rainbow cosine palette.' },
  { name: 'lux_audio_band', detail: '(i: u32) -> f32', doc: 'Audio band level (0 until the audio graph exists).' },
  {
    name: 'lux_sample',
    detail: '(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32>',
    doc: 'Bilinear texture read, identical on every adapter.',
  },
  {
    name: 'lux_sample_level',
    detail: '(t: texture_2d<f32>, uv: vec2<f32>, lod: f32) -> vec4<f32>',
    doc: 'Trilinear texture read at a mip level.',
  },
];

/** Intrinsics rewritten by the engine (not prelude functions). */
export const PRELUDE_INTRINSICS: readonly PreludeEntry[] = [
  {
    name: 'lux_load',
    detail: '(input, j: u32) -> vec4<f32>',
    doc: 'Pixel j of a `lux.input NAME : frame` input (Pixel shaders).',
  },
];

/** Globals of the prelude. */
export const PRELUDE_GLOBALS: readonly PreludeEntry[] = [
  { name: 'lux_frame', detail: 'LuxFrame', doc: 'time, beat, dt and the output size (Image shaders, helpers).' },
];

/** Prelude struct types. */
export const PRELUDE_TYPES: readonly string[] = ['LuxCtx', 'LuxFrame'];

/** `LuxCtx` fields (02 §10.2). */
export const LUX_CTX_FIELDS: readonly PreludeEntry[] = [
  { name: 'pos', detail: 'vec3<f32>', doc: 'Position in stage metres.' },
  { name: 'pos_norm', detail: 'vec3<f32>', doc: 'Stage-normalised position (0..1).' },
  { name: 'normal', detail: 'vec3<f32>', doc: 'Zero in M1 (no stage normals).' },
  { name: 'uv', detail: 'vec2<f32>', doc: 'Default canvas coordinates (0..1).' },
  { name: 'strand_u', detail: 'f32', doc: 'Position along the strand (0..1).' },
  { name: 'strand_index', detail: 'u32', doc: 'Pixel index within its strand.' },
  { name: 'strand_len', detail: 'u32', doc: 'Pixels in the strand.' },
  { name: 'grid', detail: 'vec2<f32>', doc: 'Pixel coordinate in a matrix prop.' },
  { name: 'grid_size', detail: 'vec2<f32>', doc: 'Matrix size in pixels.' },
  { name: 'prop_index', detail: 'u32', doc: 'Index of the prop.' },
  { name: 'prop_rand', detail: 'f32', doc: 'Stable random value per prop.' },
  { name: 'pixel_rand', detail: 'f32', doc: 'Stable random value per pixel.' },
  { name: 'time', detail: 'f32', doc: 'Seconds.' },
  { name: 'beat', detail: 'f32', doc: 'Beats (mod 1024).' },
  { name: 'dt', detail: 'f32', doc: 'Frame duration in seconds.' },
];

/** `LuxFrame` fields. */
export const LUX_FRAME_FIELDS: readonly PreludeEntry[] = [
  { name: 'time', detail: 'f32', doc: 'Seconds.' },
  { name: 'beat', detail: 'f32', doc: 'Beats (mod 1024).' },
  { name: 'dt', detail: 'f32', doc: 'Frame duration in seconds.' },
  { name: 'size', detail: 'vec2<f32>', doc: 'Output size in texels.' },
];

/** Every prelude name a user shader may reference (functions, intrinsics, globals). */
export const PRELUDE_NAMES: ReadonlySet<string> = new Set(
  [...PRELUDE_FUNCTIONS, ...PRELUDE_INTRINSICS, ...PRELUDE_GLOBALS].map((e) => e.name),
);
