import { describe, expect, it } from 'vitest';

import { createGraphEditorStore, lodFor, MAX_ZOOM, MIN_ZOOM } from './graphEditorStore';

describe('graphEditorStore', () => {
  it('opens targets and resets per-level state when the level changes', () => {
    const s = createGraphEditorStore();
    s.getState().open({ root: 'G', chain: [] });
    s.getState().select({ nodes: ['A', 'B'] }, 'replace');
    s.getState().open({ root: 'G', chain: [] });
    expect(s.getState().selection.nodes.size).toBe(2);
    s.getState().enter('H');
    expect(s.getState().target).toEqual({ root: 'G', chain: ['H'] });
    expect(s.getState().selection.nodes.size).toBe(0);
    s.getState().enter('H2');
    s.getState().exitTo(1);
    expect(s.getState().target).toEqual({ root: 'G', chain: ['H'] });
    s.getState().exitTo(-4);
    expect(s.getState().target?.chain).toEqual([]);
  });

  it('selects with replace, add and toggle and keeps a primary', () => {
    const s = createGraphEditorStore();
    const { select } = s.getState();
    select({ nodes: ['A'] }, 'replace');
    expect(s.getState().selection.primary).toBe('A');
    select({ nodes: ['B'], edges: ['E'] }, 'add');
    expect([...s.getState().selection.nodes]).toEqual(['A', 'B']);
    expect(s.getState().selection.primary).toBe('B');
    select({ nodes: ['B'] }, 'toggle');
    expect(s.getState().selection.primary).toBe('A');
    expect(s.getState().selection.edges.has('E')).toBe(true);
    s.getState().clearSelection();
    expect(s.getState().selection.primary).toBeNull();
  });

  it('clamps zoom and ignores non-finite pans', () => {
    const s = createGraphEditorStore();
    s.getState().setViewport({ x: 1, y: 2, zoom: 100 }, 5);
    expect(s.getState().viewport).toEqual({ x: 1, y: 2, zoom: MAX_ZOOM });
    s.getState().setViewport({ x: 0, y: 0, zoom: 0 }, 6);
    expect(s.getState().viewport.zoom).toBe(MIN_ZOOM);
    s.getState().setViewport({ x: Number.NaN, y: 0, zoom: 1 }, 7);
    expect(s.getState().viewportSettledAt).toBe(6);
  });

  it('runs the palette and forgets old edits', () => {
    const s = createGraphEditorStore();
    s.getState().openPalette([10, 20], null);
    s.getState().setPaletteActive(3);
    s.getState().setPaletteQuery('blur');
    expect(s.getState().palette).toMatchObject({ open: true, at: [10, 20], query: 'blur', active: 0 });
    s.getState().closePalette();
    expect(s.getState().palette.open).toBe(false);
    s.getState().noteEdited(['A'], 0);
    s.getState().noteEdited(['B'], 6000);
    expect([...s.getState().recentlyEdited.keys()]).toEqual(['B']);
    s.getState().togglePinned('A');
    expect(s.getState().pinned.has('A')).toBe(true);
  });
});

describe('lodFor', () => {
  it('picks the LOD by zoom', () => {
    expect(lodFor(1, 'full')).toBe('full');
    expect(lodFor(0.4, 'full')).toBe('compact');
    expect(lodFor(0.1, 'full')).toBe('blocks');
    expect(lodFor(2, 'blocks')).toBe('full');
  });

  it('does not flap within ±5 % of a threshold', () => {
    expect(lodFor(0.54, 'full')).toBe('full');
    expect(lodFor(0.56, 'compact')).toBe('compact');
    expect(lodFor(0.58, 'compact')).toBe('full');
    expect(lodFor(0.29, 'compact')).toBe('compact');
    expect(lodFor(0.31, 'blocks')).toBe('blocks');
    expect(lodFor(0.32, 'blocks')).toBe('compact');
  });
});
