import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../tests/mock-engine/mockGraph';
import { demoDocument } from '../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../tests/unit/support/shellHarness';
import { graphStoreFor } from './graphContext';
import { initialGraph, LAST_GRAPH_PREF } from './GraphMode';

function wiredShell() {
  const prefs = new Prefs(memoryPrefsBackend());
  prefs.set(LAST_GRAPH_PREF, 'g2');
  return renderShell({ path: '/content', prefs, engine: { doc: { ...demoDocument(), graphs: demoGraphs() } } });
}

const nodeCard = (name: RegExp): HTMLElement => {
  const card = screen
    .getAllByRole('group')
    .find((el) => el.getAttribute('aria-roledescription') === 'node' && name.test(el.getAttribute('aria-label') ?? ''));
  if (card === undefined) throw new Error(`no node card ${String(name)}`);
  return card;
};

describe('initialGraph', () => {
  const summaries = [
    { id: 'a', name: 'A', kind: 'Effect' as const, nodeCount: 0 },
    { id: 'b', name: 'B', kind: 'Content' as const, nodeCount: 0 },
  ];
  it('prefers the shell selection, then the last graph, then the first content graph', () => {
    expect(initialGraph(summaries, { k: 'graph', id: 'a' }, 'b')).toBe('a');
    expect(initialGraph(summaries, { k: 'node', id: 'n', graph: 'b' }, 'a')).toBe('b');
    expect(initialGraph(summaries, null, 'a')).toBe('a');
    expect(initialGraph(summaries, null, 'gone')).toBe('b');
    expect(initialGraph([], null, null)).toBeNull();
  });
});

describe('Content mode (node editor)', () => {
  it('renders the wired graph as node cards with accessible ports', async () => {
    const h = wiredShell();
    await h.connect();
    await waitFor(() => {
      expect(nodeCard(/Hue shift/i)).toBeInTheDocument();
    });
    const card = nodeCard(/Hue shift/i);
    expect(within(card).getAllByRole('button').length).toBeGreaterThan(0);
    expect(nodeCard(/Plasma/i)).toBeInTheDocument();
    expect(nodeCard(/Brightness/i)).toBeInTheDocument();
    // The editor store points at the graph the prefs remembered.
    expect(graphStoreFor(h.services).getState().target?.root).toBe('g2');
  });

  it('deletes the selection (and its incident wires) as one undoable edit', async () => {
    const h = wiredShell();
    await h.connect();
    await waitFor(() => {
      expect(nodeCard(/Hue shift/i)).toBeInTheDocument();
    });
    const store = graphStoreFor(h.services);
    act(() => {
      store.getState().select({ nodes: ['n2'] }, 'replace');
    });
    const canvas = screen.getByRole('application');
    fireEvent.keyDown(canvas, { key: 'Delete' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/nodes/n2')).toBeUndefined();
    });
    expect(h.m1a.engine.getAt('/graphs/g2/edges/e1')).toBeUndefined();
    expect(h.m1a.engine.getAt('/graphs/g2/edges/e2')).toBeUndefined();
    expect(h.m1a.engine.getAt('/graphs/g2/nodes/n1')).toBeDefined();
    await waitFor(() => {
      expect(screen.queryAllByRole('group').some((el) => /Hue shift/i.test(el.getAttribute('aria-label') ?? ''))).toBe(
        false,
      );
    });
  });

  it('toggles bypass from the keyboard and from the card button', async () => {
    const h = wiredShell();
    await h.connect();
    await waitFor(() => {
      expect(nodeCard(/Brightness/i)).toBeInTheDocument();
    });
    const store = graphStoreFor(h.services);
    act(() => {
      store.getState().select({ nodes: ['n3'] }, 'replace');
    });
    fireEvent.keyDown(screen.getByRole('application'), { key: 'b' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/nodes/n3/bypass')).toBe(true);
    });
    const toggle = within(nodeCard(/Brightness/i)).getByRole('button', { name: /^(Bypass|Enable) /i });
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/nodes/n3/bypass')).toBe(false);
    });
  });

  it('opens the graph a track plays (on its clip instance) when the track is selected', async () => {
    const doc = demoDocument();
    const mixer = doc['mixer'] as { tracks: Record<string, Record<string, unknown>> };
    const t2 = mixer.tracks['t2'];
    if (t2 === undefined) throw new Error('demo track t2 missing');
    mixer.tracks['t2'] = { ...t2, fixed_clip: { clip: 'c9', graph: 'g1' } };
    const prefs = new Prefs(memoryPrefsBackend());
    prefs.set(LAST_GRAPH_PREF, 'g2');
    const h = renderShell({ path: '/content', prefs, engine: { doc: { ...doc, graphs: demoGraphs() } } });
    await h.connect();
    const store = graphStoreFor(h.services);
    await waitFor(() => {
      expect(store.getState().target?.root).toBe('g2');
    });
    act(() => {
      h.services.ui.getState().select({ k: 'track', id: 't2' });
    });
    await waitFor(() => {
      expect(store.getState().target?.root).toBe('g1');
    });
    expect(store.getState().focusedInstance).toEqual({ kind: 'clip', track: 't2', clip: 'c9' });
    // A track without a graph leaves the editor where it is.
    act(() => {
      h.services.ui.getState().select({ k: 'track', id: 't3' });
    });
    expect(store.getState().target?.root).toBe('g1');
  });

  it('shows the empty-project state with a working "New graph" button', async () => {
    const h = renderShell({ path: '/content', engine: { doc: { ...demoDocument(), graphs: {} } } });
    await h.connect();
    const make = await screen.findByRole('button', { name: /new graph/i });
    fireEvent.click(make);
    await waitFor(() => {
      const graphs = h.m1a.engine.getAt('/graphs');
      expect(typeof graphs === 'object' && graphs !== null && Object.keys(graphs).length).toBe(1);
    });
  });
});
