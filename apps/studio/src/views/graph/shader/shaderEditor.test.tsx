import { EditorView } from '@codemirror/view';
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeAll, describe, expect, it } from 'vitest';

import { type Json, memoKey, shaderTemplates } from '@/model';
import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import { shaderType } from '../../../../tests/mock-engine/mockShader';
import { demoDocument } from '../../../../tests/unit/support/m1aEngine';
import { renderShell } from '../../../../tests/unit/support/shellHarness';
import { graphStoreFor } from '../graphContext';
import { LAST_GRAPH_PREF } from '../GraphMode';

const FIELD = shaderTemplates()[0]?.source ?? '';
const NODE = 'sh1';

beforeAll(() => {
  // jsdom has no layout: CodeMirror measures text through Range rects.
  const rect = (): DOMRect => new DOMRect(0, 0, 0, 0);
  const list = (): DOMRectList => {
    const l: DOMRect[] = [];
    return Object.assign(l, { item: (i: number) => l[i] ?? null });
  };
  Range.prototype.getBoundingClientRect = rect;
  Range.prototype.getClientRects = list;
  // jsdom does not scroll.
  Element.prototype.scrollIntoView = () => undefined;
});

function shaderShell(prefs = new Prefs(memoryPrefsBackend())) {
  prefs.set(LAST_GRAPH_PREF, 'g2');
  const graphs = demoGraphs() as Record<string, { nodes: Record<string, Json> }>;
  const g2 = graphs['g2'];
  if (g2 === undefined) throw new Error('no g2');
  g2.nodes[NODE] = {
    id: NODE,
    ty: shaderType(FIELD),
    label: 'Ramp',
    params: { source: FIELD },
    bypass: false,
    on_error: null,
    pos: [640, 260],
  };
  return renderShell({ path: '/content', prefs, engine: { doc: { ...demoDocument(), graphs } } });
}

async function openEditor(h: ReturnType<typeof shaderShell>): Promise<EditorView> {
  await h.connect();
  await screen.findByRole('application', { name: /Graph Wired/ });
  act(() => {
    graphStoreFor(h.services)
      .getState()
      .select({ nodes: [NODE] }, 'replace', NODE);
  });
  const content = await screen.findByRole('textbox', { name: 'WGSL source of Ramp' }, { timeout: 5000 });
  const view = EditorView.findFromDOM(content);
  if (view === null) throw new Error('no editor view');
  return view;
}

function type(view: EditorView, text: string): void {
  act(() => {
    view.dispatch({ changes: { from: view.state.doc.length, insert: text }, userEvent: 'input.type' });
  });
}

function replaceAll(view: EditorView, text: string): void {
  act(() => {
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text }, userEvent: 'input.type' });
  });
}

const source = (h: ReturnType<typeof shaderShell>): unknown =>
  h.m1a.engine.getAt(`/graphs/g2/nodes/${NODE}/params/source`);

