import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { produce } from 'immer';
import { describe, expect, it } from 'vitest';

import { copyFragment, edgeJson, type GraphDoc, nodeJson, readGraphAt } from '@/model';
import { memoryPrefsBackend, Prefs } from '@/shell';
import { type CanonicalDoc } from '@/state';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../../tests/unit/support/shellHarness';
import { graphStoreFor } from '../graphContext';
import { LAST_GRAPH_PREF } from '../GraphMode';
import { createFragmentClipboard } from './clipboard';
import { DUPLICATE_OFFSET } from './graphActions';
import { applyGraphEdits, beginGraphGesture, ghostOf, parseGraphGhost, predictEdits } from './graphEdits';

const g2Target = { root: 'g2', chain: [] as string[] };

function readG2(doc: unknown): GraphDoc {
  const r = readGraphAt(doc, g2Target);
  if (r === null) throw new Error('g2 does not parse');
  return r.graph;
}

async function wiredShell() {
  const prefs = new Prefs(memoryPrefsBackend());
  prefs.set(LAST_GRAPH_PREF, 'g2');
  const h = renderShell({ path: '/content', prefs, engine: { doc: { ...demoDocument(), graphs: demoGraphs() } } });
  await h.connect();
  await screen.findByRole('application');
  return h;
}

const nodesOf = (h: Awaited<ReturnType<typeof wiredShell>>): Record<string, unknown> => {
  const v = h.m1a.engine.getAt('/graphs/g2/nodes');
  return typeof v === 'object' && v !== null ? (v as Record<string, unknown>) : {};
};

describe('graph edit helpers', () => {
  it('builds one diff ghost for structural edits and none for parameter edits', () => {
    const node = nodeJson({ id: 'x', ty: 'lux.gen.solid@1', pos: [1, 2] });
    const ghost = ghostOf([
      { kind: 'add_node', node },
      {
        kind: 'connect',
        edge: {
          id: 'e9',
          from: { node: 'x', port: { dir: 'out', key: 'out' } },
          to: { node: 'n3', port: { dir: 'in', key: 'in' } },
        },
      },
      { kind: 'remove_nodes', nodes: ['n4'] },
    ]);
    expect(ghost).not.toBeNull();
    expect(parseGraphGhost(ghost)).toEqual(ghost);
    expect(ghost?.addNodes).toHaveLength(1);
    expect(ghost?.addEdges.map((e) => e.id)).toEqual(['e9']);
    expect(ghost?.removeNodes).toEqual(['n4']);
    expect(ghostOf([{ kind: 'set_param', node: 'n1', param: 'speed', value: 2 }])).toBeNull();
    expect(parseGraphGhost({ schema: 'other' })).toBeNull();
    expect(parseGraphGhost(null)).toBeNull();
  });

  it('predicts moves, params, bypass and labels on the draft (null resets a param)', () => {
    const doc = { graphs: demoGraphs() } as unknown as CanonicalDoc;
    const withSpeed = produce(doc, (d) => {
      predictEdits(d, g2Target, [{ kind: 'set_param', node: 'n1', param: 'speed', value: 3 }]);
    });
    const next = produce(withSpeed, (d) => {
      predictEdits(d, g2Target, [
        { kind: 'move_nodes', moves: [{ node: 'n1', pos: [10, 20] }] },
        { kind: 'set_param', node: 'n1', param: 'speed', value: null },
        { kind: 'set_bypass', node: 'n2', bypass: true },
        { kind: 'set_label', node: 'n3', label: 'Out' },
      ]);
    });
    expect(readG2(withSpeed).nodes.get('n1')?.params['speed']).toBe(3);
    const g = readG2(next);
    expect(g.nodes.get('n1')?.pos).toEqual([10, 20]);
    expect(g.nodes.get('n1')?.params['speed']).toBeUndefined();
    expect(g.nodes.get('n2')?.bypass).toBe(true);
    expect(g.nodes.get('n3')?.label).toBe('Out');
    // The source document is untouched (immer).
    expect(readG2(doc).nodes.get('n1')?.pos).toEqual([0, 0]);
  });

  it('round-trips fragments through the in-window clipboard when the system one is missing', async () => {
    const clip = createFragmentClipboard({ clipboard: undefined as unknown as Clipboard });
    expect(await clip.read()).toBeNull();
    const fragment = copyFragment(readG2({ graphs: demoGraphs() }), ['n1', 'n2']);
    await clip.write(fragment);
    expect(await clip.read()).toEqual(fragment);
  });

  it('prefers a fragment on the system clipboard and ignores foreign text', async () => {
    let text = '';
    const fake = {
      writeText: (t: string) => {
        text = t;
        return Promise.resolve();
      },
      readText: () => Promise.resolve(text),
    } as unknown as Clipboard;
    const clip = createFragmentClipboard({ clipboard: fake });
    const fragment = copyFragment(readG2({ graphs: demoGraphs() }), ['n4']);
    await clip.write(fragment);
    expect(JSON.parse(text)).toEqual(fragment);
    expect(await clip.read()).toEqual(fragment);
    text = 'hello';
    expect(await clip.read()).toBeNull();
  });
});

