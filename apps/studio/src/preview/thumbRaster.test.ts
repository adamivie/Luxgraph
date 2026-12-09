import { describe, expect, it } from 'vitest';

import { FORMAT, PixelStreamEncoder } from '../../tests/mock-engine/lxb1Encoder';

import { createDecodeHost, type DecoderOutMsg, type EncodedFrameMsg, type ThumbFrameMsg } from './decodeHost';
import { createHeader, parseHeader, PixelFormat } from './lxb1';
import {
  createThumbScratch,
  FIT_WINDOW_MS,
  fitWindow,
  MIN_FIT_FRACTION,
  rasterThumb,
  THUMB_HEIGHT,
  THUMB_WIDTH,
  type ThumbGeometry,
  thumbGeometry,
  thumbZoom,
} from './thumbRaster';

const W = THUMB_WIDTH;
const H = THUMB_HEIGHT;

/** A `cols × rows` grid of pixels over `w × h` metres starting at (x0, y0). */
function grid(cols: number, rows: number, x0: number, y0: number, w: number, h: number): number[] {
  const out: number[] = [];
  for (let r = 0; r < rows; r += 1)
    for (let c = 0; c < cols; c += 1)
      out.push(x0 + (c / Math.max(1, cols - 1)) * w, y0 + (r / Math.max(1, rows - 1)) * h, 0);
  return out;
}

/**
 * The A2 reservation case: a 10 m × 5 m stage of 64 × 32 pixels (a wall) with a
 * 1 m × 1 m matrix of 8 × 8 in its top-right corner, the only part the track lights.
 */
function scopedStage(): { pos: Float32Array; len: number; matrix: number } {
  const wall = grid(64, 32, 0, 0, 10, 5);
  const matrix = grid(8, 8, 8.5, 3.6, 1, 1);
  return {
    pos: new Float32Array([...wall, ...matrix]),
    len: (wall.length + matrix.length) / 3,
    matrix: wall.length / 3,
  };
}

/** rgb8 frame lighting pixels [from, to) in `color`. */
function frame(len: number, from: number, to: number, color: readonly [number, number, number]): Uint8Array {
  const px = new Uint8Array(len * 3);
  for (let i = from; i < to; i += 1) px.set(color, i * 3);
  return px;
}

function litCells(out: Uint8Array, threshold = 40): number {
  let n = 0;
  for (let i = 0; i < out.length; i += 4) if ((out[i] ?? 0) + (out[i + 1] ?? 0) + (out[i + 2] ?? 0) > threshold) n += 1;
  return n;
}

function render(geom: ThumbGeometry, pixels: Uint8Array, len: number, times: readonly number[]) {
  const scratch = createThumbScratch(W, H);
  const out = new Uint8Array(W * H * 4);
  let landed = 0;
  for (const t of times) landed = rasterThumb(pixels, PixelFormat.rgb8, 0, len, 1, geom, W, H, out, scratch, t);
  return { out, scratch, landed };
}

describe('thumbGeometry', () => {
  it('normalises so the larger stage side is 1, y up, and marks missing positions', () => {
    const pos = new Float32Array([2, 1, 0, 6, 3, 0, Number.NaN, 0, 0]);
    const g = thumbGeometry(pos, 3);
    expect(g.extentU).toBeCloseTo(1);
    expect(g.extentV).toBeCloseTo(0.5);
    expect([...g.uv.slice(0, 4)]).toEqual([0, 0, 1, 0.5]);
    expect(Number.isNaN(g.uv[4])).toBe(true);
  });

  it('estimates pixel spacing for grids and for lines', () => {
    const square = thumbGeometry(new Float32Array(grid(10, 10, 0, 0, 1, 1)), 100);
    expect(square.spacing).toBeCloseTo(0.1, 5);
    const line = thumbGeometry(new Float32Array(grid(50, 1, 0, 0, 5, 0)), 50);
    expect(line.spacing).toBeCloseTo(1 / 50, 5);
  });
});

