/**
 * Deterministic synthetic graph for the `/__perf/graph` harness and the perf
 * spec (docs/dev/M1c-B2-node-editor.md §6): a layered graph of `nodes`
 * real catalogue nodes (generators in the first column, effects and
 * composites after) with about 1.4 edges per node, every edge type-valid.
 *
 * Owner: canvas agent.
 */

import { type Json } from '@/model';

/** Columns are this far apart (world units); rows `ROW_GAP`. */
const COL_GAP = 400;
const ROW_GAP = 340;
const GENERATORS = ['lux.gen.plasma@1', 'lux.gen.rainbow@1', 'lux.gen.noise@1', 'lux.gen.solid@1'] as const;
const EFFECTS = [
  'lux.fx.hue_shift@1',
  'lux.fx.brightness@1',
  'lux.fx.contrast@1',
  'lux.fx.colorize@1',
  'lux.fx.fade@1',
] as const;
const BLEND = 'lux.comp.blend@1';

/** A `/graphs/{id}` value with `nodes` nodes laid out in square-ish columns. */
export function syntheticGraph(id: string, nodes: number): Record<string, Json> {
  const n = Math.max(1, Math.floor(nodes));
  const rows = Math.max(1, Math.round(Math.sqrt(n / 1.6)));
  const nodeOut: Record<string, Json> = {};
  const edgeOut: Record<string, Json> = {};
  const nid = (i: number): string => `n${String(i).padStart(5, '0')}`;
  let edges = 0;
  const connect = (from: number, to: number, port: string): void => {
    const eid = `e${String(edges).padStart(5, '0')}`;
    edges += 1;
    edgeOut[eid] = {
      id: eid,
      from: { node: nid(from), port: { Out: 'out' } },
      to: { node: nid(to), port: { In: port } },
    };
  };
  for (let i = 0; i < n; i += 1) {
    const col = Math.floor(i / rows);
    const row = i % rows;
    let ty: string;
    if (col === 0) ty = GENERATORS[row % GENERATORS.length] ?? 'lux.gen.solid@1';
    else if (row % 3 === 2) ty = BLEND;
    else ty = EFFECTS[(row + col) % EFFECTS.length] ?? 'lux.fx.fade@1';
    nodeOut[nid(i)] = {
      id: nid(i),
      ty,
      label: null,
      params: {},
      bypass: false,
      on_error: null,
      pos: [col * COL_GAP, row * ROW_GAP + (col % 2) * (ROW_GAP / 2)],
    };
    if (col === 0) continue;
    const prevBase = (col - 1) * rows;
    const a = prevBase + row;
    if (ty === BLEND) {
      connect(a, i, 'a');
      connect(prevBase + ((row + 1) % rows), i, 'b');
    } else connect(a, i, 'in');
  }
  return { id, name: `Perf ${String(n)}`, kind: 'Content', nodes: nodeOut, edges: edgeOut };
}
