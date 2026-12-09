/**
 * WebGL2 renderer backend (reference backend for goldens and SwiftShader CI;
 * docs/dev/M1c-frontend.md §3.2). Needs `EXT_color_buffer_float` for the
 * `RGBA16F` HDR target; without it bloom runs on an `RGBA8` target with the
 * exposure pre-applied (low-FX look, flagged in stats).
 *
 * Passes per frame: bulbs (instanced, additive, HDR) → bloom mip chain →
 * composite (AgX + sRGB over the theme background) → grid (screen blend) →
 * overlays (selection / hover / health / walk rings, wiring line strip).
 * Labels, the gizmo and canvas bounds are DOM/SVG overlays drawn by the
 * Stage view, so those layers are accepted and ignored here.
 *
 * Owner: stage agent.
 */

import { type PixelGeometry } from '../lxpg';
import { type OverlayLayer, type ViewportQuality, type ViewportTheme } from '../protocol';
import {
  BULB_FS,
  BULB_VS,
  COMPOSITE_FS,
  DOWN_FS,
  FULL_VS,
  GRID_FS,
  GRID_VS,
  RING_FS,
  RING_VS,
  TABLE_W,
  UP_FS,
  WIRE_FS,
  WIRE_VS,
  XFORM_W,
} from './shaders';
import { emitterBoxes, minClipW, spriteFrame, type SpriteLimits, unionBox } from './bulbSprites';
import {
  type BackendFactory,
  type ColourFrame,
  type FrameParams,
  type PickResult,
  type RendererBackend,
} from './types';

type GL = WebGL2RenderingContext;

interface Program {
  readonly prog: WebGLProgram;
  readonly u: (name: string) => WebGLUniformLocation | null;
}

interface Target {
  readonly fb: WebGLFramebuffer;
  readonly tex: WebGLTexture;
  readonly w: number;
  readonly h: number;
}

interface Overlay {
  readonly ranges: Uint32Array;
  readonly color: readonly [number, number, number] | null;
}

/** Default bulb diameter when the emitter table carries none (`bulb_m = 0`). */
const DEFAULT_BULB_M = 0.035;

function compile(gl: GL, vs: string, fs: string): Program {
  const prog = gl.createProgram();
  for (const [type, src] of [
    [gl.VERTEX_SHADER, vs],
    [gl.FRAGMENT_SHADER, fs],
  ] as const) {
    const sh = gl.createShader(type);
    if (sh === null) throw new Error('createShader failed');
    gl.shaderSource(sh, src);
    gl.compileShader(sh);
    if (gl.getShaderParameter(sh, gl.COMPILE_STATUS) !== true && !gl.isContextLost())
      throw new Error(`shader compile failed: ${gl.getShaderInfoLog(sh) ?? ''}`);
    gl.attachShader(prog, sh);
  }
  gl.linkProgram(prog);
  if (gl.getProgramParameter(prog, gl.LINK_STATUS) !== true && !gl.isContextLost())
    throw new Error(`program link failed: ${gl.getProgramInfoLog(prog) ?? ''}`);
  const cache = new Map<string, WebGLUniformLocation | null>();
  return {
    prog,
    u: (name) => {
      if (!cache.has(name)) cache.set(name, gl.getUniformLocation(prog, name));
      return cache.get(name) ?? null;
    },
  };
}

/** Estimated bulb size from the geometry: emitter `bulb_m`, else the mean spacing of the bounding area. */
/** Bytes per pixel of each colour format on the wire (and in the decoded frame). */
const BYTES_PER_PIXEL = { rgb8: 3, rgb565: 2, rgbw8: 4, rgb16f: 6 } as const;

export function estimateBulbM(g: PixelGeometry): number {
  const sized = g.emitters.filter((e) => e.bulbM > 0 && e.len > 0);
  if (sized.length > 0) return sized.reduce((s, e) => s + e.bulbM * e.len, 0) / sized.reduce((s, e) => s + e.len, 0);
  const pos = g.pos;
  if (pos === null || g.len < 2) return DEFAULT_BULB_M;
  // Mean nearest-neighbour distance along wire order (sampled): props are wired along their shape.
  const step = Math.max(1, Math.floor(g.len / 4096));
  const d: number[] = [];
  for (let i = 0; i + step < g.len; i += step) {
    const j = i + 1;
    const dx = (pos[j * 3] ?? 0) - (pos[i * 3] ?? 0);
    const dy = (pos[j * 3 + 1] ?? 0) - (pos[i * 3 + 1] ?? 0);
    const dz = (pos[j * 3 + 2] ?? 0) - (pos[i * 3 + 2] ?? 0);
    const v = Math.hypot(dx, dy, dz);
    if (v > 1e-5 && Number.isFinite(v)) d.push(v);
  }
  if (d.length === 0) return DEFAULT_BULB_M;
  d.sort((a, b) => a - b);
  const median = d[d.length >> 1] ?? DEFAULT_BULB_M;
  return Math.min(0.1, Math.max(0.004, median * 0.7));
}

