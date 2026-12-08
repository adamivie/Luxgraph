import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { defaultModel, readStage } from '@/model';

import { renderShell } from '../../../tests/unit/support/shellHarness';
import { projectPoint } from './CanvasView';
import { GizmoDrag } from './gizmo';
import { detectFormat, parsePoints, pointsCsv } from './ImportDialog';
import { formatRanges, parseRanges } from './PropInspector';
import { reorderIds } from './PropsList';
import { deleteCommands, selRefOf } from './StageMode';
import { stageStoreFor } from './stageContext';
import { applyStage, beginGesture, setTransforms } from './stageEdits';
import { initialDraw, stepDraw } from './tools';
import { wirePicture } from './WiringOverlay';

function stageDoc(services: ReturnType<typeof renderShell>['services']) {
  return readStage(services.store.getState().doc.view['stage']).doc;
}

describe('stage view helpers', () => {
  it('formats and parses hidden-node ranges (1-based, merged)', () => {
    expect(
      formatRanges([
        { start: 0, end: 10 },
        { start: 24, end: 25 },
      ]),
    ).toBe('1-10, 25');
    expect(parseRanges('25, 1-10, 5-12')).toEqual([
      { start: 0, end: 12 },
      { start: 24, end: 25 },
    ]);
    expect(parseRanges('')).toEqual([]);
    expect(parseRanges('0-3')).toBeNull();
    expect(parseRanges('a')).toBeNull();
  });

  it('reorders emitters before a target or to the end', () => {
    const order = [{ Prop: 'a' }, { Prop: 'b' }, { Prop: 'c' }];
    expect(reorderIds(order, ['c'], 'a')).toEqual([{ Prop: 'c' }, { Prop: 'a' }, { Prop: 'b' }]);
    expect(reorderIds(order, ['a'], null)).toEqual([{ Prop: 'b' }, { Prop: 'c' }, { Prop: 'a' }]);
  });

  it('maps stage items to shell selections and delete commands', () => {
    expect(selRefOf({ k: 'prop', id: 'p1' })).toEqual({ k: 'prop', id: 'p1' });
    expect(selRefOf({ k: 'pixel', index: 3 })).toBeNull();
    expect(
      deleteCommands([
        { k: 'prop', id: 'p1' },
        { k: 'canvas', id: 'c1' },
        { k: 'pixel', index: 0 },
      ]),
    ).toEqual([
      { op: 'remove_prop', prop: 'p1' },
      { op: 'remove_canvas', canvas: 'c1' },
    ]);
  });

  it('detects import formats and converts points to metres, Y up', () => {
    expect(detectFormat('roof.csv', '')).toBe('points');
    expect(detectFormat('arch.xmodel', '')).toBe('xlights_xmodel');
    expect(detectFormat('x', '[[0,0,0]]')).toBe('points');
    expect(parsePoints('x,y,z\n1,2,3\n4,5,6\n')).toEqual([
      [1, 2, 3],
      [4, 5, 6],
    ]);
    expect(parsePoints('[{"x":1,"y":2}]')).toEqual([[1, 2, 0]]);
    expect(parsePoints('1,2\nfoo,bar')).toBe('Line 2 is not numeric.');
    expect(pointsCsv([[100, 200, 300]], 'cm', 1, 'z_up')).toBe('x,y,z\n1,3,-2\n');
  });

  it('lays out the wiring picture in wire order inside the box', () => {
    const pos = Float32Array.from([0, 0, 0, 1, 0, 0, 2, 0, 0, NaN, NaN, NaN]);
    const pts = wirePicture(pos, 0, 4, 100, 50, 10);
    expect(pts.map((p) => p.placed)).toEqual([true, true, true, false]);
    expect(pts[0]?.x).toBeCloseTo(10);
    expect(pts[2]?.x).toBeCloseTo(90);
  });

  it('projects points into canvas spaces', () => {
    const basis = { origin: [0, 0, 0] as const, u: [2, 0, 0] as const, v: [0, 1, 0] as const };
    expect(projectPoint({ kind: 'planar', basis }, [1, 3, 9])).toEqual([0.5, 3]);
    const cyl = projectPoint({ kind: 'cylindrical', origin: [0, 0, 0], axis: [0, 1, 0], zero: [0, 0, 1] }, [0, 2, 1]);
    expect(cyl?.[0]).toBeCloseTo(0);
    expect(cyl?.[1]).toBeCloseTo(2);
  });

  it('places a prop with one click and draws a polyline', () => {
    const snap = { gridM: 0.5, on: true };
    let s = initialDraw('place');
    const r = stepDraw(s, { t: 'click', at: [1.2, 0.9, 0] }, snap);
    expect(r.create?.transform?.translation).toEqual([1, 1, 0]);
    s = initialDraw('polyline');
    s = stepDraw(s, { t: 'click', at: [0, 0, 0] }, snap).state;
    s = stepDraw(s, { t: 'click', at: [2, 0, 0] }, snap).state;
    const done = stepDraw(s, { t: 'enter' }, snap);
    expect(done.create?.model.type).toBe('Polyline');
  });

  it('sends one final update per drag and restores on cancel', async () => {
    const sent: { final: boolean; x: number }[] = [];
    let aborted = false;
    let t = 0;
    const start = [{ translation: [0, 0, 0] as const, rotation: [0, 0, 0, 1] as const, scale: [1, 1, 1] as const }];
    const sink = {
      predict: () => undefined,
      send: (_p: readonly string[], ts: readonly { translation: readonly number[] }[], final: boolean) => {
        sent.push({ final, x: ts[0]?.translation[0] ?? NaN });
        return Promise.resolve();
      },
      abort: () => {
        aborted = true;
        return Promise.resolve();
      },
    };
    const drag = new GizmoDrag({ mode: 'move', axis: 'x', props: ['p1'], start }, sink, () => t);
    t = 100;
    drag.move([1, 1, 1], false);
    t = 200;
    drag.move([2, 2, 2], false);
    await drag.end();
    expect(sent.at(-1)).toEqual({ final: true, x: 2 });
    expect(sent.filter((s) => s.final)).toHaveLength(1);
    const cancel = new GizmoDrag({ mode: 'move', axis: 'x', props: ['p1'], start }, sink, () => t);
    cancel.move([1, 0, 0], false);
    await cancel.cancel();
    expect(aborted).toBe(true);
  });
});

