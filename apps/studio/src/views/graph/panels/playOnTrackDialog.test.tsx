import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { GRAPH_OUTPUT_NODE_TYPE } from '@/model';
import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../../tests/unit/support/shellHarness';
import { graphStoreFor } from '../graphContext';
import { LAST_GRAPH_PREF } from '../GraphMode';

function shell() {
  const prefs = new Prefs(memoryPrefsBackend());
  prefs.set(LAST_GRAPH_PREF, 'g2');
  return renderShell({ path: '/content', prefs, engine: { doc: { ...demoDocument(), graphs: demoGraphs() } } });
}

type Tracks = Record<string, { name?: string; clip_slots?: { clip?: { graph?: string; name?: string } }[] }>;

describe('creating a graph and playing it on a track (M1c B2 verification)', () => {
  it('creates a new graph with its output node from the graph picker and opens it', async () => {
    const h = shell();
    await h.connect();
    await screen.findByRole('application', { name: /Graph Wired/ });
    fireEvent.click(screen.getByRole('button', { name: 'Graphs…' }));
    const picker = await screen.findByRole('dialog', { name: 'Open graph' });
    fireEvent.click(within(picker).getByRole('button', { name: 'New graph' }));
    await screen.findByRole('application', { name: /Graph Graph 1/ });
    const graphs = h.m1a.engine.getAt('/graphs') as Record<
      string,
      { name?: string; nodes?: Record<string, { ty?: string }> }
    >;
    const created = Object.values(graphs).find((g) => g.name === 'Graph 1');
    expect(created).toBeDefined();
    expect(Object.values(created?.nodes ?? {}).map((n) => n.ty)).toEqual([GRAPH_OUTPUT_NODE_TYPE]);
  });

  it('puts the open graph on a new track as one clip and focuses that clip instance', async () => {
    const h = shell();
    await h.connect();
    await screen.findByRole('application', { name: /Graph Wired/ });
    fireEvent.click(screen.getByRole('button', { name: 'Play on track…' }));
    const dialog = await screen.findByRole('dialog', { name: 'Play on a track' });
    fireEvent.change(within(dialog).getByLabelText('New track name'), { target: { value: 'Look' } });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Add clip' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Play on a track' })).toBeNull();
    });
    const tracks = h.m1a.engine.getAt('/mixer/tracks') as Tracks;
    const look = Object.values(tracks).find((t) => t.name === 'Look');
    expect(look?.clip_slots?.map((s) => s.clip?.graph)).toEqual(['g2']);
    expect((h.m1a.engine.getAt('/mixer/track_order') as string[]).length).toBe(4);
    await screen.findByText(/slot 1 of Look/);
  });

  it('appends a slot to an existing track', async () => {
    const h = shell();
    await h.connect();
    await screen.findByRole('application', { name: /Graph Wired/ });
    fireEvent.click(screen.getByRole('button', { name: 'Play on track…' }));
    const dialog = await screen.findByRole('dialog', { name: 'Play on a track' });
    fireEvent.change(within(dialog).getByLabelText('Clip name'), { target: { value: 'Wired A' } });
    fireEvent.click(within(dialog).getByRole('combobox', { name: 'Track' }));
    fireEvent.click(await screen.findByRole('option', { name: /Beams/ }));
    expect(within(dialog).queryByLabelText('New track name')).toBeNull();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Add clip' }));
    await waitFor(() => {
      const t2 = (h.m1a.engine.getAt('/mixer/tracks') as Tracks)['t2'];
      expect(t2?.clip_slots?.map((s) => s.clip?.name)).toEqual(['Wired A']);
    });
    expect((h.m1a.engine.getAt('/mixer/track_order') as string[]).length).toBe(3);
  });
});

describe('palette search from a wire with no wireable match (M1c B2 verification)', () => {
  it('falls back to unconnected hits and says so, then adds one without a wire', async () => {
    const h = shell();
    await h.connect();
    await screen.findByRole('application', { name: /Graph Wired/ });
    const edgesBefore = Object.keys(h.m1a.engine.getAt('/graphs/g2/edges') ?? {}).length;
    act(() => {
      graphStoreFor(h.services)
        .getState()
        .openPalette([0, 600], { node: 'n3', port: { dir: 'out', key: 'out' } });
    });
    const dialog = await screen.findByRole('dialog', { name: 'Add a node to the wire' });
    const search = within(dialog).getByRole('combobox', { name: 'Search nodes' });
    fireEvent.change(search, { target: { value: 'plasma' } });
    await within(dialog).findByText('Nothing here takes this wire; these are added unconnected.');
    expect(within(dialog).getAllByRole('option').length).toBeGreaterThan(0);
    fireEvent.keyDown(search, { key: 'Enter' });
    await waitFor(() => {
      const nodes = h.m1a.engine.getAt('/graphs/g2/nodes') as Record<string, { ty?: string }>;
      expect(Object.values(nodes).filter((n) => n.ty === 'lux.gen.plasma@1').length).toBe(2);
    });
    expect(Object.keys(h.m1a.engine.getAt('/graphs/g2/edges') ?? {}).length).toBe(edgesBefore);
  });
});
