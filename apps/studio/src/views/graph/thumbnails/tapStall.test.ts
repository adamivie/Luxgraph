import { describe, expect, it } from 'vitest';

import { type NodeTapStall } from '@/gen/proto';

import { stallDetail, stallOf, stallText } from './tapStall';

const STALLS: readonly NodeTapStall[] = [
  { client: 2, stream_id: 7, cause: 'encode', since_ms: 1 },
  { client: 3, stream_id: 9, cause: 'stale', since_ms: 2 },
];

describe('node preview stalls (01-10)', () => {
  it("finds this client's stream only", () => {
    expect(stallOf(STALLS, 2, 7)).toBe('encode');
    // Another client's stream with this id, or another stream of this client: not ours.
    expect(stallOf(STALLS, 3, 7)).toBeNull();
    expect(stallOf(STALLS, 2, 9)).toBeNull();
  });

  it('reports nothing without stalls, a client id or an open stream', () => {
    expect(stallOf(undefined, 2, 7)).toBeNull();
    expect(stallOf([], 2, 7)).toBeNull();
    expect(stallOf(STALLS, null, 7)).toBeNull();
    expect(stallOf(STALLS, 2, null)).toBeNull();
  });

  it('names every cause', () => {
    expect(stallText('no_geometry')).toBe('preview stalled: no geometry');
    expect(stallText('generation')).toBe('preview stalled: generation');
    for (const cause of ['generation', 'empty', 'no_geometry', 'encode', 'stale'] as const)
      expect(stallDetail(cause)).toMatch(/^Node preview stalled: \w/);
  });
});
