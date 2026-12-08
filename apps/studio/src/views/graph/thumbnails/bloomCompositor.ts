/**
 * Thumbnail bloom (07 §7.10, VD-5 for node thumbnails): one shared WebGL2
 * context per editor (an `OffscreenCanvas` when available) applies the 2-level
 * bloom — threshold 0.8 display-referred luminance, radius 4/10 px at
 * thumbnail size, intensity 0.6 — to each decoded tap image and returns an
 * `ImageBitmap` the node's `<canvas>` shows. Low-FX uses the 1-level pass; no
 * WebGL2 → the un-bloomed bitmap (`supported: false`, recorded; VD-5 then runs
 * only where WebGL2 exists). Budget ≤ 0.3 ms GPU per update: a thumbnail is
 * 192×108, five tiny passes.
 *
 * Passes (all at image size): upload → bright pass (soft knee around the
 * threshold) → separable Gaussian H/V per level → composite
 * `base + intensity · mean(levels)`, alpha = max(base alpha, halo luminance)
 * so halos glow into the black where no stage pixel falls.
 *
 * Owner: panels agent.
 */

import { type TapImage } from './imageFrame';

export interface BloomSettings {
  readonly threshold: number;
  readonly radiiPx: readonly [number, number];
  readonly intensity: number;
  readonly levels: 1 | 2;
}

/** 07 §7.10 constants. */
export const THUMBNAIL_BLOOM: BloomSettings = { threshold: 0.8, radiiPx: [4, 10], intensity: 0.6, levels: 2 };
/** Low-FX: the 1-level pass (07 §7.6, §7.10). */
export const THUMBNAIL_BLOOM_LOW_FX: BloomSettings = { ...THUMBNAIL_BLOOM, levels: 1 };

export type RgbaImage = Extract<TapImage, { kind: 'rgba8' }>;

export interface BloomCompositor {
  /** Blooms an RGBA8 tap image (scalar taps are drawn by the swatch/sparkline instead). */
  readonly bloom: (image: RgbaImage, settings: BloomSettings) => Promise<ImageBitmap>;
  readonly supported: boolean;
  readonly dispose: () => void;
}

/** Taps of the separable Gaussian (one side, including the centre). */
export const BLUR_TAPS = 9;

/**
 * Normalized one-sided Gaussian weights and texel offsets for a blur of
 * `radiusPx` (σ = radius / 2, samples spread over the radius). The shader
 * uses them for both directions; the weights of the full kernel sum to 1.
 */
export function gaussianTaps(radiusPx: number): { readonly weights: Float32Array; readonly offsets: Float32Array } {
  const r = Math.max(0.5, radiusPx);
  const sigma = r / 2;
  const weights = new Float32Array(BLUR_TAPS);
  const offsets = new Float32Array(BLUR_TAPS);
  let sum = 0;
  for (let i = 0; i < BLUR_TAPS; i++) {
    const x = (i / (BLUR_TAPS - 1)) * r * 1.5;
    offsets[i] = x;
    const w = Math.exp(-(x * x) / (2 * sigma * sigma));
    weights[i] = w;
    sum += i === 0 ? w : 2 * w;
  }
  for (let i = 0; i < BLUR_TAPS; i++) weights[i] = (weights[i] ?? 0) / sum;
  return { weights, offsets };
}

/** Bright-pass response at display luminance `l` (the shader's soft knee, 0.1 wide). */
export function brightPass(l: number, threshold: number): number {
  const knee = 0.1;
  const t = Math.min(1, Math.max(0, (l - threshold + knee) / (2 * knee)));
  return t * t * (3 - 2 * t);
}

const VERT = `#version 300 es
in vec2 a_pos;
out vec2 v_uv;
void main() {
  v_uv = a_pos * 0.5 + 0.5;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}`;

const BRIGHT = `#version 300 es
precision mediump float;
uniform sampler2D u_src;
uniform float u_threshold;
in vec2 v_uv;
out vec4 o;
void main() {
  vec4 c = texture(u_src, v_uv);
  vec3 rgb = c.rgb * c.a;
  float l = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
  float t = clamp((l - u_threshold + 0.1) / 0.2, 0.0, 1.0);
  o = vec4(rgb * t * t * (3.0 - 2.0 * t), 1.0);
}`;

const BLUR = `#version 300 es
precision mediump float;
uniform sampler2D u_src;
uniform vec2 u_dir;
uniform float u_w[${String(BLUR_TAPS)}];
uniform float u_o[${String(BLUR_TAPS)}];
in vec2 v_uv;
out vec4 o;
void main() {
  vec3 acc = texture(u_src, v_uv).rgb * u_w[0];
  for (int i = 1; i < ${String(BLUR_TAPS)}; i++) {
    vec2 d = u_dir * u_o[i];
    acc += (texture(u_src, v_uv + d).rgb + texture(u_src, v_uv - d).rgb) * u_w[i];
  }
  o = vec4(acc, 1.0);
}`;

