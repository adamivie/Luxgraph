import { act, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { createStudioStore, useStudio } from './store';
import { isWorkspaceMode, WORKSPACE_MODES } from './ui';

describe('studio store: ui slice', () => {
  it('starts in Stage mode and switches modes', () => {
    const store = createStudioStore();
    expect(store.getState().ui.mode).toBe('stage');
    store.getState().setMode('perform');
    expect(store.getState().ui.mode).toBe('perform');
  });

  it('does not notify when the mode is unchanged', () => {
    const store = createStudioStore();
    const listener = vi.fn();
    store.subscribe(listener);
    store.getState().setMode('stage');
    expect(listener).not.toHaveBeenCalled();
  });

  it('stores are independent', () => {
    const a = createStudioStore();
    const b = createStudioStore();
    a.getState().setMode('output');
    expect(b.getState().ui.mode).toBe('stage');
  });

  it('useStudio re-renders on selected changes', () => {
    const store = createStudioStore();
    function Mode() {
      return <output>{useStudio((s) => s.ui.mode, store)}</output>;
    }
    render(<Mode />);
    expect(screen.getByRole('status')).toHaveTextContent('stage');
    act(() => {
      store.getState().setMode('arrange');
    });
    expect(screen.getByRole('status')).toHaveTextContent('arrange');
  });
});

describe('workspace modes', () => {
  it('lists the six modes of 07 §6.2 in tab order', () => {
    expect(WORKSPACE_MODES).toEqual(['stage', 'content', 'perform', 'arrange', 'output', 'show']);
  });
  it('guards unknown values', () => {
    expect(isWorkspaceMode('perform')).toBe(true);
    expect(isWorkspaceMode('timeline')).toBe(false);
    expect(isWorkspaceMode(3)).toBe(false);
  });
});
