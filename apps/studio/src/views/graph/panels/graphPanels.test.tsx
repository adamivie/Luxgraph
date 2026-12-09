import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { type Json } from '@/model';
import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../../tests/unit/support/shellHarness';
import { graphStoreFor } from '../graphContext';
import { LAST_GRAPH_PREF } from '../GraphMode';

/** The wired demo graph plus an unconnected Brightness node (`n5`: E0103 in the mock). */
function panelsShell() {
  const prefs = new Prefs(memoryPrefsBackend());
  prefs.set(LAST_GRAPH_PREF, 'g2');
  const graphs = demoGraphs() as Record<string, { nodes: Record<string, Json> }>;
  const g2 = graphs['g2'];
  if (g2 === undefined) throw new Error('no g2');
  g2.nodes['n5'] = {
    id: 'n5',
    ty: 'lux.fx.brightness@1',
    label: null,
    params: {},
    bypass: false,
    on_error: null,
    pos: [640, 260],
  };
  return renderShell({ path: '/content', prefs, engine: { doc: { ...demoDocument(), graphs: graphs } } });
}

const nodesOf = (h: ReturnType<typeof panelsShell>): Record<string, { ty?: string }> =>
  (h.m1a.engine.getAt('/graphs/g2/nodes') ?? {}) as Record<string, { ty?: string }>;

async function ready(h: ReturnType<typeof panelsShell>): Promise<void> {
  await h.connect();
  await screen.findByRole('application', { name: /Graph Wired/ });
}

