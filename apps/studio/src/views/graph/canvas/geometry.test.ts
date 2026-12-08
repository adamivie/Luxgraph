import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { NODE_DESCRIPTORS } from '@/gen/nodes';
import { type EdgeDoc, type NodeDoc } from '@/model';

import { anchorWorld, NODE_METRICS, nodeGeometry, REROUTE_SIZE } from './nodeGeometry';
import { SpatialIndex } from './spatialIndex';
import {
  fitBounds,
  intersects,
  screenToWorld,
  visibleWorld,
  wheelZoomFactor,
  worldToScreen,
  zoomAt,
  type Rect,
} from './viewportMath';
import { curveBounds, curvePoint, distanceToCurve, polylineCrosses, wireCurve } from './wireGeometry';

const finite = (min: number, max: number) => fc.double({ min, max, noNaN: true, noDefaultInfinity: true });
const viewport = fc.record({ x: finite(-1e4, 1e4), y: finite(-1e4, 1e4), zoom: finite(0.08, 2.5) });

describe('viewportMath', () => {
  it('round-trips screen and world', () => {
    fc.assert(
      fc.property(viewport, finite(0, 2000), finite(0, 2000), (v, sx, sy) => {
        const [wx, wy] = screenToWorld(v, sx, sy);
        const [rx, ry] = worldToScreen(v, wx, wy);
        expect(rx).toBeCloseTo(sx, 6);
        expect(ry).toBeCloseTo(sy, 6);
      }),
    );
  });

  it('keeps the world point under the pointer fixed while zooming', () => {
    fc.assert(
      fc.property(viewport, finite(0.2, 5), finite(0, 1600), finite(0, 900), (v, f, sx, sy) => {
        const before = screenToWorld(v, sx, sy);
        const next = zoomAt(v, f, sx, sy);
        const after = screenToWorld(next, sx, sy);
        expect(next.zoom).toBeGreaterThanOrEqual(0.08);
        expect(next.zoom).toBeLessThanOrEqual(2.5);
        expect(after[0]).toBeCloseTo(before[0], 4);
        expect(after[1]).toBeCloseTo(before[1], 4);
      }),
    );
  });

  it('fits bounds inside the canvas, never zooming above 1', () => {
    const v = fitBounds({ x: 100, y: 100, w: 400, h: 200 }, 1200, 800);
    expect(v.zoom).toBe(1);
    const [cx, cy] = worldToScreen(v, 300, 200);
    expect(cx).toBeCloseTo(600);
    expect(cy).toBeCloseTo(400);
    const big = fitBounds({ x: 0, y: 0, w: 10000, h: 1000 }, 1200, 800);
    const [x0] = worldToScreen(big, 0, 0);
    const [x1] = worldToScreen(big, 10000, 0);
    expect(x0).toBeCloseTo(48);
    expect(x1).toBeCloseTo(1152);
  });

  it('grows the visible world by a screen margin', () => {
    expect(visibleWorld({ x: 10, y: 20, zoom: 2 }, 200, 100, 20)).toEqual({ x: 0, y: 10, w: 120, h: 70 });
  });

  it('maps wheel deltas to zoom factors', () => {
    expect(wheelZoomFactor(-100, 0, false)).toBeGreaterThan(1);
    expect(wheelZoomFactor(100, 0, false)).toBeLessThan(1);
    expect(wheelZoomFactor(3, 1, false)).toBeCloseTo(wheelZoomFactor(48, 0, false));
    expect(wheelZoomFactor(-10, 0, true)).toBeGreaterThan(wheelZoomFactor(-10, 0, false));
  });
});