describe('fitWindow', () => {
  const geom = { extentU: 1, extentV: 0.5, spacing: 0.01 };
  const aspect = W / H;

  it('frames the whole stage when nothing is lit', () => {
    const w = fitWindow(null, geom, aspect);
    expect(w.cx).toBeCloseTo(0.5);
    expect(w.cy).toBeCloseTo(0.25);
    expect(2 * w.hw).toBeGreaterThanOrEqual(1);
    expect(w.hw / w.hh).toBeCloseTo(aspect);
  });

  it('never frames less than 10 % of the stage', () => {
    const w = fitWindow([0.5, 0.25, 0.5, 0.25], geom, aspect);
    expect(2 * w.hw).toBeGreaterThanOrEqual(MIN_FIT_FRACTION - 1e-9);
    expect(w.hw / w.hh).toBeCloseTo(aspect);
  });

  it('keeps the lit bounds inside the window, with room around them', () => {
    const w = fitWindow([0.8, 0.3, 0.9, 0.45], geom, aspect);
    expect(w.cx - w.hw).toBeLessThan(0.8);
    expect(w.cx + w.hw).toBeGreaterThan(0.9);
    expect(w.cy - w.hh).toBeLessThan(0.3);
    expect(w.cy + w.hh).toBeGreaterThan(0.45);
  });
});

describe('rasterThumb framing and splat', () => {
  it('a track scoped to one matrix fills its tile instead of a faint dot cluster', () => {
    const { pos, len, matrix } = scopedStage();
    const geom = thumbGeometry(pos, len);
    const px = frame(len, matrix, len, [255, 60, 200]);
    // Converged: 1.5 s of 15 Hz frames.
    const times = Array.from({ length: 23 }, (_, i) => i * 66);
    const { out, scratch } = render(geom, px, len, times);
    const zoom = thumbZoom(scratch.view, geom);
    expect(zoom).toBeLessThan(0.3);
    // The matrix covers a large share of the image (whole-stage framing: about 1 %).
    expect(litCells(out) / (W * H)).toBeGreaterThan(0.2);
  });

  it('frames the whole stage when the track is dark', () => {
    const { pos, len } = scopedStage();
    const geom = thumbGeometry(pos, len);
    const { scratch, out } = render(geom, new Uint8Array(len * 3), len, [0, 66, 133]);
    expect(thumbZoom(scratch.view, geom)).toBe(1);
    expect(litCells(out, 0)).toBe(0);
  });

  it('eases towards a new framing instead of jumping', () => {
    const { pos, len, matrix } = scopedStage();
    const geom = thumbGeometry(pos, len);
    const scratch = createThumbScratch(W, H);
    const out = new Uint8Array(W * H * 4);
    const all = frame(len, 0, len, [80, 80, 80]);
    const scoped = frame(len, matrix, len, [255, 255, 255]);
    rasterThumb(all, PixelFormat.rgb8, 0, len, 1, geom, W, H, out, scratch, 0);
    expect(thumbZoom(scratch.view, geom)).toBe(1);
    // The whole stage stays in the 500 ms union for a while, then the framing moves in gradually.
    let t = 0;
    const zooms: number[] = [];
    while (t < FIT_WINDOW_MS + 600) {
      t += 66;
      rasterThumb(scoped, PixelFormat.rgb8, 0, len, 1, geom, W, H, out, scratch, t);
      zooms.push(thumbZoom(scratch.view, geom));
    }
    expect(zooms.slice(0, 6).every((z) => z === 1)).toBe(true);
    const moving = zooms.filter((z) => z < 1 && z > 0.3);
    expect(moving.length).toBeGreaterThan(1);
    for (let i = 1; i < zooms.length; i += 1) expect(zooms[i] ?? 0).toBeLessThanOrEqual((zooms[i - 1] ?? 0) + 1e-9);
  });

  it('splats sparse pixels into soft discs, brightest at the centre', () => {
    // Three pixels in a row across 2 m: sparse, so each covers several cells.
    const pos = new Float32Array([0, 0, 0, 1, 0, 0, 2, 0, 0]);
    const geom = thumbGeometry(pos, 3);
    const px = frame(3, 1, 2, [0, 255, 0]);
    // Only the middle pixel is lit: it is framed at the minimum window and drawn as a disc.
    const { out } = render(geom, px, 3, [0]);
    const cells = litCells(out);
    expect(cells).toBeGreaterThan(9);
    const centre = ((H >> 1) * W + (W >> 1)) * 4 + 1;
    let max = 0;
    for (let i = 1; i < out.length; i += 4) max = Math.max(max, out[i] ?? 0);
    expect(out[centre]).toBeGreaterThan(max * 0.8);
  });

  it('counts the pixels that land on the image', () => {
    const { pos, len } = scopedStage();
    const geom = thumbGeometry(pos, len);
    const { landed } = render(geom, frame(len, 0, len, [100, 100, 100]), len, [0]);
    expect(landed).toBe(len);
  });

  it('counts the lit pixels of the last frame (0 for a dark one: a strobe off phase)', () => {
    const { pos, len, matrix } = scopedStage();
    const geom = thumbGeometry(pos, len);
    const lit = render(geom, frame(len, matrix, len, [100, 100, 100]), len, [0]);
    expect(lit.scratch.view.lastLit).toBe(len - matrix);
    const dark = render(geom, frame(len, 0, 0, [0, 0, 0]), len, [0]);
    expect(dark.scratch.view.lastLit).toBe(0);
  });

  it('decodes rgb565, rgbw8 and rgb16f the same way as rgb8', () => {
    const pos = new Float32Array(grid(4, 4, 0, 0, 1, 1));
    const geom = thumbGeometry(pos, 16);
    const draw = (bytes: Uint8Array, format: number): Uint8Array => {
      const out = new Uint8Array(W * H * 4);
      rasterThumb(bytes, format, 0, 16, 1, geom, W, H, out, createThumbScratch(W, H), 0);
      return out;
    };
    const white8 = draw(new Uint8Array(16 * 3).fill(255), PixelFormat.rgb8);
    const white565 = draw(new Uint8Array(16 * 2).fill(255), PixelFormat.rgb565);
    const rgbw = new Uint8Array(16 * 4);
    for (let i = 0; i < 16; i += 1) rgbw[i * 4 + 3] = 255;
    const whiteW = draw(rgbw, PixelFormat.rgbw8);
    const half = new Uint8Array(16 * 6);
    const one = new DataView(half.buffer);
    for (let i = 0; i < 48; i += 1) one.setUint16(i * 2, 0x3c00, true);
    const white16 = draw(half, PixelFormat.rgb16f);
    expect(white565).toEqual(white8);
    expect(whiteW).toEqual(white8);
    expect(white16).toEqual(white8);
  });
});