const COMPOSITE = `#version 300 es
precision mediump float;
uniform sampler2D u_src;
uniform sampler2D u_l0;
uniform sampler2D u_l1;
uniform float u_levels;
uniform float u_intensity;
in vec2 v_uv;
out vec4 o;
void main() {
  vec4 base = texture(u_src, v_uv);
  vec3 halo = texture(u_l0, v_uv).rgb;
  if (u_levels > 1.5) halo = (halo + texture(u_l1, v_uv).rgb) * 0.5;
  halo *= u_intensity;
  vec3 rgb = base.rgb * base.a + halo;
  float a = max(base.a, clamp(dot(halo, vec3(0.2126, 0.7152, 0.0722)) * 1.5, 0.0, 1.0));
  o = vec4(a > 0.0 ? min(rgb / a, vec3(1.0)) : vec3(0.0), a);
}`;

type Canvas = OffscreenCanvas | HTMLCanvasElement;

function makeCanvas(): Canvas | null {
  if (typeof OffscreenCanvas === 'function') return new OffscreenCanvas(1, 1);
  if (typeof document !== 'undefined') return document.createElement('canvas');
  return null;
}

function compile(gl: WebGL2RenderingContext, vs: string, fs: string): WebGLProgram | null {
  const shader = (type: number, src: string): WebGLShader | null => {
    const s = gl.createShader(type);
    if (s === null) return null;
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (gl.getShaderParameter(s, gl.COMPILE_STATUS) !== true) {
      gl.deleteShader(s);
      return null;
    }
    return s;
  };
  const v = shader(gl.VERTEX_SHADER, vs);
  const f = shader(gl.FRAGMENT_SHADER, fs);
  if (v === null || f === null) return null;
  const p = gl.createProgram();
  gl.attachShader(p, v);
  gl.attachShader(p, f);
  gl.bindAttribLocation(p, 0, 'a_pos');
  gl.linkProgram(p);
  gl.deleteShader(v);
  gl.deleteShader(f);
  if (gl.getProgramParameter(p, gl.LINK_STATUS) !== true) {
    gl.deleteProgram(p);
    return null;
  }
  return p;
}

interface Target {
  readonly tex: WebGLTexture;
  readonly fbo: WebGLFramebuffer;
}

/** Un-bloomed bitmap of an image (no WebGL2, or the GL path failed). */
function plainBitmap(image: RgbaImage): Promise<ImageBitmap> {
  // A rejection (never a throw): the caller drops the frame and keeps the last bitmap.
  if (typeof ImageData !== 'function' || typeof createImageBitmap !== 'function')
    return Promise.reject(new Error('no ImageBitmap support'));
  try {
    return createImageBitmap(new ImageData(new Uint8ClampedArray(image.texels), image.w, image.h));
  } catch (err) {
    return Promise.reject(err instanceof Error ? err : new Error(String(err)));
  }
}

class GlBloom {
  private readonly canvas: Canvas;
  private readonly gl: WebGL2RenderingContext;
  private readonly bright: WebGLProgram;
  private readonly blur: WebGLProgram;
  private readonly composite: WebGLProgram;
  private readonly src: WebGLTexture;
  private targets: Target[] = [];
  private size: readonly [number, number] = [0, 0];
  lost = false;

  constructor(
    canvas: Canvas,
    gl: WebGL2RenderingContext,
    programs: readonly [WebGLProgram, WebGLProgram, WebGLProgram],
  ) {
    this.canvas = canvas;
    this.gl = gl;
    [this.bright, this.blur, this.composite] = programs;
    const quad = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    this.src = this.texture();
    canvas.addEventListener('webglcontextlost', () => {
      this.lost = true;
    });
  }

  private texture(): WebGLTexture {
    const gl = this.gl;
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return t;
  }

  private resize(w: number, h: number): void {
    if (this.size[0] === w && this.size[1] === h) return;
    const gl = this.gl;
    for (const t of this.targets) {
      gl.deleteTexture(t.tex);
      gl.deleteFramebuffer(t.fbo);
    }
    // Bright, then two ping-pong buffers per level (H result, V result).
    this.targets = Array.from({ length: 5 }, () => {
      const tex = this.texture();
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      const fbo = gl.createFramebuffer();
      gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
      return { tex, fbo };
    });
    this.canvas.width = w;
    this.canvas.height = h;
    this.size = [w, h];
  }

