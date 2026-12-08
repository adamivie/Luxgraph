import { describe, expect, it } from 'vitest';

import { type DropClass, type EntityId, type Vec2 } from '@/model';

import { EMPTY_SELECTION, type GraphSelection, type Interaction, type PortEnd } from '../graphEditorStore';
import { type CanvasEvent, type Effect, type HitTarget, snapPosition, step, type StepContext } from './interaction';

const POS: Record<string, Vec2> = { A: [0, 0], B: [300, 0], C: [600, 0] };
const out = (node: string, key = 'out'): PortEnd => ({ node, port: { dir: 'out', key } });
const inp = (node: string, key = 'in'): PortEnd => ({ node, port: { dir: 'in', key } });

function ctx(over: Partial<StepContext> = {}): StepContext {
  let n = 0;
  return {
    viewport: { x: 0, y: 0, zoom: 1 },
    selection: EMPTY_SELECTION,
    snap: false,
    gridPx: 16,
    readOnly: null,
    classify: (): DropClass => ({ kind: 'exact' }),
    edgeInto: () => null,
    edgeSource: () => null,
    edgeTarget: () => null,
    positionOf: (id) => POS[id] ?? null,
    nodesIn: () => ['A', 'B'],
    wiresCrossing: () => [],
    neighbours: () => [],
    isSubgraphHost: (id) => id === 'C',
    mint: () => `M${String((n += 1))}`,
    ...over,
  };
}

const EMPTY: HitTarget = { kind: 'empty' };
const down = (
  target: HitTarget,
  sx = 10,
  sy = 10,
  mods: Partial<Record<'shift' | 'mod' | 'alt' | 'space', boolean>> = {},
  button = 0,
): CanvasEvent => ({
  type: 'pointer-down',
  button,
  sx,
  sy,
  target,
  shift: mods.shift ?? false,
  mod: mods.mod ?? false,
  alt: mods.alt ?? false,
  space: mods.space ?? false,
});
const move = (sx: number, sy: number, over: HitTarget = EMPTY): CanvasEvent => ({ type: 'pointer-move', sx, sy, over });
const up = (sx: number, sy: number, over: HitTarget = EMPTY): CanvasEvent => ({ type: 'pointer-up', sx, sy, over });

/** Runs a gesture and collects every effect. */
function run(
  events: readonly CanvasEvent[],
  c: StepContext,
): { readonly state: Interaction; readonly effects: Effect[] } {
  let state: Interaction = { kind: 'idle' };
  const effects: Effect[] = [];
  for (const e of events) {
    const r = step(state, e, c);
    state = r.interaction;
    effects.push(...r.effects);
  }
  return { state, effects };
}

function sel(nodes: EntityId[]): GraphSelection {
  return { nodes: new Set(nodes), edges: new Set(), primary: nodes[0] ?? null };
}

describe('selection gestures', () => {
  it('marquee selects the nodes in the rectangle; a tiny marquee clears', () => {
    const r = run([down(EMPTY, 0, 0), move(100, 80), up(200, 200)], ctx());
    expect(r.effects).toEqual([{ kind: 'select', nodes: ['A', 'B'], edges: [], mode: 'replace' }]);
    expect(r.state.kind).toBe('idle');
    const click = run([down(EMPTY, 0, 0), up(1, 1)], ctx());
    expect(click.effects).toEqual([{ kind: 'select', nodes: [], edges: [], mode: 'replace' }]);
    const add = run([down(EMPTY, 0, 0, { shift: true }), up(50, 50)], ctx());
    expect(add.effects[0]).toMatchObject({ mode: 'add' });
  });

  it('click selects, Shift adds, Ctrl toggles; clicking a selected node narrows the selection', () => {
    expect(run([down({ kind: 'node', node: 'A' }), up(10, 10)], ctx()).effects).toEqual([
      { kind: 'select', nodes: ['A'], edges: [], mode: 'replace' },
    ]);
    expect(run([down({ kind: 'node', node: 'B' }, 10, 10, { shift: true })], ctx()).effects[0]).toMatchObject({
      mode: 'add',
    });
    const toggled = run(
      [down({ kind: 'node', node: 'A' }, 10, 10, { mod: true })],
      ctx({ selection: sel(['A', 'B']) }),
    );
    expect(toggled.effects[0]).toMatchObject({ mode: 'toggle' });
    expect(toggled.state.kind).toBe('idle');
    const narrowed = run([down({ kind: 'node', node: 'A' }), up(10, 10)], ctx({ selection: sel(['A', 'B']) }));
    expect(narrowed.effects).toEqual([{ kind: 'select', nodes: ['A'], edges: [], mode: 'replace' }]);
  });

  it('pans with the middle button or space-drag', () => {
    const r = run([down(EMPTY, 100, 100, {}, 1), move(150, 120)], ctx({ viewport: { x: 0, y: 0, zoom: 2 } }));
    expect(r.effects).toEqual([{ kind: 'viewport', viewport: { x: -25, y: -10, zoom: 2 } }]);
    expect(run([down({ kind: 'node', node: 'A' }, 0, 0, { space: true })], ctx()).state.kind).toBe('pan');
  });
});

