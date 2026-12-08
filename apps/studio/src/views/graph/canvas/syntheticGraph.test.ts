import { describe, expect, it } from 'vitest';

import { builtinCatalogue, readGraphJson } from '@/model';

import { syntheticGraph } from './syntheticGraph';

describe('syntheticGraph', () => {
  it.each([1, 50, 500, 2000])('builds %i valid nodes with type-valid wires', (n) => {
    const read = readGraphJson(syntheticGraph('perf', n), '/graphs/perf');
    expect(read).not.toBeNull();
    if (read === null) return;
    expect(read.issues).toEqual([]);
    expect(read.graph.nodes.size).toBe(n);
    if (n >= 500) {
      expect(read.graph.edges.size / n).toBeGreaterThan(1.1);
      expect(read.graph.edges.size / n).toBeLessThan(1.6);
    }
    const cat = builtinCatalogue();
    const inputs = new Set<string>();
    for (const e of read.graph.edges.values()) {
      const from = read.graph.nodes.get(e.from.node);
      const to = read.graph.nodes.get(e.to.node);
      expect(from).toBeDefined();
      expect(to).toBeDefined();
      const toDesc = to === undefined ? undefined : cat.get(to.ty);
      expect(toDesc?.inputs.some((p) => p.key === e.to.port.key)).toBe(true);
      // At most one edge per input.
      const key = `${e.to.node}:${e.to.port.key}`;
      expect(inputs.has(key)).toBe(false);
      inputs.add(key);
    }
    for (const node of read.graph.nodes.values()) expect(cat.get(node.ty)).toBeDefined();
  });

  it('is deterministic', () => {
    expect(syntheticGraph('a', 120)).toEqual(syntheticGraph('a', 120));
  });
});
