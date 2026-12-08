/**
 * Pan/zoom plumbing of the canvas (B2 doc §6): frame coalescing, the mounted
 * set (hysteresis, LOD resets, overscan admission), the grid motion layer,
 * the wire renderer protocol, glyph placement and the node layer transform.
 */

import fc from 'fast-check';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { type EntityId } from '@/model';

import { type Lod, type Viewport } from '../graphEditorStore';
import { placeGlyphs, type WorldGlyph } from './ConverterGlyphs';
import { FrameCoalescer, type FrameSource } from './frameCoalescer';
import { GridMotion, gridPhase, motionTransform, SCALE_BAND } from './gridMotion';
import { type MountInputs, MountedSet, OVERSCAN_PER_FRAME, sameIds } from './mountedSet';
import { SpatialIndex } from './spatialIndex';
import { intersects, nodeLayerTransform, type Rect } from './viewportMath';
import { type WireScene } from './WireLayer';
import { type WireContent, WireRenderer, type WireTarget } from './wireRenderer';

const hits = (rects: ReadonlyMap<EntityId, Rect>, id: EntityId, area: Rect): boolean => {
  const r = rects.get(id);
  return r !== undefined && intersects(r, area);
};

/** A frame source whose frames run when the test says so. */
class FakeFrames implements FrameSource {
  readonly #cbs = new Map<number, (now: number) => void>();
  #next = 1;
  readonly request = (cb: (now: number) => void): number => {
    const h = this.#next;
    this.#next += 1;
    this.#cbs.set(h, cb);
    return h;
  };
  readonly cancel = (h: number): void => {
    this.#cbs.delete(h);
  };
  get waiting(): number {
    return this.#cbs.size;
  }
  /** Runs the frames requested so far (not the ones they request). */
  frame(now = 0): void {
    const cbs = [...this.#cbs.values()];
    this.#cbs.clear();
    for (const cb of cbs) cb(now);
  }
}

describe('FrameCoalescer', () => {
  it('requests one frame however often it is scheduled, and again while the callback asks', () => {
    const frames = new FakeFrames();
    let left = 2;
    const run = vi.fn(() => (left -= 1) > 0);
    const c = new FrameCoalescer(frames, run);
    c.schedule();
    c.schedule();
    c.schedule();
    expect(frames.waiting).toBe(1);
    expect(c.pending).toBe(true);
    frames.frame(5);
    expect(run).toHaveBeenCalledTimes(1);
    expect(run).toHaveBeenLastCalledWith(5);
    expect(frames.waiting).toBe(1); // asked for another frame
    frames.frame(6);
    expect(run).toHaveBeenCalledTimes(2);
    expect(frames.waiting).toBe(0);
    expect(c.pending).toBe(false);
  });

  it('cancels the requested frame on dispose and ignores later schedules', () => {
    const frames = new FakeFrames();
    const run = vi.fn(() => false);
    const c = new FrameCoalescer(frames, run);
    c.schedule();
    c.dispose();
    expect(frames.waiting).toBe(0);
    c.schedule();
    frames.frame();
    expect(run).not.toHaveBeenCalled();
  });
});

describe('MountedSet', () => {
  // A 1000 × 500 canvas at zoom 1: the view is world x 0..1000; at `full` LOD the overscan ring
  // reaches 250 px beyond it and mounted cards are kept up to 1000 px beyond it.
  const rects = new Map<EntityId, Rect>([
    ['a', { x: 100, y: 100, w: 100, h: 50 }], // visible
    ['b', { x: 500, y: 100, w: 100, h: 50 }], // visible
    ['c', { x: 1100, y: 100, w: 100, h: 50 }], // overscan (right)
    ['d', { x: -200, y: 100, w: 100, h: 50 }], // overscan (left)
    ['e', { x: 1600, y: 100, w: 100, h: 50 }], // keep ring only
    ['f', { x: 2500, y: 100, w: 100, h: 50 }], // beyond the keep ring
  ]);
  const order = [...rects.keys()];
  const inputs = (over: Partial<MountInputs> = {}): MountInputs => ({
    order,
    query: (area) => order.filter((id) => hits(rects, id, area)),
    rectOf: (id) => rects.get(id),
    lod: 'full',
    size: { w: 1000, h: 500 },
    layout: true,
    selected: [],
    dragged: [],
    ...over,
  });
  const at = (x: number, zoom = 1): Viewport => ({ x, y: 0, zoom });

  /** Lets two frames pass: the first one sees the zoom move (from unset), the second admits. */
  const settle = (frames: FakeFrames): void => {
    frames.frame();
    frames.frame();
  };

  it('mounts visible cards at once and admits the overscan on a later frame, in document order', () => {
    const frames = new FakeFrames();
    const set = new MountedSet(frames);
    const input = inputs();
    const notified = vi.fn();
    set.subscribe(notified);
    expect(set.get(at(0), input)).toEqual(['a', 'b']);
    expect(frames.waiting).toBe(1);
    settle(frames);
    expect(notified).toHaveBeenCalledTimes(1);
    expect(set.get(at(0), input)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('admits at most OVERSCAN_PER_FRAME overscan cards per frame', () => {
    const many = new Map<EntityId, Rect>();
    for (let i = 0; i < OVERSCAN_PER_FRAME + 3; i += 1) many.set(`o${String(i)}`, { x: 1100, y: i * 30, w: 50, h: 20 });
    const ids = [...many.keys()];
    const input: MountInputs = {
      ...inputs(),
      order: ids,
      query: (area) => ids.filter((id) => hits(many, id, area)),
      rectOf: (id) => many.get(id),
    };
    const frames = new FakeFrames();
    const set = new MountedSet(frames);
    expect(set.get(at(0), input)).toEqual([]);
    settle(frames);
    expect(set.get(at(0), input)).toHaveLength(OVERSCAN_PER_FRAME);
    frames.frame();
    expect(set.get(at(0), input)).toHaveLength(OVERSCAN_PER_FRAME + 3);
  });

  it('waits for the zoom to hold still before admitting overscan', () => {
    const frames = new FakeFrames();
    const set = new MountedSet(frames);
    const input = inputs();
    let zoom = 1;
    for (let i = 0; i < 5; i += 1) {
      zoom *= 1.01;
      set.get(at(0, zoom), input);
      frames.frame();
      expect(set.get(at(0, zoom), input)).toEqual(['a', 'b']);
    }
    frames.frame();
    expect(set.get(at(0, zoom), input)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('keeps mounted cards until they leave the keep ring (hysteresis), then drops them', () => {
    const frames = new FakeFrames();
    const set = new MountedSet(frames);
    const input = inputs();
    set.get(at(0), input);
    settle(frames);
    expect(set.get(at(0), input)).toEqual(['a', 'b', 'c', 'd']);
    // a (100..200) is off screen at x = 300 but well inside the keep ring.
    expect(set.get(at(300), input)).toEqual(['a', 'b', 'c', 'd']);
    // Back and forth: same content, so the same array (the canvas does not re-render).
    const kept = set.get(at(310), input);
    expect(set.get(at(320), input)).toBe(kept);
    // Far away: everything is beyond the keep ring.
    expect(set.get(at(5000), input)).toEqual([]);
    expect(set.get(at(0), input)).toEqual(['a', 'b']);
  });

  it('mounts nothing at blocks LOD and drops retained cards on a LOD change', () => {
    const frames = new FakeFrames();
    const set = new MountedSet(frames);
    set.get(at(0), inputs());
    settle(frames);
    expect(set.get(at(300), inputs())).toContain('a');
    expect(set.get(at(300), inputs({ lod: 'blocks' }))).toEqual([]);
    const compact: Lod = 'compact';
    // Compact LOD: on screen only, no overscan, nothing retained from before.
    expect(set.get(at(300), inputs({ lod: compact }))).toEqual(['b', 'c']);
    settle(frames);
    expect(set.get(at(300), inputs({ lod: compact }))).toEqual(['b', 'c']);
  });

  it('adds known selected and dragged nodes wherever they are', () => {
    const set = new MountedSet(new FakeFrames());
    expect(set.get(at(0), inputs({ selected: ['f', 'zz'], dragged: ['e'] }))).toEqual(['a', 'b', 'e', 'f']);
  });

  it('mounts nothing before the canvas is measured, and everything without layout (jsdom)', () => {
    const set = new MountedSet(new FakeFrames());
    expect(set.get(at(0), inputs({ size: { w: 0, h: 0 } }))).toEqual([]);
    expect(set.get(at(0), inputs({ size: { w: 0, h: 0 }, layout: false }))).toEqual(order);
  });

  it('sameIds compares by content', () => {
    expect(sameIds(['a', 'b'], ['a', 'b'])).toBe(true);
    expect(sameIds(['a', 'b'], ['b', 'a'])).toBe(false);
    expect(sameIds(['a'], ['a', 'b'])).toBe(false);
  });
});

describe('grid motion', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('gridPhase: 24 world px cells, every 4th dot below 10 screen px', () => {
    expect(gridPhase({ x: 10, y: -5, zoom: 1 })).toEqual({ cell: 24, x: -10, y: 5 });
    expect(gridPhase({ x: 0, y: 0, zoom: 0.3 }).cell).toBeCloseTo(28.8);
  });

  it('motionTransform puts every dot of the rasterised grid onto the current grid', () => {
    const phase = fc.record({
      x: fc.double({ min: -5000, max: 5000, noNaN: true }),
      y: fc.double({ min: -5000, max: 5000, noNaN: true }),
      zoom: fc.double({ min: 0.5, max: 2, noNaN: true }),
    });
    fc.assert(
      fc.property(
        phase,
        // Strictly inside the band: at its exact edges `now.cell / base.cell` can round to just
        // outside it, where null (rebase) is the correct answer.
        fc.double({ min: (1 / SCALE_BAND) * (1 + 1e-9), max: SCALE_BAND * (1 - 1e-9), noNaN: true }),
        fc.integer({ min: -20, max: 20 }),
        (v, k, dot) => {
          const base = gridPhase(v);
          const now = gridPhase({ x: v.x + 37, y: v.y - 11, zoom: v.zoom * k });
          if (now.cell !== base.cell * k) return; // crossed the dense-grid threshold
          const t = motionTransform(base, now, 800, 600);
          expect(t).not.toBeNull();
          if (t === null) return;
          const X = base.x + dot * base.cell;
          const mapped = 400 + t.s * (X - 400) + t.tx;
          const cells = (mapped - now.x) / now.cell;
          expect(Math.abs(cells - Math.round(cells))).toBeLessThan(1e-6);
          expect(Math.abs(t.tx)).toBeLessThanOrEqual(now.cell / 2 + 1e-9);
        },
      ),
    );
    expect(
      motionTransform({ cell: 24, x: 0, y: 0 }, { cell: 24 * SCALE_BAND * 1.01, x: 0, y: 0 }, 800, 600),
    ).toBeNull();
    expect(
      motionTransform({ cell: 24, x: 0, y: 0 }, { cell: (24 / SCALE_BAND) * 0.99, x: 0, y: 0 }, 800, 600),
    ).toBeNull();
    expect(
      motionTransform({ cell: 24, x: 0, y: 0 }, { cell: 24 * SCALE_BAND * 0.99, x: 0, y: 0 }, 800, 600),
    ).not.toBeNull();
    expect(
      motionTransform({ cell: 24, x: 0, y: 0 }, { cell: (24 / SCALE_BAND) * 1.01, x: 0, y: 0 }, 800, 600),
    ).not.toBeNull();
  });

  it('moves a composited copy while the viewport moves and restores the exact background once still', () => {
    vi.useFakeTimers();
    const root = document.createElement('div');
    const layer = document.createElement('div');
    const grid = new GridMotion(root, layer, 100);
    grid.rest({ x: 10, y: 0, zoom: 1 });
    expect(root.style.backgroundPosition).toBe('-10px 0px');
    expect(layer.style.display).toBe('none');
    expect(grid.moving).toBe(false);

    grid.move({ x: 20, y: 0, zoom: 1 }, 800, 600);
    expect(grid.moving).toBe(true);
    expect(layer.style.display).toBe('block');
    expect(root.style.backgroundImage).toBe('none');
    const size = layer.style.width;
    grid.move({ x: 25, y: 0, zoom: 1 }, 800, 600);
    expect(layer.style.transform).toMatch(/^translate\(-5px(, 0px)?\) scale\(1\)$/);
    expect(layer.style.width).toBe(size); // no rebase on a pan

    grid.move({ x: 25, y: 0, zoom: 2 }, 800, 600); // out of the band: rebased
    expect(layer.style.transform).toMatch(/^translate\(0px(, 0px)?\) scale\(1\)$/);
    expect(layer.style.backgroundSize).toBe('48px 48px');

    vi.advanceTimersByTime(99);
    expect(grid.moving).toBe(true);
    vi.advanceTimersByTime(1);
    expect(grid.moving).toBe(false);
    expect(layer.style.display).toBe('none');
    expect(root.style.backgroundImage).toBe('');
    expect(root.style.backgroundSize).toBe('48px 48px');
    expect(root.style.backgroundPosition).toBe('-2px 0px'); // -(25·2 mod 48)
    grid.dispose();
  });
});

describe('WireRenderer', () => {
  const content: WireContent = { wires: [], dragging: null, blocks: [], lowFx: false, reducedMotion: false };

  const fakeTarget = (animating = false): WireTarget & { readonly scenes: WireScene[]; readonly log: string[] } => {
    const scenes: WireScene[] = [];
    const log: string[] = [];
    return {
      scenes,
      log,
      resize: (w, h, dpr) => log.push(`resize ${String(w)}x${String(h)}@${String(dpr)}`),
      draw: (scene) => {
        scenes.push(scene);
        return animating;
      },
      pulse: (edge, at) => log.push(`pulse ${edge} ${String(at)}`),
      dispose: () => log.push('dispose'),
    };
  };

  it('draws once per frame with the latest viewport, after size, content and viewport arrived', () => {
    const frames = new FakeFrames();
    const target = fakeTarget();
    const r = new WireRenderer(target, frames, () => 1000);
    r.handle({ t: 'content', content });
    r.handle({ t: 'viewport', viewport: { x: 1, y: 0, zoom: 1 } });
    frames.frame();
    expect(target.scenes).toHaveLength(0); // no size yet
    r.handle({ t: 'size', w: 300, h: 200, dpr: 2 });
    r.handle({ t: 'viewport', viewport: { x: 2, y: 0, zoom: 1 } });
    r.handle({ t: 'viewport', viewport: { x: 3, y: 0, zoom: 1 } });
    expect(frames.waiting).toBe(1);
    frames.frame();
    expect(target.scenes).toHaveLength(1);
    expect(target.scenes[0]?.viewport).toEqual({ x: 3, y: 0, zoom: 1 });
    expect(target.log).toContain('resize 300x200@2');
  });

  it('keeps drawing the same scene object while the target animates', () => {
    const frames = new FakeFrames();
    const target = fakeTarget(true);
    const r = new WireRenderer(target, frames, () => 0);
    r.handle({ t: 'size', w: 1, h: 1, dpr: 1 });
    r.handle({ t: 'content', content });
    r.handle({ t: 'viewport', viewport: { x: 0, y: 0, zoom: 1 } });
    frames.frame();
    frames.frame();
    expect(target.scenes).toHaveLength(2);
    expect(target.scenes[1]).toBe(target.scenes[0]);
  });

  it('turns pulse ages into its own clock and stops on dispose', () => {
    const frames = new FakeFrames();
    const target = fakeTarget();
    const r = new WireRenderer(target, frames, () => 1000);
    r.handle({ t: 'pulse', edge: 'e1', age: 200 });
    expect(target.log).toContain('pulse e1 800');
    r.handle({ t: 'dispose' });
    expect(target.log).toContain('dispose');
    r.handle({ t: 'size', w: 1, h: 1, dpr: 1 });
    expect(frames.waiting).toBe(0);
  });
});

describe('placeGlyphs', () => {
  it('culls glyphs off screen and projects the rest', () => {
    const glyph = (edge: EntityId, wx: number): WorldGlyph => ({
      edge,
      chain: [],
      lossy: false,
      description: edge,
      wx,
      wy: 10,
      bounds: { x: wx - 5, y: 5, w: 10, h: 10 },
    });
    const placed = placeGlyphs([glyph('on', 50), glyph('off', 900)], { x: 0, y: 0, zoom: 2 }, { w: 400, h: 300 });
    expect(placed.map((g) => g.edge)).toEqual(['on']);
    expect(placed[0]).toMatchObject({ x: 100, y: 20 });
  });
});

describe('SpatialIndex buckets', () => {
  it('keeps negative and positive cells apart', () => {
    const index = new SpatialIndex(10);
    index.set('nw', { x: -15, y: -15, w: 2, h: 2 });
    index.set('ne', { x: 5, y: -15, w: 2, h: 2 });
    index.set('sw', { x: -15, y: 5, w: 2, h: 2 });
    index.set('se', { x: 5, y: 5, w: 2, h: 2 });
    expect(index.query({ x: -20, y: -20, w: 10, h: 10 })).toEqual(['nw']);
    expect(index.query({ x: 0, y: -20, w: 10, h: 10 })).toEqual(['ne']);
    expect(index.query({ x: -20, y: 0, w: 10, h: 10 })).toEqual(['sw']);
    expect([...index.query({ x: -20, y: -20, w: 40, h: 40 })].sort()).toEqual(['ne', 'nw', 'se', 'sw']);
  });
});

describe('nodeLayerTransform', () => {
  it('maps world to screen like worldToScreen: scale, then translate by the viewport origin', () => {
    expect(nodeLayerTransform({ x: 10, y: -4, zoom: 0.5 })).toBe('scale(0.5) translate(-10px, 4px)');
  });
});
