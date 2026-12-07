import { act, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory, RouterProvider } from '@/router';
import { createStudioStore } from '@/state';

import {
  type InspectorProps,
  inspectorFor,
  NO_CONTRIBUTIONS,
  type ShellContributions,
  ShellContributionsProvider,
} from './contributions';
import { memoryPrefsBackend, Prefs } from './prefs/prefs';
import { createShellServices, ShellProvider } from './services';
import { StudioShell } from './StudioShell';

function StageView() {
  return <h2>Contributed stage editor</h2>;
}

function PropInspector({ selection }: InspectorProps) {
  return <p>Prop inspector for {selection.id}</p>;
}

const CONTRIBUTIONS: ShellContributions = {
  modes: { stage: StageView },
  inspectors: [{ kinds: ['prop', 'group'], component: PropInspector }],
};

function renderWith(contributions: ShellContributions, path: string) {
  const services = createShellServices({
    store: createStudioStore(),
    platform: 'other',
    prefs: new Prefs(memoryPrefsBackend()),
    defaultEngineUrl: 'ws://engine.test:7700/ws',
    connectionFactory: () => {
      throw new Error('this test never connects');
    },
  });
  render(
    <RouterProvider history={createMemoryHistory(path)}>
      <ShellProvider services={services}>
        <ShellContributionsProvider value={contributions}>
          <StudioShell />
        </ShellContributionsProvider>
      </ShellProvider>
    </RouterProvider>,
  );
  return services;
}

describe('shell contributions', () => {
  it('finds the first inspector that lists a kind', () => {
    expect(inspectorFor(CONTRIBUTIONS, 'prop')).toBe(PropInspector);
    expect(inspectorFor(CONTRIBUTIONS, 'group')).toBe(PropInspector);
    expect(inspectorFor(CONTRIBUTIONS, 'track')).toBeUndefined();
    expect(inspectorFor(NO_CONTRIBUTIONS, 'prop')).toBeUndefined();
  });

  it('renders a contributed mode view instead of the built-in one', () => {
    renderWith(CONTRIBUTIONS, '/stage');
    expect(screen.getByRole('heading', { name: 'Contributed stage editor' })).toBeInTheDocument();
  });

  it('keeps the built-in view for modes without a contribution', () => {
    renderWith(NO_CONTRIBUTIONS, '/stage');
    expect(screen.queryByRole('heading', { name: 'Contributed stage editor' })).not.toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Stage' })).toBeInTheDocument();
  });

  it('renders a contributed inspector for its selection kinds and a hint for unknown kinds', () => {
    const services = renderWith(CONTRIBUTIONS, '/stage');
    act(() => {
      services.ui.getState().select({ k: 'prop', id: 'p1' });
    });
    expect(screen.getByText('Prop inspector for p1')).toBeInTheDocument();
    act(() => {
      services.ui.getState().select({ k: 'canvas', id: 'c1' });
    });
    expect(screen.getByText('No inspector is available for this selection yet.')).toBeInTheDocument();
  });
});
