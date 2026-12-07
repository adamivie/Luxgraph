import { describe, expect, it } from 'vitest';

import {
  AREA_LIMITS,
  activatePanel,
  defaultLayout,
  findPanel,
  movePanel,
  resetModeLayout,
  resizeArea,
  sanitizeLayout,
  setAreaOpen,
  showPanel,
  toggleSidePanels,
} from './layoutModel';

describe('layout model', () => {
  it('has per-mode defaults with no docks in Show mode', () => {
    const l = defaultLayout();
    expect(l.modes.perform.left.panels).toEqual(['browser']);
    expect(l.modes.perform.bottom.open).toBe(false);
    expect(l.modes.stage.bottom).toMatchObject({ panels: ['diagnostics', 'history'], open: true });
    expect(l.modes.show.left.panels).toEqual([]);
  });

  it('clamps resizes and returns the same object when nothing changes', () => {
    const l = defaultLayout();
    const wider = resizeArea(l, 'stage', 'left', 9999);
    expect(wider.modes.stage.left.size).toBe(AREA_LIMITS.left.max);
    expect(wider.modes.content).toBe(l.modes.content);
    expect(resizeArea(wider, 'stage', 'left', 9999)).toBe(wider);
    expect(resizeArea(l, 'stage', 'bottom', 1).modes.stage.bottom.size).toBe(AREA_LIMITS.bottom.min);
  });

  it('moves panels between areas and keeps the source consistent', () => {
    const l = defaultLayout();
    const moved = movePanel(l, 'stage', 'history', 'right');
    expect(moved.modes.stage.right).toMatchObject({ panels: ['inspector', 'history'], active: 'history', open: true });
    expect(moved.modes.stage.bottom).toMatchObject({ panels: ['diagnostics'], active: 'diagnostics' });
    const emptied = movePanel(moved, 'stage', 'diagnostics', 'left');
    expect(emptied.modes.stage.bottom).toMatchObject({ panels: [], active: null, open: false });
    expect(findPanel(emptied.modes.stage, 'diagnostics')).toBe('left');
  });

  it('activates and shows panels (docking missing ones in their preferred area)', () => {
    const l = setAreaOpen(defaultLayout(), 'perform', 'bottom', false);
    const shown = activatePanel(l, 'perform', 'diagnostics');
    expect(shown.modes.perform.bottom).toMatchObject({ active: 'diagnostics', open: true });
    const noHistory = movePanel(defaultLayout(), 'output', 'history', 'left');
    expect(showPanel(noHistory, 'output', 'history', 'bottom').modes.output.left.active).toBe('history');
    expect(showPanel(defaultLayout(), 'show', 'history', 'bottom')).toEqual(defaultLayout());
  });

  it('toggles both side areas for the focus view and resets a mode', () => {
    const l = defaultLayout();
    const focus = toggleSidePanels(l, 'stage');
    expect(focus.modes.stage.left.open).toBe(false);
    expect(focus.modes.stage.right.open).toBe(false);
    const back = toggleSidePanels(focus, 'stage');
    expect(back.modes.stage.left.open).toBe(true);
    expect(resetModeLayout(resizeArea(l, 'stage', 'left', 400), 'stage').modes.stage.left.size).toBe(
      AREA_LIMITS.left.initial,
    );
  });

  it('round-trips through JSON and sanitizes untrusted stored layouts', () => {
    const l = movePanel(resizeArea(defaultLayout(), 'perform', 'right', 400), 'perform', 'history', 'left');
    expect(sanitizeLayout(JSON.parse(JSON.stringify(l)))).toEqual(l);
    expect(sanitizeLayout(null)).toEqual(defaultLayout());
    expect(sanitizeLayout({ version: 2, modes: {} })).toEqual(defaultLayout());
    const broken = sanitizeLayout({
      version: 1,
      modes: {
        stage: {
          left: { panels: ['browser', 'browser', 'bogus'], active: 'bogus', size: 1e9, open: true },
          right: { panels: ['browser', 'inspector'], active: 'inspector', size: 'wide', open: true },
          bottom: 'nope',
        },
      },
    });
    expect(broken.modes.stage.left).toEqual({
      panels: ['browser'],
      active: 'browser',
      size: AREA_LIMITS.left.max,
      open: true,
    });
    expect(broken.modes.stage.right).toEqual({
      panels: ['inspector'],
      active: 'inspector',
      size: AREA_LIMITS.right.initial,
      open: true,
    });
    expect(broken.modes.stage.bottom.panels).toEqual([]);
    expect(broken.modes.perform).toEqual(defaultLayout().modes.perform);
  });
});