// ---------------------------------------------------------------------------------------------

function toFrameMsg(msg: Uint8Array): EncodedFrameMsg {
  const h = createHeader();
  const err = parseHeader(msg, h);
  if (err !== null) throw new Error(err);
  return {
    t: 'frame',
    kind: h.kind,
    flags: h.flags,
    streamId: h.streamId,
    seq: h.seq,
    epochLo: h.epochLo,
    frameTimeLo: h.frameTimeLo,
    frameTimeHi: h.frameTimeHi,
    buffer: msg.slice().buffer,
    offset: 32,
    length: h.payloadLen,
  };
}

describe('decode host thumbnails', () => {
  it('rasterizes a thumbnail stream with the posted layout and reports the framing', () => {
    const { pos, len, matrix } = scopedStage();
    let clock = 0;
    const out: DecoderOutMsg[] = [];
    const host = createDecodeHost({ post: (m) => out.push(m), now: () => clock });
    const layout = thumbGeometry(pos, len);
    host.handle({ t: 'thumb_geometry', key: 'g1', width: W, height: H, ...layout });
    host.handle({ t: 'thumb_stream', streamId: 9, key: 'g1' });
    const enc = new PixelStreamEncoder({
      streamId: 9,
      encoding: 'raw',
      keyframeEvery: 1,
      sub: { firstPixel: 0, count: len, format: FORMAT.rgb8, tap: 2, decimate: 1 },
    });
    const px = frame(len, matrix, len, [255, 200, 40]);
    for (let i = 0; i < 20; i += 1) {
      clock = i * 66;
      for (const m of enc.encode(px, 0n)) host.handle(toFrameMsg(m));
      const last = out.at(-1);
      if (last?.t === 'thumb') host.handle({ t: 'release', streamId: 9, buffer: last.buffer });
    }
    const thumbs = out.filter((m): m is ThumbFrameMsg => m.t === 'thumb');
    expect(thumbs.length).toBe(20);
    const last = thumbs.at(-1);
    expect(last?.zoom).toBeLessThan(0.3);
    // Zoomed in: the matrix and the wall pixels around it land, the rest of the wall is off-image.
    expect(last?.landed).toBeGreaterThanOrEqual(len - matrix);
    expect(last?.landed).toBeLessThan(len);
    // The lit pixels (the matrix) travel with the frame for the clip poster.
    expect(last?.lit).toBe(len - matrix);
  });

  it("draws a stream's first frame that arrived before its thumbnail registration", () => {
    // The net worker posts frames straight to the decoder while `thumb_stream` comes through the
    // main thread after the `stream.open` reply: the first frame can win that race (C1 §6.1, a
    // strobe lit on its first frame only left no poster).
    const { pos, len, matrix } = scopedStage();
    const out: DecoderOutMsg[] = [];
    const host = createDecodeHost({ post: (m) => out.push(m), now: () => 0 });
    const enc = new PixelStreamEncoder({
      streamId: 4,
      encoding: 'raw',
      keyframeEvery: 1,
      sub: { firstPixel: 0, count: len, format: FORMAT.rgb8, tap: 2, decimate: 1 },
    });
    const lit = frame(len, matrix, len, [255, 200, 40]);
    for (const m of enc.encode(lit, 0n)) host.handle(toFrameMsg(m));
    expect(out.filter((m) => m.t === 'thumb')).toHaveLength(0);
    // The reply that names the stream resets its decoder (connection.ts) before the
    // registration: the early frame is kept through it.
    host.handle({ t: 'reset_stream', streamId: 4 });
    // Registration before its layout: still nothing to draw with.
    host.handle({ t: 'thumb_stream', streamId: 4, key: 'g2' });
    expect(out.filter((m) => m.t === 'thumb')).toHaveLength(0);
    // The layout arrives: the early frame is drawn, once.
    host.handle({ t: 'thumb_geometry', key: 'g2', width: W, height: H, ...thumbGeometry(pos, len) });
    const thumbs = out.filter((m): m is ThumbFrameMsg => m.t === 'thumb');
    expect(thumbs).toHaveLength(1);
    expect(thumbs[0]?.lit).toBe(len - matrix);
    host.handle({ t: 'thumb_geometry', key: 'g2', width: W, height: H, ...thumbGeometry(pos, len) });
    expect(out.filter((m) => m.t === 'thumb')).toHaveLength(1);
  });

  it('keeps only the first few frames of a stream that never becomes a thumbnail', () => {
    const { pos, len, matrix } = scopedStage();
    const out: DecoderOutMsg[] = [];
    const host = createDecodeHost({ post: (m) => out.push(m), now: () => 0 });
    const enc = new PixelStreamEncoder({
      streamId: 5,
      encoding: 'raw',
      keyframeEvery: 1,
      sub: { firstPixel: 0, count: len, format: FORMAT.rgb8, tap: 2, decimate: 1 },
    });
    // Ten raw frames (a stage preview): delivered as pixels; a registration after them has no
    // stale frame from long ago to draw.
    for (let i = 0; i < 10; i += 1) {
      for (const m of enc.encode(frame(len, matrix, len, [255, 200, 40]), 0n)) host.handle(toFrameMsg(m));
      const last = out.at(-1);
      if (last?.t === 'pixels') host.handle({ t: 'release', streamId: 5, buffer: last.buffer });
    }
    expect(out.filter((m) => m.t === 'pixels')).toHaveLength(10);
    host.handle({ t: 'thumb_geometry', key: 'g3', width: W, height: H, ...thumbGeometry(pos, len) });
    host.handle({ t: 'thumb_stream', streamId: 5, key: 'g3' });
    expect(out.filter((m) => m.t === 'thumb')).toHaveLength(0);
  });
});
