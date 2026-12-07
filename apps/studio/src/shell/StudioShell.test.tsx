import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory, RouterProvider } from '@/router';
import { studioStore } from '@/state';

import { StudioShell } from './StudioShell';

describe('StudioShell', () => {
  it('shows the workspace mode tabs and switches mode through the store', () => {
    studioStore.getState().setMode('stage');
    render(
      <RouterProvider history={createMemoryHistory('/')}>
        <StudioShell />
      </RouterProvider>,
    );
    const tabs = screen.getAllByRole('tab');
    expect(tabs.map((t) => t.textContent)).toEqual(['Stage', 'Content', 'Perform', 'Arrange', 'Output', 'Show']);
    expect(screen.getByRole('tab', { name: 'Stage' })).toHaveAttribute('aria-selected', 'true');

    fireEvent.click(screen.getByRole('tab', { name: 'Output' }));
    expect(studioStore.getState().ui.mode).toBe('output');
    expect(screen.getByRole('tab', { name: 'Output' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tabpanel')).toHaveTextContent('Output');
    studioStore.getState().setMode('stage');
  });
});