export const createWebgl2Backend: BackendFactory = (canvas) => {
  const attrs: WebGLContextAttributes = {
    alpha: false,
    antialias: false,
    depth: false,
    premultipliedAlpha: false,
    preserveDrawingBuffer: true,
    powerPreference: 'high-performance',
  };
  // Branch per canvas type so each `getContext` overload resolves to the WebGL2 context.
  const gl: GL | null =
    'transferControlToOffscreen' in canvas ? canvas.getContext('webgl2', attrs) : canvas.getContext('webgl2', attrs);
  if (gl === null) return Promise.reject(new Error('WebGL2 unavailable'));
  try {
    return Promise.resolve(build(gl, canvas));
  } catch (err) {
    return Promise.reject(err instanceof Error ? err : new Error(String(err)));
  }
};

function build(gl: GL, canvas: OffscreenCanvas | HTMLCanvasElement): RendererBackend {
  const floatTargets = gl.getExtension('EXT_color_buffer_float') !== null;
  const timer = gl.getExtension('EXT_disjoint_timer_query_webgl2') as {
    readonly TIME_ELAPSED_EXT: number;
    readonly GPU_DISJOINT_EXT: number;
  } | null;

  const bulb = compile(gl, BULB_VS, BULB_FS);
  const ring = compile(gl, RING_VS, RING_FS);
  const wire = compile(gl, WIRE_VS, WIRE_FS);
  const grid = compile(gl, GRID_VS, GRID_FS);
  const down = compile(gl, FULL_VS, DOWN_FS);
  const up = compile(gl, FULL_VS, UP_FS);
  const composite = compile(gl, FULL_VS, COMPOSITE_FS);

  // Static buffers: unit quad corners and the floor grid.
  const quadVao = gl.createVertexArray();
  gl.bindVertexArray(quadVao);
  const quadBuf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, quadBuf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

  const gridVao = gl.createVertexArray();
  gl.bindVertexArray(gridVao);
  const gridLines: number[] = [];
  const R = 40;
  for (let i = -R; i <= R; i += 1) {
    const major = i % 5 === 0 ? 1 : 0;
    gridLines.push(i, -R, major, i, R, major, -R, i, major, R, i, major);
  }
  const gridBuf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, gridBuf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(gridLines), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 0, 0);
  const gridVertexCount = gridLines.length / 3;
  const emptyVao = gl.createVertexArray();
  // Bulb sprites from vertex attributes (the fast path, `drawBulbs`): the static world
  // positions, and rgbw8 colours as the wire carries them.
  const attrVao = gl.createVertexArray();
  const posBuf = gl.createBuffer();
  const colBuf = gl.createBuffer();
  gl.bindVertexArray(null);
  // The colour attribute is integer: while its array is disabled (the table path) the generic
  // value must be integer too, or WebGL rejects the draw (a type mismatch).
  gl.vertexAttribI4ui(3, 0, 0, 0, 0);

  const newTex = (): WebGLTexture => {
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return t;
  };

  let theme: ViewportTheme | null = null;
  /** Diagnostics probe (`setProbe`): 1 = bulbs as 1-pixel sprites. */
  let probe = 0;
  let quality: ViewportQuality = { bloom: true, bloomScale: 0.5, bloomLevels: 5, msaa: 0, maxPoints: 1_000_000 };
  let geometry: PixelGeometry | null = null;
  let bulbM = DEFAULT_BULB_M;
  let posTex: WebGLTexture | null = null;
  let emitTex: WebGLTexture | null = null;
  let xformTex: WebGLTexture | null = null;
  let xformCount = 0;
  let xformActive = 0;
  const xformSet = new Set<number>();
  /** CPU copies of the active emitter transforms (sprite bound, bulbSprites.ts). */
  const xformMats = new Map<number, Float32Array>();
  /** Per-emitter local bounds and their union (sprite bound). */
  let emitBoxes: Float32Array = new Float32Array(0);
  let sceneBox: Float32Array = new Float32Array(0);
  const pointSize = gl.getParameter(gl.ALIASED_POINT_SIZE_RANGE) as Float32Array | null;
  const viewportDims = gl.getParameter(gl.MAX_VIEWPORT_DIMS) as Int32Array | null;
  const spriteLimits: SpriteLimits = {
    maxPointSize: pointSize?.[1] ?? 1,
    maxViewport: [viewportDims?.[0] ?? 0, viewportDims?.[1] ?? 0],
  };
  /** Bulb draws per primitive since the last stats read (sprites vs the quad fallback). */
  const bulbDraws = { points: 0, quads: 0, attrPos: 0, attrCol: 0 };
  /** The colour table the draws read (the newest upload). */
  let colTex: WebGLTexture | null = null;
  /**
   * Two colour tables, written alternately: an upload never targets the texture the previous
   * frame's draw may still be reading on the GPU, so the driver neither waits for that draw nor
   * copies the texture to rename it.
   */
  const colTexes: [WebGLTexture | null, WebGLTexture | null] = [null, null];
  const colKeys: [string, string] = ['', ''];
  let colNext: 0 | 1 = 0;
  /** The newest colour frame; `bits`: of each sRGB code (5: rgb565, 8: rgb8 / rgbw8), 0: linear. */
  let colFrame: { first: number; count: number; decimate: number; bits: 0 | 5 | 8; white: boolean } | null = null;
  /** Bytes per pixel of the colours in `colBuf` (0: none there: only rgbw8 goes there). */
  let colAttrBytes = 0;
  let colBufBytes = 0;
  /** The newest frame not yet in `colTex` (uploaded there only when a draw needs the table). */
  let pendingTex: ColourFrame | null = null;
  /** The world positions are in `posBuf` (len × 3 floats). */
  let posAttr = false;
  const overlays = new Map<OverlayLayer, Overlay>();
  let width = 1;
  let height = 1;
  let dprCur = 1;
  let hdr: Target | null = null;
  let bloomChain: Target[] = [];
  let pickTarget: Target | null = null;
  let lastParams: FrameParams | null = null;
  let gpuMs: number | null = null;
  let gpuSamples: number[] = [];
  /** Per timed frame: one query per phase (bulbs, bloom, composite + overlays), sequential. */
  const queries: (readonly WebGLQuery[])[] = [];
  let phaseSamples: number[][] = [[], [], []];

  const makeTarget = (w: number, h: number, hdrFormat: boolean, linear: boolean): Target => {
    const tex = newTex();
    if (linear) {
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    }
    const f = hdrFormat && floatTargets;
    gl.texStorage2D(gl.TEXTURE_2D, 1, f ? gl.RGBA16F : gl.RGBA8, w, h);
    const fb = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    return { fb, tex, w, h };
  };
  const dropTarget = (t: Target | null): void => {
    if (t === null) return;
    gl.deleteFramebuffer(t.fb);
    gl.deleteTexture(t.tex);
  };

  const rebuildTargets = (): void => {
    dropTarget(hdr);
    bloomChain.forEach(dropTarget);
    dropTarget(pickTarget);
    pickTarget = null;
    hdr = makeTarget(width, height, true, true);
    bloomChain = [];
    if (quality.bloom) {
      let w = Math.max(1, Math.round(width * quality.bloomScale));
      let h = Math.max(1, Math.round(height * quality.bloomScale));
      for (let i = 0; i < quality.bloomLevels && w >= 2 && h >= 2; i += 1) {
        bloomChain.push(makeTarget(w, h, true, true));
        w = Math.max(1, w >> 1);
        h = Math.max(1, h >> 1);
      }
    }
  };

  /** Uploads `count × comps` values of a per-pixel table into a 2048-wide texture without copying. */
  const uploadTable = (
    tex: WebGLTexture,
    internal: number,
    format: number,
    type: number,
    data: ArrayBufferView & { subarray: (a: number, b: number) => ArrayBufferView },
    count: number,
    comps: number,
    allocate: boolean,
  ): void => {
    const rows = Math.max(1, Math.ceil(count / TABLE_W));
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    if (allocate) gl.texStorage2D(gl.TEXTURE_2D, 1, internal, TABLE_W, rows);
    const full = Math.floor(count / TABLE_W);
    if (full > 0)
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, TABLE_W, full, format, type, data.subarray(0, full * TABLE_W * comps));
    const rest = count - full * TABLE_W;
    if (rest > 0)
      gl.texSubImage2D(
        gl.TEXTURE_2D,
        0,
        0,
        full,
        rest,
        1,
        format,
        type,
        data.subarray(full * TABLE_W * comps, count * comps),
      );
  };

  const setGeometry = (g: PixelGeometry): void => {
    geometry = g;
    bulbM = estimateBulbM(g);
    if (posTex !== null) gl.deleteTexture(posTex);
    if (emitTex !== null) gl.deleteTexture(emitTex);
    if (xformTex !== null) gl.deleteTexture(xformTex);
    posTex = newTex();
    emitTex = newTex();
    const n = Math.max(1, g.len);
    const pos = g.pos ?? new Float32Array(n * 3).fill(Number.NaN);
    uploadTable(posTex, gl.RGB32F, gl.RGB, gl.FLOAT, pos, g.len, 3, true);
    gl.bindBuffer(gl.ARRAY_BUFFER, posBuf);
    gl.bufferData(gl.ARRAY_BUFFER, pos.subarray(0, g.len * 3), gl.STATIC_DRAW);
    gl.bindBuffer(gl.ARRAY_BUFFER, null);
    posAttr = g.len > 0;
    const emit = g.emitter ?? new Uint32Array(n);
    uploadTable(emitTex, gl.R32UI, gl.RED_INTEGER, gl.UNSIGNED_INT, emit, g.len, 1, true);
    // Per-emitter transforms: identity everywhere, rows updated on demand.
    xformCount = Math.max(1, g.emitters.length);
    const texels = xformCount * 4;
    const rows = Math.ceil(texels / XFORM_W);
    const init = new Float32Array(XFORM_W * rows * 4);
    for (let e = 0; e < xformCount; e += 1) {
      const b = e * 16;
      init[b] = init[b + 5] = init[b + 10] = init[b + 15] = 1;
    }
    xformTex = newTex();
    gl.bindTexture(gl.TEXTURE_2D, xformTex);
    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA32F, XFORM_W, rows);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, XFORM_W, rows, gl.RGBA, gl.FLOAT, init);
    xformSet.clear();
    xformMats.clear();
    xformActive = 0;
    emitBoxes = emitterBoxes(g.pos, g.emitter, g.len, g.emitters.length);
    sceneBox = unionBox(emitBoxes);
  };

  const setEmitterTransform = (emitter: number, mat4: Float32Array | null): void => {
    if (xformTex === null || emitter < 0 || emitter >= xformCount) return;
    const m = mat4 ?? new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    if (mat4 === null) {
      xformSet.delete(emitter);
      xformMats.delete(emitter);
    } else {
      xformSet.add(emitter);
      xformMats.set(emitter, Float32Array.from(m));
    }
    xformActive = xformSet.size;
    gl.bindTexture(gl.TEXTURE_2D, xformTex);
    const t = emitter * 4;
    // An emitter's 4 texels never straddle a row (XFORM_W is a multiple of 4).
    gl.texSubImage2D(gl.TEXTURE_2D, 0, t % XFORM_W, Math.floor(t / XFORM_W), 4, 1, gl.RGBA, gl.FLOAT, m);
  };

  /** Uploads `frame` into the colour table (the texelFetch path). */
  const uploadColourTable = (frame: ColourFrame): void => {
    const count = Math.max(0, frame.count);
    const rows = Math.max(1, Math.ceil(count / TABLE_W));
    const key = `${frame.format}:${String(rows)}`;
    let internal: number = gl.RGB8;
    let format: number = gl.RGB;
    let type: number = gl.UNSIGNED_BYTE;
    let comps = 3;
    let data: Uint8Array | Uint16Array = frame.data;
    if (frame.format === 'rgb565') {
      internal = gl.RGB565;
      type = gl.UNSIGNED_SHORT_5_6_5;
      comps = 1;
      data = new Uint16Array(frame.data.buffer, frame.data.byteOffset, Math.floor(frame.data.byteLength / 2));
    } else if (frame.format === 'rgbw8') {
      internal = gl.RGBA8;
      format = gl.RGBA;
      comps = 4;
    } else if (frame.format === 'rgb16f') {
      internal = gl.RGB16F;
      type = gl.HALF_FLOAT;
      data = new Uint16Array(frame.data.buffer, frame.data.byteOffset, Math.floor(frame.data.byteLength / 2));
    }
    const usable = Math.min(count, Math.floor(data.length / comps));
    const slot = colNext;
    colNext = slot === 0 ? 1 : 0;
    let tex = colTexes[slot];
    if (tex === null || key !== colKeys[slot]) {
      if (tex !== null) gl.deleteTexture(tex);
      tex = newTex();
      colTexes[slot] = tex;
      colKeys[slot] = key;
      gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texStorage2D(gl.TEXTURE_2D, 1, internal, TABLE_W, rows);
    }
    uploadTable(tex, internal, format, type, data, usable, comps, false);
    colTex = tex;
  };

  /**
   * A new colour frame. rgbw8 bytes go as decoded (no repacking) into `colBuf` for the
   * attribute path: 4 bytes per pixel, a stride Metal reads natively. ANGLE's Metal backend
   * converts a vertex buffer whose stride is not a multiple of 4 on every upload, so rgb565
   * (2 bytes) and rgb8 (3) stay in their native textures. The table texture is filled only
   * when a draw needs it (`flushColourTable`).
   */
  const uploadColours = (frame: ColourFrame): void => {
    const bytes = BYTES_PER_PIXEL[frame.format];
    const usable = Math.min(Math.max(0, frame.count), Math.floor(frame.data.byteLength / bytes));
    colAttrBytes = 0;
    if (frame.format === 'rgbw8' && usable > 0) {
      const n = usable * bytes;
      gl.bindBuffer(gl.ARRAY_BUFFER, colBuf);
      if (n > colBufBytes) {
        gl.bufferData(gl.ARRAY_BUFFER, frame.data.subarray(0, n), gl.STREAM_DRAW);
        colBufBytes = n;
      } else {
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, frame.data.subarray(0, n));
      }
      gl.bindBuffer(gl.ARRAY_BUFFER, null);
      colAttrBytes = bytes;
    }
    pendingTex = frame;
    colFrame = {
      first: frame.first,
      count: usable,
      decimate: Math.max(1, frame.decimate),
      bits: frame.format === 'rgb16f' ? 0 : frame.format === 'rgb565' ? 5 : 8,
      white: frame.format === 'rgbw8',
    };
  };

  /** Brings the colour table up to date with the newest frame (the texelFetch path). */
  const flushColourTable = (): void => {
    if (pendingTex === null) return;
    uploadColourTable(pendingTex);
    pendingTex = null;
  };

  const bindTables = (p: Program, params: FrameParams): void => {
    gl.uniformMatrix4fv(p.u('u_viewProj'), false, params.camera.viewProj);
    gl.uniform2f(p.u('u_viewport'), width, height);
    gl.uniform1f(p.u('u_proj11'), params.camera.proj[5] ?? 1);
    gl.uniform1i(p.u('u_ortho'), (params.camera.proj[15] ?? 0) === 1 ? 1 : 0);
    gl.uniform1i(p.u('u_len'), geometry?.len ?? 0);
    gl.uniform1i(p.u('u_hasXform'), xformActive > 0 ? 1 : 0);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, posTex);
    gl.uniform1i(p.u('u_pos'), 0);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, emitTex);
    gl.uniform1i(p.u('u_emit'), 1);
    gl.activeTexture(gl.TEXTURE2);
    gl.bindTexture(gl.TEXTURE_2D, xformTex);
    gl.uniform1i(p.u('u_xform'), 2);
  };

  /** Instance count and extra step for the bulb pass under the point budget. */
  const bulbInstances = (): {
    readonly n: number;
    readonly step: number;
    readonly first: number;
    readonly d: number;
    readonly cols: number;
  } => {
    const g = geometry;
    if (g === null) return { n: 0, step: 1, first: 0, d: 1, cols: 0 };
    const f = colFrame;
    const first = f?.first ?? 0;
    const d = f?.decimate ?? Math.max(1, Math.ceil(g.len / quality.maxPoints));
    const total = f !== null ? f.count : Math.ceil(g.len / d);
    const step = Math.max(1, Math.ceil(total / Math.max(1, quality.maxPoints)));
    return { n: Math.ceil(total / step), step, first, d, cols: f?.count ?? 0 };
  };

  /** Lower bound of every bulb's clip w this frame (bulbSprites.ts). */
  const bulbMinW = (viewProj: ArrayLike<number>): number => {
    if (xformSet.size === 0) return minClipW(viewProj, sceneBox, 0, null);
    let w = Infinity;
    for (let b = 0; b + 6 <= emitBoxes.length; b += 6)
      w = Math.min(w, minClipW(viewProj, emitBoxes, b, xformMats.get(b / 6) ?? null));
    return w;
  };

  const drawBulbs = (params: FrameParams, pick: boolean): number => {
    const { n, step, first, d, cols } = bulbInstances();
    if (n === 0 || posTex === null) return 0;
    const cam = params.camera;
    const bulbR = bulbM * 0.5 * params.bulbScale * Math.sqrt(d * step);
    const ortho = (cam.proj[15] ?? 0) === 1;
    const sprite = spriteFrame(
      spriteLimits,
      width,
      height,
      cam.proj[5] ?? 1,
      ortho,
      bulbR,
      pick ? 1 : 2.6,
      1.1,
      ortho ? Infinity : bulbMinW(cam.viewProj),
    );
    // Sprites read the bulb's static world position as a vertex attribute, and an rgbw8
    // colour as the wire carries it (strided by decimation × step; WebGL caps a stride at
    // 255 bytes). Transformed emitters and the quad fallback read positions from the tables;
    // rgb565, rgb8 and rgb16f colours come from their native textures (texelFetch).
    const len = geometry?.len ?? 0;
    const posStride = d * step * 12;
    const attrPos = sprite !== null && posAttr && xformActive === 0 && posStride <= 255 && first < len;
    const colStride = step * colAttrBytes;
    const attrCol = attrPos && colAttrBytes > 0 && cols > 0 && colStride <= 255;
    let count = n;
    if (attrPos) count = Math.min(count, Math.floor((len - 1 - first) / (d * step)) + 1);
    if (attrCol) count = Math.min(count, Math.ceil(cols / step));
    else flushColourTable();
    gl.useProgram(bulb.prog);
    bindTables(bulb, params);
    gl.activeTexture(gl.TEXTURE3);
    gl.bindTexture(gl.TEXTURE_2D, colTex);
    gl.uniform1i(bulb.u('u_col'), 3);
    gl.uniform1i(bulb.u('u_first'), first);
    gl.uniform1i(bulb.u('u_decimate'), d);
    gl.uniform1i(bulb.u('u_step'), step);
    gl.uniform1i(bulb.u('u_colCount'), attrCol ? cols : colTex === null ? 0 : cols);
    gl.uniform1i(bulb.u('u_attrPos'), attrPos ? 1 : 0);
    gl.uniform1i(bulb.u('u_colSrc'), attrCol ? 1 : 0);
    gl.uniform1f(bulb.u('u_bulbR'), bulbR);
    gl.uniform1i(bulb.u('u_srgb'), colFrame?.bits === 0 ? 0 : 1);
    gl.uniform1i(bulb.u('u_white'), colFrame?.white === true ? 1 : 0);
    gl.uniform1i(bulb.u('u_mode'), params.colour === 'wire' ? 2 : params.colour === 'output' ? 1 : 0);
    gl.uniform1f(bulb.u('u_bulbM'), bulbM);
    gl.uniform1f(bulb.u('u_bulbScale'), params.bulbScale);
    gl.uniform1f(bulb.u('u_exposure'), floatTargets ? params.exposure : Math.min(params.exposure, 1));
    const unlit = params.showUnlit && theme !== null ? theme.unlitBulb : ([0, 0, 0] as const);
    const k = 0.035;
    gl.uniform3f(bulb.u('u_unlit'), unlit[0] * k, unlit[1] * k, unlit[2] * k);
    gl.uniform1i(bulb.u('u_pick'), pick ? 1 : 0);
    gl.uniform1i(bulb.u('u_probe'), pick ? 0 : probe);
    gl.uniform1i(bulb.u('u_points'), sprite === null ? 0 : 1);
    if (sprite === null) {
      bulbDraws.quads += 1;
      gl.bindVertexArray(quadVao);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, n);
      return n;
    }
    bulbDraws.points += 1;
    gl.uniform2f(bulb.u('u_guard'), sprite.scaleX, sprite.scaleY);
    gl.viewport(-sprite.guard, -sprite.guard, width + 2 * sprite.guard, height + 2 * sprite.guard);
    if (attrPos) {
      bulbDraws.attrPos += 1;
      gl.bindVertexArray(attrVao);
      gl.bindBuffer(gl.ARRAY_BUFFER, posBuf);
      gl.enableVertexAttribArray(1);
      gl.vertexAttribPointer(1, 3, gl.FLOAT, false, posStride, first * 12);
      gl.disableVertexAttribArray(3);
      if (attrCol) {
        bulbDraws.attrCol += 1;
        gl.bindBuffer(gl.ARRAY_BUFFER, colBuf);
        gl.enableVertexAttribArray(3);
        gl.vertexAttribIPointer(3, 4, gl.UNSIGNED_BYTE, colStride, 0);
      }
      gl.bindBuffer(gl.ARRAY_BUFFER, null);
    } else gl.bindVertexArray(emptyVao);
    gl.drawArrays(gl.POINTS, 0, count);
    gl.bindVertexArray(null);
    gl.viewport(0, 0, width, height);
    return count;
  };

  const fullscreen = (p: Program, target: Target | null, w: number, h: number): void => {
    gl.bindFramebuffer(gl.FRAMEBUFFER, target?.fb ?? null);
    gl.viewport(0, 0, w, h);
    gl.useProgram(p.prog);
    gl.bindVertexArray(emptyVao);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };

  const runBloom = (): void => {
    if (hdr === null || bloomChain.length === 0) return;
    gl.disable(gl.BLEND);
    let src = hdr;
    for (const t of bloomChain) {
      gl.useProgram(down.prog);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, src.tex);
      gl.uniform1i(down.u('u_src'), 0);
      gl.uniform2f(down.u('u_texel'), 0.5 / src.w, 0.5 / src.h);
      fullscreen(down, t, t.w, t.h);
      src = t;
    }
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    for (let i = bloomChain.length - 1; i > 0; i -= 1) {
      const s = bloomChain[i];
      const dst = bloomChain[i - 1];
      if (s === undefined || dst === undefined) continue;
      gl.useProgram(up.prog);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, s.tex);
      gl.uniform1i(up.u('u_src'), 0);
      gl.uniform2f(up.u('u_texel'), 1 / s.w, 1 / s.h);
      gl.uniform1f(up.u('u_weight'), 0.85);
      fullscreen(up, dst, dst.w, dst.h);
    }
    gl.disable(gl.BLEND);
  };

  const drawGrid = (params: FrameParams): void => {
    if (theme === null) return;
    gl.useProgram(grid.prog);
    gl.uniformMatrix4fv(grid.u('u_viewProj'), false, params.camera.viewProj);
    gl.uniform1f(grid.u('u_floorY'), 0);
    const [a, b, c, al] = theme.gridMinor;
    const [ma, mb, mc, mal] = theme.gridMajor;
    gl.uniform4f(grid.u('u_minor'), a, b, c, al);
    gl.uniform4f(grid.u('u_majorC'), ma, mb, mc, mal);
    gl.enable(gl.BLEND);
    // Screen blend: the grid disappears under lit bulbs.
    gl.blendFuncSeparate(gl.ONE_MINUS_DST_COLOR, gl.ONE, gl.ZERO, gl.ONE);
    gl.bindVertexArray(gridVao);
    gl.drawArrays(gl.LINES, 0, gridVertexCount);
    gl.disable(gl.BLEND);
  };

  const OVERLAY_COLOUR = (layer: OverlayLayer): readonly [number, number, number] => {
    const t = theme;
    if (t === null) return [1, 1, 1];
    switch (layer) {
      case 'hover':
        return t.hover;
      case 'health':
        return t.degraded;
      case 'wiring':
        return t.wireIn;
      case 'selection':
      case 'walk':
      case 'gizmo':
      case 'labels':
      case 'canvasBounds':
        return t.selection;
    }
  };

  const drawOverlays = (params: FrameParams): void => {
    if (geometry === null || posTex === null) return;
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    for (const [layer, ov] of overlays) {
      if (layer === 'labels' || layer === 'gizmo' || layer === 'canvasBounds') continue;
      const color = ov.color ?? OVERLAY_COLOUR(layer);
      const total = rangesTotal(ov.ranges);
      if (total === 0) continue;
      if (layer === 'wiring') {
        gl.useProgram(wire.prog);
        bindTables(wire, params);
        const end = theme?.wireEnd ?? color;
        gl.uniform3f(wire.u('u_from'), color[0], color[1], color[2]);
        gl.uniform3f(wire.u('u_to'), end[0], end[1], end[2]);
        gl.bindVertexArray(emptyVao);
        for (let i = 0; i + 1 < ov.ranges.length; i += 2) {
          const a = ov.ranges[i] ?? 0;
          const b = ov.ranges[i + 1] ?? 0;
          if (b - a < 2) continue;
          const step = Math.max(1, Math.ceil((b - a) / 20_000));
          gl.uniform1i(wire.u('u_first'), a);
          gl.uniform1i(wire.u('u_end'), b);
          gl.uniform1i(wire.u('u_step'), step);
          gl.drawArrays(gl.LINE_STRIP, 0, Math.ceil((b - a) / step) + 1);
        }
        continue;
      }
      gl.useProgram(ring.prog);
      bindTables(ring, params);
      gl.uniform1f(ring.u('u_bulbM'), bulbM);
      gl.uniform1f(ring.u('u_bulbScale'), params.bulbScale);
      gl.uniform1f(ring.u('u_minPx'), layer === 'walk' ? 7 : 2.5);
      const alpha = layer === 'hover' ? 0.75 : 0.95;
      gl.uniform4f(ring.u('u_color'), color[0], color[1], color[2], alpha);
      gl.uniform1i(ring.u('u_filled'), layer === 'health' ? 1 : 0);
      gl.bindVertexArray(quadVao);
      const budget = 200_000;
      const step = Math.max(1, Math.ceil(total / budget));
      for (let i = 0; i + 1 < ov.ranges.length; i += 2) {
        const a = ov.ranges[i] ?? 0;
        const b = ov.ranges[i + 1] ?? 0;
        if (b <= a) continue;
        gl.uniform1i(ring.u('u_first'), a);
        gl.uniform1i(ring.u('u_end'), b);
        gl.uniform1i(ring.u('u_step'), step);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, Math.ceil((b - a) / step));
      }
    }
    gl.disable(gl.BLEND);
  };

  const pollTimer = (): void => {
    if (timer === null) return;
    const disjoint = gl.getParameter(timer.GPU_DISJOINT_EXT) as boolean;
    while (queries.length > 0) {
      const qs = queries[0];
      if (qs === undefined) break;
      if (!qs.every((q) => gl.getQueryParameter(q, gl.QUERY_RESULT_AVAILABLE) === true)) break;
      const ms = qs.map((q) => (gl.getQueryParameter(q, gl.QUERY_RESULT) as number) / 1e6);
      if (!disjoint) {
        gpuMs = ms.reduce((a, b) => a + b, 0);
        if (gpuSamples.length < 1024) {
          gpuSamples.push(gpuMs);
          ms.forEach((m, i) => phaseSamples[i]?.push(m));
        }
      }
      for (const q of qs) gl.deleteQuery(q);
      queries.shift();
    }
  };

  const render = (params: FrameParams): void => {
    lastParams = params;
    if (gl.isContextLost()) return;
    if (hdr === null) rebuildTargets();
    pollTimer();
    const ext = queries.length < 4 ? timer : null;
    const qs: WebGLQuery[] = [];
    const phase = (): void => {
      if (ext === null) return;
      if (qs.length > 0) gl.endQuery(ext.TIME_ELAPSED_EXT);
      const q = gl.createQuery();
      qs.push(q);
      gl.beginQuery(ext.TIME_ELAPSED_EXT, q);
    };
    phase();
    // 1. Bulbs → HDR.
    gl.bindFramebuffer(gl.FRAMEBUFFER, hdr?.fb ?? null);
    gl.viewport(0, 0, width, height);
    gl.clearColor(0, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    drawBulbs(params, false);
    gl.disable(gl.BLEND);
    // 2. Bloom.
    phase();
    if (quality.bloom) runBloom();
    phase();
    // 3. Composite.
    gl.useProgram(composite.prog);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, hdr?.tex ?? null);
    gl.uniform1i(composite.u('u_hdr'), 0);
    const b0 = bloomChain[0];
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, b0?.tex ?? null);
    gl.uniform1i(composite.u('u_bloom'), 1);
    gl.uniform1i(composite.u('u_hasBloom'), quality.bloom && b0 !== undefined ? 1 : 0);
    gl.uniform1f(composite.u('u_bloomStrength'), 0.55);
    const bg = theme?.background ?? [0, 0, 0];
    gl.uniform3f(composite.u('u_bg'), bg[0], bg[1], bg[2]);
    fullscreen(composite, null, width, height);
    // 4. Grid + overlays (display space).
    drawGrid(params);
    drawOverlays(params);
    if (ext !== null) {
      gl.endQuery(ext.TIME_ELAPSED_EXT);
      queries.push(qs);
    }
  };

  const pick = (x: number, y: number): Promise<PickResult> => {
    const params = lastParams;
    const g = geometry;
    if (params === null || g === null || gl.isContextLost()) return Promise.resolve({ pixel: null, emitter: null });
    pickTarget ??= makeTarget(width, height, false, false);
    const dpr = dprCur;
    const px = Math.min(width - 1, Math.max(0, Math.floor(x * dpr)));
    const py = Math.min(height - 1, Math.max(0, height - 1 - Math.floor(y * dpr)));
    gl.bindFramebuffer(gl.FRAMEBUFFER, pickTarget.fb);
    gl.viewport(0, 0, width, height);
    gl.enable(gl.SCISSOR_TEST);
    // A 7×7 neighbourhood: nearest hit wins (thin bulbs remain clickable).
    const R = 3;
    gl.scissor(Math.max(0, px - R), Math.max(0, py - R), 2 * R + 1, 2 * R + 1);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    drawBulbs(params, true);
    gl.disable(gl.SCISSOR_TEST);
    const out = new Uint8Array((2 * R + 1) * (2 * R + 1) * 4);
    gl.readPixels(Math.max(0, px - R), Math.max(0, py - R), 2 * R + 1, 2 * R + 1, gl.RGBA, gl.UNSIGNED_BYTE, out);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    let best: number | null = null;
    let bestD = Infinity;
    for (let j = 0; j < 2 * R + 1; j += 1)
      for (let i = 0; i < 2 * R + 1; i += 1) {
        const o = (j * (2 * R + 1) + i) * 4;
        const id =
          ((out[o] ?? 0) | ((out[o + 1] ?? 0) << 8) | ((out[o + 2] ?? 0) << 16) | ((out[o + 3] ?? 0) << 24)) >>> 0;
        const d = (i - R) ** 2 + (j - R) ** 2;
        if (id > 0 && d < bestD) {
          bestD = d;
          best = id - 1;
        }
      }
    const emitter = best === null || g.emitter === null ? null : (g.emitter[best] ?? null);
    return Promise.resolve({ pixel: best, emitter });
  };

  return {
    kind: 'webgl2',
    setTheme: (t) => {
      theme = t;
    },
    setQuality: (q) => {
      const changed =
        q.bloom !== quality.bloom || q.bloomScale !== quality.bloomScale || q.bloomLevels !== quality.bloomLevels;
      quality = q;
      if (changed && hdr !== null) rebuildTargets();
    },
    setProbe: (p) => {
      probe = p === 'vertex' ? 1 : 0;
    },
    setGeometry,
    uploadColours,
    setEmitterTransform,
    setOverlay: (layer, ranges, color) => {
      if (ranges.length === 0) overlays.delete(layer);
      else overlays.set(layer, { ranges, color });
    },
    render,
    pick,
    resize: (w, h, dpr) => {
      width = Math.max(1, Math.round(w * dpr));
      height = Math.max(1, Math.round(h * dpr));
      dprCur = dpr;
      canvas.width = width;
      canvas.height = height;
      if (hdr !== null) rebuildTargets();
    },
    gpuTimeMs: () => gpuMs,
    takeGpuSamplesMs: () => {
      const out = gpuSamples;
      gpuSamples = [];
      return out;
    },
    takeBulbDraws: () => {
      const out = { ...bulbDraws };
      bulbDraws.points = 0;
      bulbDraws.quads = 0;
      bulbDraws.attrPos = 0;
      bulbDraws.attrCol = 0;
      return out;
    },
    takeGpuPhaseSamplesMs: () => {
      const out = { bulbs: phaseSamples[0] ?? [], bloom: phaseSamples[1] ?? [], composite: phaseSamples[2] ?? [] };
      phaseSamples = [[], [], []];
      return out;
    },
    dispose: () => {
      dropTarget(hdr);
      bloomChain.forEach(dropTarget);
      dropTarget(pickTarget);
      for (const t of [posTex, emitTex, xformTex, ...colTexes]) if (t !== null) gl.deleteTexture(t);
      for (const p of [bulb, ring, wire, grid, down, up, composite]) gl.deleteProgram(p.prog);
      for (const qs of queries) for (const q of qs) gl.deleteQuery(q);
      gl.deleteBuffer(quadBuf);
      gl.deleteBuffer(gridBuf);
      hdr = null;
      bloomChain = [];
      geometry = null;
    },
  };
}

/** Total pixels covered by `[first, end)` pairs. */
export function rangesTotal(ranges: Uint32Array): number {
  let n = 0;
  for (let i = 0; i + 1 < ranges.length; i += 2) n += Math.max(0, (ranges[i + 1] ?? 0) - (ranges[i] ?? 0));
  return n;
}