describe('SpatialIndex', () => {
  const rect = fc.record({ x: finite(-3000, 3000), y: finite(-3000, 3000), w: finite(1, 600), h: finite(1, 600) });

  it('answers queries like a brute-force scan after inserts, moves and deletes', () => {
    fc.assert(
      fc.property(
        fc.array(fc.tuple(fc.integer({ min: 0, max: 40 }), rect, fc.boolean()), { maxLength: 120 }),
        fc.array(rect, { minLength: 1, maxLength: 10 }),
        (ops, queries) => {
          const index = new SpatialIndex(256);
          const truth = new Map<string, Rect>();
          for (const [n, r, del] of ops) {
            const id = `N${String(n)}`;
            if (del) {
              index.delete(id);
              truth.delete(id);
            } else {
              index.set(id, r);
              truth.set(id, r);
            }
          }
          for (const q of [...queries, { x: -1e5, y: -1e5, w: 2e5, h: 2e5 }]) {
            const expected = [...truth]
              .filter(([, r]) => intersects(r, q))
              .map(([id]) => id)
              .sort();
            expect([...index.query(q)].sort()).toEqual(expected);
          }
          expect(index.size).toBe(truth.size);
          const b = index.bounds();
          if (truth.size === 0) expect(b).toBeNull();
          else {
            const xs = [...truth.values()];
            expect(b?.x).toBe(Math.min(...xs.map((r) => r.x)));
            expect((b?.y ?? 0) + (b?.h ?? 0)).toBeCloseTo(Math.max(...xs.map((r) => r.y + r.h)));
          }
        },
      ),
    );
  });
});

describe('wireGeometry', () => {
  it('runs from anchor to anchor with horizontal tangents and stays inside its bounds', () => {
    fc.assert(
      fc.property(
        finite(-2000, 2000),
        finite(-2000, 2000),
        finite(-2000, 2000),
        finite(-2000, 2000),
        (x0, y0, x1, y1) => {
          const c = wireCurve(x0, y0, x1, y1);
          expect(c.c1y).toBe(y0);
          expect(c.c2y).toBe(y1);
          expect(c.c1x).toBeGreaterThan(x0);
          expect(c.c2x).toBeLessThan(x1);
          const start = curvePoint(c, 0);
          expect(start[0]).toBeCloseTo(x0);
          expect(start[1]).toBeCloseTo(y0);
          const end = curvePoint(c, 1);
          expect(end[0]).toBeCloseTo(x1);
          expect(end[1]).toBeCloseTo(y1);
          const b = curveBounds(c);
          for (const t of [0.1, 0.5, 0.9]) {
            const [x, y] = curvePoint(c, t);
            expect(x).toBeGreaterThanOrEqual(b.x - 1e-6);
            expect(y).toBeLessThanOrEqual(b.y + b.h + 1e-6);
          }
        },
      ),
    );
  });

  it('measures distance and detects cuts', () => {
    const c = wireCurve(0, 0, 400, 0);
    expect(distanceToCurve(c, 200, 0)).toBeLessThan(0.5);
    expect(distanceToCurve(c, 200, 30)).toBeCloseTo(30, 0);
    expect(
      polylineCrosses(c, [
        [200, -50],
        [200, 50],
      ]),
    ).toBe(true);
    expect(
      polylineCrosses(c, [
        [200, 10],
        [300, 50],
      ]),
    ).toBe(false);
  });
});

function node(id: string, ty: string, extra: Partial<NodeDoc> = {}): NodeDoc {
  return { id, ty, label: null, params: {}, bypass: false, onError: null, pos: [100, 50], subgraph: null, ...extra };
}