  private pass(program: WebGLProgram, target: Target | null, textures: readonly WebGLTexture[]): void {
    const gl = this.gl;
    gl.bindFramebuffer(gl.FRAMEBUFFER, target === null ? null : target.fbo);
    gl.viewport(0, 0, this.size[0], this.size[1]);
    gl.useProgram(program);
    textures.forEach((t, i) => {
      gl.activeTexture(gl.TEXTURE0 + i);
      gl.bindTexture(gl.TEXTURE_2D, t);
    });
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  run(image: RgbaImage, s: BloomSettings): Promise<ImageBitmap> {
    const gl = this.gl;
    this.resize(image.w, image.h);
    const [bright, h0, v0, h1, v1] = this.targets;
    if (bright === undefined || h0 === undefined || v0 === undefined || h1 === undefined || v1 === undefined)
      return plainBitmap(image);
    gl.bindTexture(gl.TEXTURE_2D, this.src);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, image.w, image.h, 0, gl.RGBA, gl.UNSIGNED_BYTE, image.texels);

    gl.useProgram(this.bright);
    gl.uniform1i(gl.getUniformLocation(this.bright, 'u_src'), 0);
    gl.uniform1f(gl.getUniformLocation(this.bright, 'u_threshold'), s.threshold);
    this.pass(this.bright, bright, [this.src]);

    const levels: readonly (readonly [Target, Target, number])[] = [
      [h0, v0, s.radiiPx[0]],
      [h1, v1, s.radiiPx[1]],
    ];
    gl.useProgram(this.blur);
    gl.uniform1i(gl.getUniformLocation(this.blur, 'u_src'), 0);
    for (let i = 0; i < s.levels; i++) {
      const level = levels[i];
      if (level === undefined) continue;
      const [ht, vt, radius] = level;
      const { weights, offsets } = gaussianTaps(radius);
      gl.uniform1fv(gl.getUniformLocation(this.blur, 'u_w'), weights);
      gl.uniform1fv(gl.getUniformLocation(this.blur, 'u_o'), offsets);
      gl.uniform2f(gl.getUniformLocation(this.blur, 'u_dir'), 1 / image.w, 0);
      this.pass(this.blur, ht, [bright.tex]);
      gl.uniform2f(gl.getUniformLocation(this.blur, 'u_dir'), 0, 1 / image.h);
      this.pass(this.blur, vt, [ht.tex]);
    }

    gl.useProgram(this.composite);
    gl.uniform1i(gl.getUniformLocation(this.composite, 'u_src'), 0);
    gl.uniform1i(gl.getUniformLocation(this.composite, 'u_l0'), 1);
    gl.uniform1i(gl.getUniformLocation(this.composite, 'u_l1'), 2);
    gl.uniform1f(gl.getUniformLocation(this.composite, 'u_levels'), s.levels);
    gl.uniform1f(gl.getUniformLocation(this.composite, 'u_intensity'), s.intensity);
    this.pass(this.composite, null, [this.src, v0.tex, v1.tex]);

    if (this.canvas instanceof HTMLCanvasElement) return createImageBitmap(this.canvas);
    return Promise.resolve(this.canvas.transferToImageBitmap());
  }

  dispose(): void {
    const ext = this.gl.getExtension('WEBGL_lose_context');
    ext?.loseContext();
  }
}

function createGl(): GlBloom | null {
  const canvas = makeCanvas();
  if (canvas === null) return null;
  let gl: WebGL2RenderingContext | null;
  try {
    const ctx = canvas.getContext('webgl2', {
      alpha: true,
      premultipliedAlpha: false,
      antialias: false,
      preserveDrawingBuffer: false,
    });
    gl = ctx instanceof WebGL2RenderingContext ? ctx : null;
  } catch {
    gl = null;
  }
  if (gl === null) return null;
  const bright = compile(gl, VERT, BRIGHT);
  const blur = compile(gl, VERT, BLUR);
  const composite = compile(gl, VERT, COMPOSITE);
  if (bright === null || blur === null || composite === null) return null;
  return new GlBloom(canvas, gl, [bright, blur, composite]);
}

export function createBloomCompositor(): BloomCompositor {
  const gl = typeof WebGL2RenderingContext === 'undefined' ? null : createGl();
  return {
    supported: gl !== null,
    bloom: (image, settings) => {
      if (gl === null || gl.lost) return plainBitmap(image);
      try {
        return gl.run(image, settings);
      } catch {
        return plainBitmap(image);
      }
    },
    dispose: () => {
      gl?.dispose();
    },
  };
}