describe('graph edits against the mock engine', () => {
  it('connects, replacing the wire into the same input, and undoes as one entry', async () => {
    const h = await wiredShell();
    const outer = readG2(h.services.store.getState().doc.view);
    const ok = await applyGraphEdits(
      h.services,
      g2Target,
      outer,
      [
        {
          kind: 'connect',
          edge: {
            id: 'e7',
            from: { node: 'n4', port: { dir: 'out', key: 'out' } },
            to: { node: 'n2', port: { dir: 'in', key: 'in' } },
          },
        },
      ],
      'Connect',
    );
    expect(ok).toBe(true);
    expect(h.m1a.engine.getAt('/graphs/g2/edges/e7')).toEqual(
      edgeJson({
        id: 'e7',
        from: { node: 'n4', port: { dir: 'out', key: 'out' } },
        to: { node: 'n2', port: { dir: 'in', key: 'in' } },
      }),
    );
    expect(h.m1a.engine.getAt('/graphs/g2/edges/e1')).toBeUndefined();
    expect(h.m1a.undoLabels().at(-1)).toBe('Connect');
    fireEvent.keyDown(window, { key: 'z', ctrlKey: true, metaKey: true });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/edges/e1')).toBeDefined();
    });
    expect(h.m1a.engine.getAt('/graphs/g2/edges/e7')).toBeUndefined();
  });

  it('reports a rejected edit and rolls the prediction back', async () => {
    const h = await wiredShell();
    const outer = readG2(h.services.store.getState().doc.view);
    const ok = await applyGraphEdits(
      h.services,
      g2Target,
      outer,
      [{ kind: 'set_param', node: 'n1', param: 'speed', value: { __reject: true } }],
      'Set speed',
      { quiet: true },
    );
    expect(ok).toBe(false);
    await waitFor(() => {
      expect(h.services.store.getState().doc.pending).toHaveLength(0);
    });
    expect(readG2(h.services.store.getState().doc.view).nodes.get('n1')?.params['speed']).toBeUndefined();
  });

  it('coalesces a gesture into one undo entry', async () => {
    const h = await wiredShell();
    const before = h.m1a.undoLabels().length;
    const gesture = await beginGraphGesture(
      h.services,
      g2Target,
      () => readG2(h.services.store.getState().doc.view),
      'Move nodes',
    );
    expect(gesture).not.toBeNull();
    for (const x of [10, 20, 30]) await gesture?.send([{ kind: 'move_nodes', moves: [{ node: 'n4', pos: [x, 260] }] }]);
    await gesture?.end(true);
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/nodes/n4/pos')).toEqual([30, 260]);
    });
    expect(h.m1a.undoLabels().length).toBe(before + 1);
  });

  it('duplicates, copies and pastes the selection with fresh ids at an offset', async () => {
    const h = await wiredShell();
    const store = graphStoreFor(h.services);
    act(() => {
      store.getState().select({ nodes: ['n4'] }, 'replace');
    });
    fireEvent.keyDown(window, { key: 'd', ctrlKey: true, metaKey: true });
    await waitFor(() => {
      expect(Object.keys(nodesOf(h))).toHaveLength(5);
    });
    const added = Object.entries(nodesOf(h)).find(([id]) => !['n1', 'n2', 'n3', 'n4'].includes(id));
    expect(added).toBeDefined();
    expect((added?.[1] as { pos: number[] }).pos).toEqual([DUPLICATE_OFFSET, 260 + DUPLICATE_OFFSET]);
    // The duplicate becomes the selection.
    await waitFor(() => {
      expect([...store.getState().selection.nodes]).toEqual([added?.[0]]);
    });

    act(() => {
      store.getState().select({ nodes: ['n1', 'n2'] }, 'replace');
    });
    fireEvent.keyDown(window, { key: 'c', ctrlKey: true, metaKey: true });
    fireEvent.keyDown(window, { key: 'v', ctrlKey: true, metaKey: true });
    await waitFor(() => {
      expect(Object.keys(nodesOf(h))).toHaveLength(7);
    });
    // The wire between the copied nodes is pasted too, between the new ids.
    const edges = h.m1a.engine.getAt('/graphs/g2/edges') as Record<
      string,
      { from: { node: string }; to: { node: string } }
    >;
    const pastedEdges = Object.values(edges).filter((e) => !['n1', 'n2', 'n3', 'n4'].includes(e.from.node));
    expect(pastedEdges).toHaveLength(1);
  });

  it('selects all with Mod+A and clears with Escape', async () => {
    const h = await wiredShell();
    const store = graphStoreFor(h.services);
    fireEvent.keyDown(window, { key: 'a', ctrlKey: true, metaKey: true });
    await waitFor(() => {
      expect(store.getState().selection.nodes.size).toBe(4);
    });
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => {
      expect(store.getState().selection.nodes.size).toBe(0);
    });
  });
});
