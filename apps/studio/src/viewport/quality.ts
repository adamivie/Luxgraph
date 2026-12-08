/**
 * `PreviewQualityController` (07 §5.5, §10.3): picks the `pixels` stream
 * parameters (rate, decimate, format, encoding, ranges) from the pixel count,
 * the visible/dense estimate, the link, the GPU tier, visibility and power,
 * with 2 s hysteresis and never during a pointer gesture; and steps the
 * viewport down/up on measured frame time (bloom ½ → ¼, point budget halves,
 * rate 30 → 15; back up after 10 s of headroom).
 *
 * Owner: stage agent.
 */

import { type PixelEncoding, type PixelFormat } from '@/gen/proto';

import { type ViewportQuality } from './protocol';

export type GpuTier = 0 | 1 | 2 | 3;
export type LinkClass = 'local' | 'lan' | 'wan';

export interface QualityInputs {
  readonly pixels: number;
  /** Frustum-culled estimate of pixels on screen. */
  readonly visible: number;
  /** Pixels per screen pixel in the densest region. */
  readonly density: number;
  readonly link: LinkClass;
  readonly tier: GpuTier;
  readonly hidden: boolean;
  readonly battery: boolean;
  readonly gesture: boolean;
  /** Emitter ranges covering ≥ 80 % of the view when zoomed in (≤ 20 % of emitters), else null. */
  readonly focusRanges: readonly (readonly [number, number])[] | null;
  readonly nowMs: number;
}

export interface StreamChoice {
  /** 0 = close the stream (hidden window). */
  readonly rateHz: 0 | 15 | 30 | 60;
  readonly decimate: number;
  readonly format: PixelFormat;
  readonly encoding: PixelEncoding;
  /** Up to 4 merged `[first, end)` ranges at d = 1, or null for the whole table. */
  readonly ranges: readonly (readonly [number, number])[] | null;
}

export const POINT_BUDGET: Readonly<Record<GpuTier, number>> = { 0: 100_000, 1: 300_000, 2: 1_000_000, 3: 2_000_000 };
export const HYSTERESIS_MS = 2000;

/** Frame-time budget (60 fps) and the headroom threshold for stepping back up. */
const FRAME_BUDGET_MS = 16.7;
const HEADROOM_MS = 12;
const STEP_DOWN_AFTER_MS = 2000;
const STEP_UP_AFTER_MS = 10_000;
/** Step levels: 0 full; 1 bloom ¼; 2 point budget halves; 3 rate 30 → 15. */
export const MAX_STEP_LEVEL = 3;

function sameChoice(a: StreamChoice, b: StreamChoice): boolean {
  if (a.rateHz !== b.rateHz || a.decimate !== b.decimate || a.format !== b.format || a.encoding !== b.encoding)
    return false;
  const ra = a.ranges;
  const rb = b.ranges;
  if (ra === null || rb === null) return ra === rb;
  if (ra.length !== rb.length) return false;
  for (let i = 0; i < ra.length; i += 1) {
    const [a0, a1] = ra[i] ?? [0, 0];
    const [b0, b1] = rb[i] ?? [0, 0];
    if (a0 !== b0 || a1 !== b1) return false;
  }
  return true;
}

/** Merges ranges to at most `max` by closing the smallest gaps. */
export function mergeRanges(
  ranges: readonly (readonly [number, number])[],
  max: number,
): readonly (readonly [number, number])[] {
  const sorted = [...ranges].filter((r) => r[1] > r[0]).sort((a, b) => a[0] - b[0]);
  const out: [number, number][] = [];
  for (const [a, b] of sorted) {
    const last = out[out.length - 1];
    if (last !== undefined && a <= last[1]) last[1] = Math.max(last[1], b);
    else out.push([a, b]);
  }
  while (out.length > max) {
    let gi = 0;
    let gap = Infinity;
    for (let i = 0; i + 1 < out.length; i += 1) {
      const g = (out[i + 1]?.[0] ?? 0) - (out[i]?.[1] ?? 0);
      if (g < gap) {
        gap = g;
        gi = i;
      }
    }
    const l = out[gi];
    const r = out[gi + 1];
    if (l === undefined || r === undefined) break;
    l[1] = r[1];
    out.splice(gi + 1, 1);
  }
  return out;
}

export class PreviewQualityController {
  private current: StreamChoice;
  private lastChange: number;
  private overSince: number | null = null;
  private headroomSince: number | null = null;
  /** Viewport step-down level (0…{@link MAX_STEP_LEVEL}). */
  level = 0;

  constructor(initial: QualityInputs) {
    this.current = this.choose(initial);
    this.lastChange = initial.nowMs;
  }

  get choice(): StreamChoice {
    return this.current;
  }