describe('node drags', () => {
  it('sends exactly one move_nodes for a multi-drag', () => {
    const r = run(
      [down({ kind: 'node', node: 'A' }), move(40, 30), move(60, 40), up(110, 60)],
      ctx({ selection: sel(['A', 'B']) }),
    );
    const edits = r.effects.filter((e) => e.kind === 'edit');
    expect(edits).toEqual([
      {
        kind: 'edit',
        label: 'Move 2 nodes',
        edits: [
          {
            kind: 'move_nodes',
            moves: [
              { node: 'A', pos: [100, 50] },
              { node: 'B', pos: [400, 50] },
            ],
          },
        ],
      },
    ]);
  });

  it('snaps the dragged node to the grid and to aligned neighbours', () => {
    const grid = run([down({ kind: 'node', node: 'A' }), up(27, 13)], ctx({ snap: true }));
    expect(grid.effects.find((e) => e.kind === 'edit')).toMatchObject({
      edits: [{ moves: [{ node: 'A', pos: [16, 0] }] }],
    });
    expect(snapPosition(103, 47, { snap: true, gridPx: 16, neighbours: [{ x: 100, y: 500 }] })).toEqual([100, 48]);
    expect(snapPosition(103, 47, { snap: false, gridPx: 16, neighbours: [] })).toEqual([103, 47]);
  });

  it('ignores sub-threshold jitter and duplicates on Alt-drag', () => {
    expect(
      run([down({ kind: 'node', node: 'A' }), up(11, 11)], ctx()).effects.filter((e) => e.kind === 'edit'),
    ).toEqual([]);
    const dup = run([down({ kind: 'node', node: 'A' }, 10, 10, { alt: true }), up(60, 10)], ctx());
    expect(dup.effects).toContainEqual({ kind: 'duplicate', nodes: ['A'], dx: 50, dy: 0 });
  });

  it('only selects in a read-only graph', () => {
    const r = run(
      [down({ kind: 'node', node: 'A' }), move(100, 100), up(100, 100)],
      ctx({ readOnly: 'Linked library' }),
    );
    expect(r.effects).toEqual([{ kind: 'select', nodes: ['A'], edges: [], mode: 'replace' }]);
  });
});