describe('nodeGeometry', () => {
  const descriptorOf = (ty: string) => NODE_DESCRIPTORS.find((d) => d.ty === ty);
  const blend = descriptorOf('lux.comp.blend@1');

  it('is deterministic, places inputs left and outputs right, and shrinks with the LOD', () => {
    if (blend === undefined) throw new Error('blend descriptor');
    const n = node('A', blend.ty);
    const full = nodeGeometry(n, blend, [], 'full', false);
    expect(nodeGeometry(n, blend, [], 'full', false)).toEqual(full);
    expect(full.w).toBe(NODE_METRICS.width);
    expect(full.inputs.map((a) => a.port.key)).toEqual(blend.inputs.map((p) => p.key));
    expect(full.inputs.every((a) => a.dx === 0)).toBe(true);
    expect(full.outputs.every((a) => a.dx === full.w)).toBe(true);
    expect(full.thumbnail?.kind).toBe('thumb');
    const compact = nodeGeometry(n, blend, [], 'compact', false);
    expect(compact.w).toBe(NODE_METRICS.compactWidth);
    // Compact keeps the (narrower) thumbnail — light is the content — and drops the param rows.
    expect(compact.thumbnail?.kind).toBe('thumb');
    expect(compact.thumbnail?.w).toBeLessThan(full.thumbnail?.w ?? 0);
    expect(compact.h).toBeLessThan(full.h);
    expect(nodeGeometry(n, blend, [], 'blocks', false).thumbnail).toBeNull();
    const collapsed = nodeGeometry(n, blend, [], 'full', true);
    expect(collapsed.h).toBe(NODE_METRICS.header);
  });

  it('always shows wired params and flags unwired required inputs', () => {
    if (blend === undefined) throw new Error('blend descriptor');
    const param = blend.params.find((p) => p.spec.kind === 'float');
    if (param === undefined) throw new Error('blend has a float param');
    const wire: EdgeDoc = {
      id: 'E',
      from: { node: 'S', port: { dir: 'out', key: 'out' } },
      to: { node: 'A', port: { dir: 'param', key: param.key } },
    };
    const g = nodeGeometry(node('A', blend.ty), blend, [wire], 'blocks', false);
    expect(g.params.map((p) => p.port.key)).toEqual([param.key]);
    const requiredInputs = blend.inputs.filter((p) => p.required).map((p) => p.key);
    expect(g.inputs.filter((a) => a.required).map((a) => a.port.key)).toEqual(requiredInputs);
    const at = anchorWorld(node('A', blend.ty), g, { dir: 'param', key: param.key }, null);
    expect(at?.[0]).toBe(100);
    const moved = anchorWorld(
      node('A', blend.ty),
      g,
      { dir: 'param', key: param.key },
      { ids: new Set(['A']), dx: 10, dy: 5 },
    );
    expect(moved?.[0]).toBe(110);
    expect(anchorWorld(node('A', blend.ty), g, { dir: 'out', key: 'nope' }, null)).toBeNull();
  });

  it('derives ports of unknown types from edges and of subgraphs from the interface', () => {
    const edges: EdgeDoc[] = [
      {
        id: 'E1',
        from: { node: 'X', port: { dir: 'out', key: 'o' } },
        to: { node: 'U', port: { dir: 'in', key: 'src' } },
      },
      {
        id: 'E2',
        from: { node: 'U', port: { dir: 'out', key: 'res' } },
        to: { node: 'Y', port: { dir: 'in', key: 'in' } },
      },
    ];
    const g = nodeGeometry(node('U', 'user.unknown@1'), undefined, edges, 'full', false);
    expect(g.inputs.map((a) => a.port.key)).toEqual(['src']);
    expect(g.outputs.map((a) => a.port.key)).toEqual(['res']);
    const linked = nodeGeometry(
      node('L', 'lux.struct.subgraph@1', { subgraph: { kind: 'linked', library: 'LIB' } }),
      descriptorOf('lux.struct.subgraph@1'),
      [],
      'full',
      false,
      { interface: { inputs: [{ key: 'a', ty: { Exact: 'Frame' }, label: 'A', required: true }], outputs: [] } },
    );
    expect(linked.inputs.map((a) => a.label)).toEqual(['A']);
  });

  it('draws reroutes as dots with centred anchors', () => {
    const d = descriptorOf('lux.struct.reroute@1');
    const g = nodeGeometry(node('R', 'lux.struct.reroute@1'), d, [], 'full', false);
    expect(g.dot).toBe(true);
    expect(g.w).toBe(REROUTE_SIZE);
    expect(g.outputs[0]?.dx).toBe(REROUTE_SIZE / 2);
  });
});
