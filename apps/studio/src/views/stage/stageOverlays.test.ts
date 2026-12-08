import { describe, expect, it } from 'vitest';

import { type PixelGeometry } from '@/viewport';

import { arrowheads, autoWiring, type LabelCandidate, placeLabels, rangeCentroid, wirePath } from './stageOverlays';

function geometry(points: readonly (readonly [number, number, number])[]): PixelGeometry {
  return {
    topoVersion: 1n,
    geomVersion: 1n,
    len: points.length,
    pos: Float32Array.from(points.flat()),
    posLocal: null,
    emitter: null,
    flags: null,
    node: null,
    nativeXy: null,
    uv: null,
    emitters: [],
  };
}

describe('stage overlays', () => {
  const line = geometry(Array.from({ length: 10 }, (_, i) => [i, 0, 0] as const));

  it('follows an emitter range in wire order', () => {
    expect(wirePath(line, { first: 2, len: 3 })).toEqual([
      [2, 0, 0],
      [3, 0, 0],
      [4, 0, 0],
    ]);
  });

  it('samples long ranges evenly and keeps both ends', () => {
    const path = wirePath(line, { first: 0, len: 10 }, 4);
    expect(path).toHaveLength(4);
    expect(path[0]).toEqual([0, 0, 0]);
    expect(path[3]).toEqual([9, 0, 0]);
  });

  it('draws nothing for a range outside the geometry or without positions', () => {
    expect(wirePath(line, { first: 8, len: 5 })).toEqual([]);
    expect(wirePath({ ...line, pos: null }, { first: 0, len: 2 })).toEqual([]);
    expect(rangeCentroid({ ...line, pos: null }, { first: 0, len: 2 })).toBeNull();
  });

  it('anchors a label at the mean pixel position', () => {
    expect(rangeCentroid(line, { first: 0, len: 10 })).toEqual([4.5, 0, 0]);
  });

  it('spaces arrowheads along the projected path, pointing along it', () => {
    const heads = arrowheads(
      [
        [0, 0],
        [300, 0],
      ],
      100,
      6,
    );
    expect(heads).toHaveLength(3);
    // The first arrow sits half a spacing in, its tip 6 px further along +x.
    expect(heads[0]?.split(' ')[0]).toBe('56.0,0.0');
  });
});

describe('automatic wiring and label placement (W10, W12)', () => {
  const props = {
    m: { model: { type: 'Matrix' } },
    t: { model: { type: 'Tree' } },
    g: { model: { type: 'CustomGrid' } },
    l: { model: { type: 'Line' } },
  };
  it('shows the wiring when a matrix, tree or custom grid is selected', () => {
    expect(autoWiring(['l'], props)).toBe(false);
    expect(autoWiring([], props)).toBe(false);
    expect(autoWiring(['l', 'm'], props)).toBe(true);
    expect(autoWiring(['t'], props)).toBe(true);
    expect(autoWiring(['g'], props)).toBe(true);
    expect(autoWiring(['missing'], props)).toBe(false);
  });

  const label = (id: string, x: number, over: Partial<LabelCandidate> = {}): LabelCandidate => ({
    id,
    x,
    y: 100,
    text: 'Prop',
    selected: false,
    hovered: false,
    size: 10,
    ...over,
  });
  it('hides overlapped labels, keeping selected, then hovered, then larger props', () => {
    expect([...placeLabels([label('a', 100), label('b', 300)])].sort()).toEqual(['a', 'b']);
    expect([...placeLabels([label('a', 100), label('b', 110, { size: 50 })])]).toEqual(['b']);
    expect([...placeLabels([label('a', 100, { hovered: true }), label('b', 110, { size: 50 })])]).toEqual(['a']);
    expect(
      [
        ...placeLabels([label('a', 100, { hovered: true }), label('b', 110, { selected: true }), label('c', 400)]),
      ].sort(),
    ).toEqual(['b', 'c']);
  });
});