describe('wire drags', () => {
  const portB: HitTarget = { kind: 'port', end: inp('B'), direction: 'in' };

  it('connects on an exact or auto drop, previewing the drop class on hover', () => {
    const c = ctx({ classify: () => ({ kind: 'auto', chain: ['Rasterize'], promote: false }) });
    const r = run([down({ kind: 'port', end: out('A'), direction: 'out' }), move(300, 10, portB)], c);
    expect(r.state).toMatchObject({ kind: 'drag-wire', over: { end: inp('B'), drop: { kind: 'auto' } } });
    const done = step(r.state, up(300, 10, portB), c);
    expect(done.effects).toEqual([
      {
        kind: 'edit',
        label: 'Connect',
        edits: [{ kind: 'connect', edge: { id: 'M1', from: out('A'), to: inp('B') } }],
      },
    ]);
  });

  it('accepts a drag from an input back to an output', () => {
    const r = run(
      [
        down({ kind: 'port', end: inp('B'), direction: 'in' }),
        up(0, 0, { kind: 'port', end: out('A'), direction: 'out' }),
      ],
      ctx(),
    );
    expect(r.effects[0]).toMatchObject({ kind: 'edit', edits: [{ edge: { from: out('A'), to: inp('B') } }] });
  });

  it('offers explicit converters and refuses incompatible drops with the engine code', () => {
    const explicit = ctx({
      classify: () => ({
        kind: 'explicit',
        nodeType: 'lux.ctl.vec_split@1',
        label: 'Split',
        inPort: 'in',
        outPort: 'x',
      }),
    });
    expect(
      run([down({ kind: 'port', end: out('A'), direction: 'out' }), up(0, 0, portB)], explicit).effects[0],
    ).toMatchObject({
      kind: 'explicit-converter',
      nodeType: 'lux.ctl.vec_split@1',
      inPort: 'in',
      outPort: 'x',
    });
    const none = ctx({ classify: () => ({ kind: 'none', code: 'E0201', message: 'incompatible types' }) });
    expect(run([down({ kind: 'port', end: out('A'), direction: 'out' }), up(0, 0, portB)], none).effects).toEqual([
      { kind: 'refused', message: 'E0201: incompatible types' },
    ]);
  });

  it('opens the palette with the source port on an empty drop and ignores self-wires', () => {
    const r = run([down({ kind: 'port', end: out('A'), direction: 'out' }), up(500, 400)], ctx());
    expect(r.effects).toEqual([{ kind: 'palette', at: [500, 400], fromPort: out('A') }]);
    const self = run(
      [
        down({ kind: 'port', end: out('A'), direction: 'out' }),
        up(0, 0, { kind: 'port', end: inp('A'), direction: 'in' }),
      ],
      ctx(),
    );
    expect(self.effects).toEqual([]);
  });

  it('detaches an input wire: empty drop disconnects, another input re-routes in one envelope', () => {
    const c = ctx({
      edgeInto: (end) => (end.node === 'B' ? 'E1' : null),
      edgeSource: () => out('A'),
      edgeTarget: () => inp('B'),
    });
    const drag = down({ kind: 'port', end: inp('B'), direction: 'in' });
    expect(run([drag, up(900, 900)], c).effects).toEqual([
      { kind: 'edit', label: 'Disconnect', edits: [{ kind: 'disconnect', edge: 'E1' }] },
    ]);
    expect(run([drag, up(0, 0, portB)], c).effects).toEqual([]);
    const rerouted = run([drag, up(0, 0, { kind: 'port', end: inp('C'), direction: 'in' })], c);
    expect(rerouted.effects[0]).toMatchObject({
      kind: 'edit',
      edits: [
        { kind: 'disconnect', edge: 'E1' },
        { kind: 'connect', edge: { from: out('A'), to: inp('C') } },
      ],
    });
  });

  it('refuses wiring in a read-only graph', () => {
    expect(
      run([down({ kind: 'port', end: out('A'), direction: 'out' })], ctx({ readOnly: 'Show lock' })).effects,
    ).toEqual([{ kind: 'refused', message: 'Show lock' }]);
  });
});

describe('cuts, double-clicks and edges', () => {
  it('Ctrl-drag across wires cuts them in one envelope', () => {
    const r = run(
      [down(EMPTY, 0, 0, { mod: true }), move(50, 50), up(100, 100)],
      ctx({ wiresCrossing: () => ['E1', 'E2'] }),
    );
    expect(r.effects).toEqual([
      {
        kind: 'edit',
        label: 'Cut 2 wires',
        edits: [
          { kind: 'disconnect', edge: 'E1' },
          { kind: 'disconnect', edge: 'E2' },
        ],
      },
    ]);
  });

  it('double-click opens the palette on empty canvas and enters subgraph hosts', () => {
    expect(step({ kind: 'idle' }, { type: 'double-click', sx: 20, sy: 30, target: EMPTY }, ctx()).effects).toEqual([
      { kind: 'palette', at: [20, 30], fromPort: null },
    ]);
    expect(
      step({ kind: 'idle' }, { type: 'double-click', sx: 0, sy: 0, target: { kind: 'node', node: 'C' } }, ctx())
        .effects,
    ).toEqual([{ kind: 'enter-subgraph', host: 'C' }]);
  });

  it('selects edges and opens the inspector from a converter glyph', () => {
    expect(run([down({ kind: 'edge', edge: 'E1' })], ctx()).effects).toEqual([
      { kind: 'select', nodes: [], edges: ['E1'], mode: 'replace' },
    ]);
    expect(run([down({ kind: 'glyph', edge: 'E1' })], ctx()).effects).toContainEqual({
      kind: 'edge-inspector',
      edge: 'E1',
    });
  });

  it('cancel returns to idle', () => {
    expect(step({ kind: 'cut-wires', points: [] }, { type: 'cancel' }, ctx())).toEqual({
      interaction: { kind: 'idle' },
      effects: [],
    });
  });
});