  /** The ideal choice for `inputs`, ignoring hysteresis. */
  readonly choose = (i: QualityInputs): StreamChoice => {
    const format: PixelFormat = i.link === 'wan' ? 'rgb565' : 'rgb8';
    const encoding: PixelEncoding = i.link === 'local' ? 'raw' : i.link === 'lan' ? 'lz4' : 'delta_lz4';
    if (i.hidden) return { rateHz: 0, decimate: 1, format, encoding, ranges: null };
    const budget = POINT_BUDGET[i.tier] / (this.level >= 2 ? 2 : 1);
    const ranges = i.focusRanges === null || i.focusRanges.length === 0 ? null : mergeRanges(i.focusRanges, 4);
    const covered = ranges === null ? i.pixels : ranges.reduce((n, r) => n + (r[1] - r[0]), 0);
    const onScreen = Math.max(1, Math.min(covered, i.visible > 0 ? i.visible : covered));
    let decimate = Math.max(1, Math.ceil(onScreen / budget));
    // Several pixels per screen pixel are invisible: thin the densest regions.
    if (i.density > 2) decimate = Math.max(decimate, Math.floor(i.density / 2));
    decimate = Math.min(decimate, 64);
    const slow = i.battery || i.link === 'wan' || this.level >= 3;
    return { rateHz: slow ? 15 : 30, decimate, format, encoding, ranges };
  };

  /** The current choice; changes at most every {@link HYSTERESIS_MS}, never during a gesture. */
  readonly update = (inputs: QualityInputs): StreamChoice => {
    const next = this.choose(inputs);
    if (sameChoice(next, this.current)) return this.current;
    // Closing a hidden stream (and reopening) is immediate; everything else waits.
    const urgent = next.rateHz === 0 || this.current.rateHz === 0;
    if (!urgent && (inputs.gesture || inputs.nowMs - this.lastChange < HYSTERESIS_MS)) return this.current;
    this.current = next;
    this.lastChange = inputs.nowMs;
    return next;
  };

  /** Feeds the viewport's measured frame time (step-down after 2 s over budget, up after 10 s of headroom). */
  readonly reportFrame = (gpuMs: number | null, cpuMs: number, nowMs: number): void => {
    const ms = Math.max(gpuMs ?? 0, cpuMs);
    if (ms > FRAME_BUDGET_MS) {
      this.headroomSince = null;
      this.overSince ??= nowMs;
      if (nowMs - this.overSince >= STEP_DOWN_AFTER_MS && this.level < MAX_STEP_LEVEL) {
        this.level += 1;
        this.overSince = nowMs;
      }
    } else {
      this.overSince = null;
      if (ms < HEADROOM_MS) {
        this.headroomSince ??= nowMs;
        if (nowMs - this.headroomSince >= STEP_UP_AFTER_MS && this.level > 0) {
          this.level -= 1;
          this.headroomSince = nowMs;
        }
      } else this.headroomSince = null;
    }
  };

  /** The viewport quality for `tier` at the current step level. */
  readonly viewportQuality = (tier: GpuTier): ViewportQuality => qualityFor(tier, this.level);
}

/** Base viewport quality of a tier, lowered by `level` steps. */
export function qualityFor(tier: GpuTier, level = 0): ViewportQuality {
  const points = POINT_BUDGET[tier] / (level >= 2 ? 2 : 1);
  return {
    bloom: tier > 0,
    bloomScale: tier >= 2 && level < 1 ? 0.5 : 0.25,
    bloomLevels: tier >= 2 ? 5 : 4,
    msaa: 0,
    maxPoints: points,
  };
}

/**
 * 300 ms micro-benchmark (250 k instanced bulbs offscreen) → tier (07 §23.3).
 * Without WebGL2 (or in a headless software renderer that cannot finish one
 * frame in budget) the tier is 0.
 */
export async function measureGpuTier(): Promise<GpuTier> {
  if (typeof OffscreenCanvas === 'undefined') return 1;
  const canvas = new OffscreenCanvas(512, 512);
  const gl = canvas.getContext('webgl2', { antialias: false, powerPreference: 'high-performance' });
  if (gl === null) return 0;
  const vs = `#version 300 es
  precision highp float;
  layout(location=0) in vec2 corner;
  out vec2 v;
  void main() {
    float i = float(gl_InstanceID);
    vec2 p = vec2(mod(i, 500.0), floor(i / 500.0)) / 250.0 - 1.0;
    v = corner;
    gl_Position = vec4(p + corner * 0.004, 0.0, 1.0);
  }`;
  const fs = `#version 300 es
  precision mediump float;
  in vec2 v;
  out vec4 o;
  void main() { float d = dot(v, v); o = vec4(vec3(exp(-4.0 * d)), 1.0); }`;
  const compile = (type: number, src: string): WebGLShader | null => {
    const sh = gl.createShader(type);
    if (sh === null) return null;
    gl.shaderSource(sh, src);
    gl.compileShader(sh);
    return sh;
  };
  const prog = gl.createProgram();
  const v = compile(gl.VERTEX_SHADER, vs);
  const f = compile(gl.FRAGMENT_SHADER, fs);
  if (v === null || f === null) return 0;
  gl.attachShader(prog, v);
  gl.attachShader(prog, f);
  gl.linkProgram(prog);
  if (gl.getProgramParameter(prog, gl.LINK_STATUS) !== true) return 0;
  gl.useProgram(prog);
  const buf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE);
  const pixel = new Uint8Array(4);
  const start = performance.now();
  let frames = 0;
  while (performance.now() - start < 300) {
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, 250_000);
    // readPixels forces completion so the timing measures the GPU.
    gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
    frames += 1;
    if (frames > 64) break;
  }
  const ms = (performance.now() - start) / Math.max(1, frames);
  gl.getExtension('WEBGL_lose_context')?.loseContext();
  await Promise.resolve();
  if (ms < 2) return 3;
  if (ms < 6) return 2;
  if (ms < 20) return 1;
  return 0;
}