describe('node editor panels', () => {
  it('adds a node from the palette with the keyboard only', async () => {
    const h = panelsShell();
    await ready(h);
    const before = Object.keys(nodesOf(h)).length;
    act(() => {
      graphStoreFor(h.services).getState().openPalette([200, 400], null);
    });
    const dialog = await screen.findByRole('dialog', { name: 'Add node' });
    const search = within(dialog).getByRole('combobox', { name: 'Search nodes' });
    fireEvent.change(search, { target: { value: 'solid' } });
    await waitFor(() => {
      expect(within(dialog).getAllByRole('option').length).toBeGreaterThan(0);
    });
    fireEvent.keyDown(search, { key: 'Enter' });
    await waitFor(() => {
      expect(Object.keys(nodesOf(h)).length).toBe(before + 1);
    });
    expect(Object.values(nodesOf(h)).filter((n) => n.ty === 'lux.gen.solid@1').length).toBe(2);
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Add node' })).toBeNull();
    });
  });

  it('closes the palette on Escape without adding anything', async () => {
    const h = panelsShell();
    await ready(h);
    const before = Object.keys(nodesOf(h)).length;
    act(() => {
      graphStoreFor(h.services).getState().openPalette([0, 0], null);
    });
    const search = await screen.findByRole('combobox', { name: 'Search nodes' });
    fireEvent.keyDown(search, { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByRole('combobox', { name: 'Search nodes' })).toBeNull();
    });
    expect(Object.keys(nodesOf(h)).length).toBe(before);
  });

  it('lists the unconnected required input in the diagnostics gutter and clears it when wired', async () => {
    const h = panelsShell();
    await ready(h);
    const gutter = screen.getByRole('region', { name: 'Graph diagnostics' });
    const toggle = within(gutter).getByRole('button', { name: /Diagnostics/ });
    if (toggle.getAttribute('aria-expanded') !== 'true') fireEvent.click(toggle);
    await waitFor(() => {
      expect(
        within(gutter).getByText(/required input "in" of "Brightness" \(lux\.fx\.brightness@1\) is not connected/),
      ).toBeInTheDocument();
    });
    // Wire n4 (Solid) into n5 through the engine: the diagnostic refetch clears the entry.
    const sync = h.services.host.connection?.sync;
    if (sync === undefined) throw new Error('not connected');
    await act(async () => {
      await sync.submit({
        commands: [
          {
            kind: 'graph',
            args: {
              op: 'connect',
              graph: 'g2',
              edge: { id: 'e9', from: { node: 'n4', port: { Out: 'out' } }, to: { node: 'n5', port: { In: 'in' } } },
            },
          },
        ],
        label: 'Connect',
      });
    });
    await waitFor(
      () => {
        expect(
          within(gutter).queryByText(/required input "in" of "Brightness" \(lux\.fx\.brightness@1\) is not connected/),
        ).toBeNull();
      },
      { timeout: 3000 },
    );
  });

  it('opens the gutter by itself for errors and warnings, keeps it collapsed for notes only', async () => {
    const h = panelsShell();
    const diag = (severity: string, code: string) => ({
      diagnostic: { severity, code, message: `${code} message`, target: '/graphs/g2', related: [] },
      fixes: [],
    });
    let list = [diag('Info', 'I0001')];
    h.m1a.engine.overrides.set('graph.diagnostics', () => ({ diagnostics: list }));
    await ready(h);
    const gutter = screen.getByRole('region', { name: 'Graph diagnostics' });
    const toggle = within(gutter).getByRole('button', { name: /Diagnostics/ });
    await waitFor(() => {
      expect(within(gutter).getByLabelText('1 notes')).toBeInTheDocument();
    });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(within(gutter).queryByText(/I0001 message/)).toBeNull();
    // A warning arrives (any graph change refetches): the gutter opens itself.
    list = [diag('Info', 'I0001'), diag('Warning', 'W0002')];
    const sync = h.services.host.connection?.sync;
    if (sync === undefined) throw new Error('not connected');
    await act(async () => {
      await sync.submit({
        commands: [{ kind: 'graph', args: { op: 'set_bypass', graph: 'g2', node: 'n5', bypass: true } }],
        label: 'Bypass',
      });
    });
    await waitFor(
      () => {
        expect(toggle).toHaveAttribute('aria-expanded', 'true');
      },
      { timeout: 3000 },
    );
    expect(within(gutter).getByText(/W0002 message/)).toBeInTheDocument();
    // A click pins it closed even with warnings.
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
  });

  it('applies a quick fix as one command batch', async () => {
    const h = panelsShell();
    h.m1a.engine.overrides.set('graph.diagnostics', () => ({
      diagnostics: [
        {
          diagnostic: {
            severity: 'Warning',
            code: 'W0001',
            message: 'bypass me',
            target: '/graphs/g2/nodes/n5',
            related: [],
          },
          fixes: [
            {
              label: 'Bypass the node',
              commands: [{ kind: 'graph', args: { op: 'set_bypass', graph: 'g2', node: 'n5', bypass: true } }],
            },
          ],
        },
      ],
    }));
    await ready(h);
    const gutter = screen.getByRole('region', { name: 'Graph diagnostics' });
    const toggle = within(gutter).getByRole('button', { name: /Diagnostics/ });
    if (toggle.getAttribute('aria-expanded') !== 'true') fireEvent.click(toggle);
    fireEvent.click(await within(gutter).findByRole('button', { name: 'Bypass the node' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/graphs/g2/nodes/n5/bypass')).toBe(true);
    });
  });

  it('inspects the selected node and edits a param from the keyboard (one undo entry)', async () => {
    const h = panelsShell();
    await ready(h);
    act(() => {
      graphStoreFor(h.services)
        .getState()
        .select({ nodes: ['n3'] }, 'replace', 'n3');
    });
    const label = await screen.findByRole('textbox', { name: /label/i });
    expect(label).toBeInTheDocument();
    const knobs = screen.getAllByRole('slider');
    const knob = knobs[0];
    if (knob === undefined) throw new Error('no param knob');
    const undoBefore = h.m1a.undoLabels().length;
    fireEvent.keyDown(knob, { key: 'ArrowUp' });
    fireEvent.keyUp(knob, { key: 'ArrowUp' });
    await waitFor(() => {
      const params = h.m1a.engine.getAt('/graphs/g2/nodes/n3/params') as Record<string, unknown> | undefined;
      expect(Object.keys(params ?? {}).length).toBeGreaterThan(0);
    });
    await waitFor(() => {
      expect(h.m1a.undoLabels().length).toBe(undoBefore + 1);
    });
  });
});