describe('Stage mode', () => {
  it('shows the props list, toolbar and viewport, and selection drives the inspector', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    expect(await screen.findByRole('heading', { name: 'Stage' })).toBeInTheDocument();
    expect(screen.getByRole('toolbar', { name: 'Stage tools' })).toBeInTheDocument();
    expect(screen.getByRole('application', { name: 'Stage viewport' })).toBeInTheDocument();
    const tree = screen.getByRole('tree', { name: 'Props by assembly' });
    const item = within(tree).getByRole('treeitem', { name: /Truss/ });
    fireEvent.click(item);
    expect(item).toHaveAttribute('aria-selected', 'true');
    expect(h.services.ui.getState().selection).toEqual({ k: 'prop', id: 'p1' });
    expect(await screen.findByLabelText('Prop name')).toHaveValue('Truss');
    // The B5 buffer preview of the selected prop (a 50-node line: one row).
    expect(await screen.findByTestId('buffer-size')).toHaveTextContent('50 × 1 · 50 px');
    expect(h.m1a.engine.allReceived('stage.buffer_map').map((m) => m.params)).toContainEqual({
      target: { prop: 'p1' },
    });
  });

  it('switches tools from the toolbar and the keyboard', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const move = await screen.findByRole('button', { name: 'Move' });
    fireEvent.click(move);
    expect(move).toHaveAttribute('aria-pressed', 'true');
    fireEvent.keyDown(window, { key: 'm' });
    expect(stageStoreFor(h.services).getState().tool).toBe('matrix');
  });

  it('renames a prop from the inspector as one undo entry', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    act(() => {
      h.services.ui.getState().select({ k: 'prop', id: 'p1' });
    });
    const name = await screen.findByLabelText('Prop name');
    fireEvent.change(name, { target: { value: 'Main truss' } });
    fireEvent.keyDown(name, { key: 'Enter' });
    await waitFor(() => {
      expect(stageDoc(h.services).props['p1']?.name).toBe('Main truss');
    });
    expect(h.m1a.undoLabels().at(-1)).toBe('Rename prop');
  });

  it('streams a numeric scrub as a gesture: one undo entry', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    act(() => {
      h.services.ui.getState().select({ k: 'prop', id: 'p1' });
    });
    const x = await screen.findByRole('spinbutton', { name: 'Position X' });
    const before = h.m1a.undoLabels().length;
    fireEvent.keyDown(x, { key: 'ArrowUp' });
    await waitFor(() => {
      expect(stageDoc(h.services).props['p1']?.transform.translation[0]).toBeCloseTo(0.01, 4);
    });
    await waitFor(() => {
      expect(h.m1a.undoLabels().length).toBe(before + 1);
    });
  });

  it('coalesces several grouped transforms into one undo entry', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const g = beginGesture(h.services);
    expect(g).not.toBeNull();
    const t = (x: number) => ({
      translation: [x, 0, 0] as const,
      rotation: [0, 0, 0, 1] as const,
      scale: [1, 1, 1] as const,
    });
    const before = h.m1a.undoLabels().length;
    await act(async () => {
      await setTransforms(h.services, ['p1'], [t(0.5)], 'Move', g?.group);
      await setTransforms(h.services, ['p1'], [t(1)], 'Move', g?.group);
      await setTransforms(h.services, ['p1'], [t(1.5)], 'Move', g?.group);
      await g?.end(true);
    });
    expect(h.m1a.undoLabels()).toHaveLength(before + 1);
    expect(stageDoc(h.services).props['p1']?.transform.translation[0]).toBe(1.5);
  });

  it('filters the props list', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    fireEvent.change(await screen.findByRole('searchbox', { name: 'Filter props' }), { target: { value: 'zzz' } });
    expect(screen.getByText('No props match the filter.')).toBeInTheDocument();
    expect(h.services.store.getState().conn.state.kind).toBe('live');
  });

  it('reports selection query errors inline and counts matches', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Select by query…' }));
    const q = screen.getByRole('combobox', { name: 'Selection query' });
    fireEvent.change(q, { target: { value: 'tag:roof &' } });
    expect(await screen.findByRole('alert')).toHaveTextContent('Column 11');
    fireEvent.change(q, { target: { value: 'prop:"Truss"' } });
    await waitFor(() => {
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });
    expect(screen.getByText('1 props')).toBeInTheDocument();
    fireEvent.keyDown(q, { key: 'Enter' });
    expect(stageStoreFor(h.services).getState().selection.items).toEqual([{ k: 'prop', id: 'p1' }]);
  });

  it('places a prop through the engine and deletes it with the keyboard', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const before = Object.keys(stageDoc(h.services).props).length;
    const st = stageStoreFor(h.services);
    const r = stepDraw(initialDraw('place'), { t: 'click', at: [1, 1, 0] }, { gridM: 0.05, on: true });
    expect(r.create).not.toBeNull();
    act(() => {
      st.getState().select([{ k: 'prop', id: 'p1' }], { k: 'prop', id: 'p1' }, 'replace');
    });
    fireEvent.keyDown(window, { key: 'Delete' });
    await waitFor(() => {
      expect(Object.keys(stageDoc(h.services).props)).toHaveLength(before - 1);
    });
    expect(h.m1a.undoLabels().at(-1)).toBe('Delete');
  });

  it('exports the points CSV from the toolbar (W10)', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const blobs: Blob[] = [];
    const names: string[] = [];
    const create = vi.spyOn(URL, 'createObjectURL').mockImplementation((b: Blob | MediaSource) => {
      if (b instanceof Blob) blobs.push(b);
      return 'blob:points';
    });
    const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      names.push(this.download);
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Export points CSV…' }));
    await waitFor(() => {
      expect(names).toHaveLength(1);
    });
    expect(names[0]).toMatch(/-points\.csv$/);
    const text = (await blobs[0]?.text()) ?? '';
    const lines = text.trim().split('\n');
    expect(lines[0]).toBe('name,node,x,y,z,strand,controller,port,universe,channel');
    expect(lines.length - 1).toBeGreaterThan(0);
    expect(h.m1a.engine.allReceived('stage.export_points')).toHaveLength(1);
    create.mockRestore();
    revoke.mockRestore();
    click.mockRestore();
  });

  it('brings up the wiring automatically for a selected matrix and says so on the toggle (W10)', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    await screen.findByRole('heading', { name: 'Stage' });
    const first = Object.values(stageDoc(h.services).props)[0];
    if (first === undefined) throw new Error('the demo has a prop');
    const store = stageStoreFor(h.services);
    act(() => {
      store.getState().select([{ k: 'prop', id: first.id }], { k: 'prop', id: first.id }, 'replace');
    });
    // A selected line: the wiring stays off.
    expect(screen.queryByTestId('wiring-auto')).not.toBeInTheDocument();
    // The selected prop becomes a matrix: the wiring comes up by itself.
    expect(
      await applyStage(h.services, [{ op: 'set_model', prop: first.id, model: defaultModel('Matrix') }], 'Matrix'),
    ).toBe(true);
    expect(await screen.findByTestId('wiring-auto')).toHaveTextContent('Auto');
    expect(screen.getByRole('button', { name: 'Show wiring' })).toHaveAttribute('aria-pressed', 'false');
  });
});