describe('WGSL shader editor panel', () => {
  it('shows the source with its accessible name, flavour and running state; the raw source row is gone', async () => {
    const h = shaderShell();
    const view = await openEditor(h);
    expect(view.state.doc.toString()).toBe(FIELD);
    const panel = screen.getByTestId('shader-editor');
    expect(within(panel).getByText('Field')).toBeInTheDocument();
    expect(within(panel).getByTestId('shader-apply-state')).toHaveTextContent('Running');
    expect(screen.queryByLabelText(/WGSL with \/\/! directives/)).toBeNull();
    // Reflected params are ordinary inspector rows.
    expect((await screen.findAllByText('Gain')).length).toBeGreaterThan(0);
  });

  it('reflects as you type: an error squiggles, lists the problem and blocks Apply; fixing it auto-applies once', async () => {
    const h = shaderShell();
    const view = await openEditor(h);
    const undoBefore = h.m1a.undoLabels().length;
    type(view, '\nconst broken = undefined_value;\n');
    const count = await screen.findByText('1 error', {}, { timeout: 3000 });
    expect(count).toBeInTheDocument();
    await waitFor(() => {
      expect(view.dom.querySelector('.cm-lintRange-error')).not.toBeNull();
    });
    const apply = screen.getByRole('button', { name: 'Apply' });
    expect(apply).toHaveAttribute('aria-disabled', 'true');
    expect(apply.getAttribute('title')).toMatch(/Fix the errors first/);
    // Problems list reveals the span.
    fireEvent.click(screen.getByRole('button', { name: /Problems/ }));
    const option = await screen.findByRole('option', { name: /E0701/ });
    fireEvent.click(option);
    const sel = view.state.selection.main;
    expect(view.state.sliceDoc(sel.from, sel.to)).toBe('undefined_value');
    // Never sent while broken.
    expect(source(h)).toBe(FIELD);

    const fixed = `${FIELD}\nconst ok_value = 1.0;\n`;
    replaceAll(view, fixed);
    await waitFor(
      () => {
        expect(source(h)).toBe(fixed);
      },
      { timeout: 4000 },
    );
    expect(h.m1a.engine.getAt(`/graphs/g2/nodes/${NODE}/ty`)).toBe(shaderType(fixed));
    expect(h.m1a.undoLabels().slice(undoBefore)).toEqual(['Edit shader']);
    await screen.findByText('No problems');
  });

  it('applies on Ctrl+Enter with live apply off, and follows an engine undo when there is no draft', async () => {
    const h = shaderShell();
    const view = await openEditor(h);
    fireEvent.click(screen.getByRole('button', { name: 'Live' }));
    const next = FIELD.replace('0.25 range', '0.5 range');
    replaceAll(view, next);
    await screen.findByText('● Unapplied changes', {}, { timeout: 3000 });
    act(() => {
      fireEvent.keyDown(view.contentDOM, { key: 'Enter', ctrlKey: true });
    });
    await waitFor(
      () => {
        expect(source(h)).toBe(next);
      },
      { timeout: 3000 },
    );
    await screen.findByText('✓ Applied', {}, { timeout: 3000 });
    // Engine undo: the editor follows (no draft).
    await act(async () => {
      await h.services.host.connection?.client.request('undo', {});
    });
    await waitFor(
      () => {
        expect(view.state.doc.toString()).toBe(FIELD);
      },
      { timeout: 3000 },
    );
  });

  it('never shows the node as an unknown type between an apply and the node types refetch', async () => {
    const h = shaderShell();
    const view = await openEditor(h);
    fireEvent.click(screen.getByRole('button', { name: 'Live' }));
    let flashed = false;
    const observer = new MutationObserver(() => {
      if (document.body.textContent.includes('Unknown type')) flashed = true;
    });
    observer.observe(document.body, { subtree: true, childList: true, characterData: true });
    try {
      const next = FIELD.replace('0.25 range', '0.75 range');
      replaceAll(view, next);
      await screen.findByText('● Unapplied changes', {}, { timeout: 3000 });
      act(() => {
        fireEvent.keyDown(view.contentDOM, { key: 'Enter', ctrlKey: true });
      });
      await screen.findByText('✓ Applied', {}, { timeout: 3000 });
      expect(h.m1a.engine.getAt(`/graphs/g2/nodes/${NODE}/ty`)).toBe(shaderType(next));
      // Past the debounced `graph.node_types` refetch, then an engine undo back to the old type.
      await act(async () => {
        await new Promise((r) => setTimeout(r, 400));
        await h.services.host.connection?.client.request('undo', {});
      });
      await waitFor(() => {
        expect(view.state.doc.toString()).toBe(FIELD);
      });
      await act(async () => {
        await new Promise((r) => setTimeout(r, 400));
      });
    } finally {
      observer.disconnect();
    }
    expect(flashed).toBe(false);
  });

  it('keeps a draft when the source changes elsewhere and offers to load it', async () => {
    const h = shaderShell();
    const view = await openEditor(h);
    fireEvent.click(screen.getByRole('button', { name: 'Live' }));
    type(view, '\n// my draft\n');
    const other = `${FIELD}\n// from another client\n`;
    await act(async () => {
      await h.services.host.connection?.client.request('cmd.apply', {
        seq: 99,
        label: 'Edit shader',
        commands: [{ kind: 'graph', args: { op: 'set_shader_source', graph: 'g2', node: NODE, source: other } }],
      });
    });
    const load = await screen.findByRole('button', { name: 'Load the new source' });
    expect(view.state.doc.toString()).toContain('// my draft');
    fireEvent.click(load);
    await waitFor(() => {
      expect(view.state.doc.toString()).toBe(other);
    });
  });

  it('shows the build banner and enables a suspect shader', async () => {
    const h = shaderShell();
    await openEditor(h);
    act(() => {
      h.m1a.engine.setShaderState(NODE, 'suspect');
    });
    const banner = await screen.findByText(/Suspected of losing the GPU/, {}, { timeout: 3000 });
    expect(banner.closest('[role="status"]')).not.toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Enable' }));
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('shader.enable').length).toBe(1);
    });
    await waitFor(
      () => {
        expect(screen.queryByText(/Suspected of losing the GPU/)).toBeNull();
      },
      { timeout: 3000 },
    );
    act(() => {
      h.m1a.engine.setShaderState(NODE, 'rejected_last_good');
    });
    const rejected = await screen.findByText(/Last good version running/, {}, { timeout: 3000 });
    expect(rejected).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Show problem' }));
    expect(await screen.findByRole('option', { name: /GPU pipeline rejected shader/ })).toBeInTheDocument();
  });

  it('persists an unapplied draft per node and restores it', async () => {
    const prefs = new Prefs(memoryPrefsBackend());
    const h = shaderShell(prefs);
    const view = await openEditor(h);
    fireEvent.click(screen.getByRole('button', { name: 'Live' }));
    type(view, '\n// kept for later\n');
    const project = h.services.store.getState().status.engine?.project ?? 'default';
    await waitFor(
      () => {
        const memo = prefs.get(memoKey(project, 'g2', NODE), (v) => v as { draft?: string; autoApply?: boolean }, {});
        expect(memo.draft).toBe(`${FIELD}\n// kept for later\n`);
        expect(memo.autoApply).toBe(false);
      },
      { timeout: 3000 },
    );
  });

  it('creates a shader node from a palette template in one undo step and focuses its editor', async () => {
    const h = shaderShell();
    await h.connect();
    await screen.findByRole('application', { name: /Graph Wired/ });
    const undoBefore = h.m1a.undoLabels().length;
    act(() => {
      graphStoreFor(h.services).getState().openPalette([200, 400], null);
    });
    const dialog = await screen.findByRole('dialog', { name: 'Add node' });
    fireEvent.change(within(dialog).getByRole('combobox', { name: 'Search nodes' }), {
      target: { value: 'pixel shader' },
    });
    const option = await within(dialog).findByRole('option', { name: /Pixel shader/ }, { timeout: 3000 });
    fireEvent.click(option);
    await waitFor(
      () => {
        expect(h.m1a.undoLabels().slice(undoBefore)).toEqual(['Add Pixel shader']);
      },
      { timeout: 3000 },
    );
    const nodes = (h.m1a.engine.getAt('/graphs/g2/nodes') ?? {}) as Record<string, { ty?: string; params?: Json }>;
    const pixel = shaderTemplates().find((t) => t.flavour === 'pixel')?.source ?? '';
    const made = Object.values(nodes).filter((n) => n.ty === shaderType(pixel));
    expect(made).toHaveLength(1);
    const content = await screen.findByRole('textbox', { name: /^WGSL source of / }, { timeout: 5000 });
    await waitFor(() => {
      expect(content).toHaveFocus();
    });
  });
});
