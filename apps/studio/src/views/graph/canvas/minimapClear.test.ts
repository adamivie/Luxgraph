import { describe, expect, it } from 'vitest';

import { LOD_THRESHOLDS } from '../graphEditorStore';
import { MINIMAP_BOX, MINIMAP_CORNER, minimapCovers } from './Minimap';
import { SpatialIndex } from './spatialIndex';
import { CORNER_FIT_MIN_RATIO, fitBounds, fitBoundsClear, type Rect, worldToScreen } from './viewportMath';

/** Screen box of `r` at viewport `v`. */
function screenBox(v: ReturnType<typeof fitBounds>, r: Rect): Rect {
  const [x0, y0] = worldToScreen(v, r.x, r.y);
  const [x1, y1] = worldToScreen(v, r.x + r.w, r.y + r.h);
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

/** The minimap panel's screen box in a `w × h` canvas. */
function panel(w: number, h: number): Rect {
  return {
    x: w - MINIMAP_BOX.inset - MINIMAP_BOX.w,
    y: h - MINIMAP_BOX.inset - MINIMAP_BOX.h,
    w: MINIMAP_BOX.w,
    h: MINIMAP_BOX.h,
  };
}

const overlaps = (a: Rect, b: Rect): boolean =>
  a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

describe('the minimap never covers cards (C1 §6.3)', () => {
  // The real-e2e canvas (1440 × 900 window): 679 × 447, with a wide graph fitted at zoom ≤ 1.
  const W = 679;
  const H = 447;
  const graph: Rect = { x: 0, y: 0, w: 900, h: 420 };

  it('a plain fit puts this graph under the minimap', () => {
    expect(overlaps(screenBox(fitBounds(graph, W, H), graph), panel(W, H))).toBe(true);
  });

  it('Fit keeps the graph clear of the minimap corner', () => {
    // A 1000 × 700 canvas: the plain fit (zoom 1) puts the graph's corner under the minimap.
    const g: Rect = { x: 0, y: 0, w: 600, h: 500 };
    expect(overlaps(screenBox(fitBounds(g, 1000, 700), g), panel(1000, 700))).toBe(true);
    const v = fitBoundsClear(g, 1000, 700, MINIMAP_CORNER);
    expect(overlaps(screenBox(v, g), panel(1000, 700))).toBe(false);
    expect(v.zoom).toBeGreaterThanOrEqual(fitBounds(g, 1000, 700).zoom * CORNER_FIT_MIN_RATIO);
  });

  it('a graph already clear of the corner keeps the plain fit, and so does a hidden minimap', () => {
    const small: Rect = { x: 0, y: 0, w: 100, h: 60 };
    expect(fitBoundsClear(small, W, H, MINIMAP_CORNER)).toEqual(fitBounds(small, W, H));
    expect(fitBoundsClear(graph, W, H, null)).toEqual(fitBounds(graph, W, H));
  });

  it('when keeping clear costs too much zoom, the plain fit stands (the minimap steps aside)', () => {
    const tiny = { w: 300, h: 220 };
    const v = fitBoundsClear(graph, tiny.w, tiny.h, MINIMAP_CORNER);
    expect(v).toEqual(fitBounds(graph, tiny.w, tiny.h));
  });

  it("never trades the cards' level of detail for the clearance (the minimap steps aside instead)", () => {
    // In the default canvas the wide graph fits with full cards; clear of the corner it would
    // only show compact ones.
    const plain = fitBounds(graph, W, H);
    expect(plain.zoom).toBeGreaterThan(LOD_THRESHOLDS.full * 1.05);
    expect(fitBoundsClear(graph, W, H, MINIMAP_CORNER)).toEqual(plain);
  });

  it('steps aside exactly while a card is under the panel', () => {
    const index = new SpatialIndex(256);
    index.set('a', { x: 0, y: 0, w: 216, h: 200 });
    const query = (r: Rect): readonly string[] => index.query(r);
    const home = { x: 0, y: 0, zoom: 1 };
    expect(minimapCovers(home, { w: W, h: H }, query)).toBe(false);
    // Pan so the card sits in the bottom-right corner.
    const under = { x: -(W - 230), y: -(H - 150), zoom: 1 };
    expect(minimapCovers(under, { w: W, h: H }, query)).toBe(true);
    // A short canvas: the same card reaches under the panel without any pan.
    expect(minimapCovers(home, { w: 400, h: 220 }, query)).toBe(true);
  });
});
