import { act, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createInProcessPort, memoryTokenStore } from '@/net';
import { createMemoryHistory, RouterProvider } from '@/router';
import { createEngineConnection, createStudioStore } from '@/state';

import { createM1aEngine } from '../../tests/unit/support/m1aEngine';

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

const URL = 'ws://engine.test:7700/ws';

/** Renders the shell with `contributions` and connects it to the mock engine (mode views show once live). */
async function renderWith(contributions: ShellContributions, path: string) {
  const m1a = createM1aEngine();
  const store = createStudioStore();
  const services = createShellServices({
    store,
    platform: 'other',
    prefs: new Prefs(memoryPrefsBackend()),
    defaultEngineUrl: URL,
    connectionFactory: ({ url }) =>
      createEngineConnection({
        url,
        authMode: 'token',
        tokens: memoryTokenStore('test-token'),
        store,
        spawnNet: () => createInProcessPort(m1a.engine.socketFactory),
        spawnDecoder: null,
      }),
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
  act(() => {
    services.host.connect(URL);
  });
  await waitFor(() => {
    const st = store.getState();
    if (st.conn.state.kind !== 'live' || st.doc.rev === null) throw new Error('not live yet');
  });
  return services;
}

describe('shell contributions', () => {
  it('finds the first inspector that lists a kind', () => {
    expect(inspectorFor(CONTRIBUTIONS, 'prop')).toBe(PropInspector);
    expect(inspectorFor(CONTRIBUTIONS, 'group')).toBe(PropInspector);
    expect(inspectorFor(CONTRIBUTIONS, 'track')).toBeUndefined();
    expect(inspectorFor(NO_CONTRIBUTIONS, 'prop')).toBeUndefined();
  });

  it('renders a contributed mode view instead of the built-in one', async () => {
    await renderWith(CONTRIBUTIONS, '/stage');
    expect(await screen.findByRole('heading', { name: 'Contributed stage editor' })).toBeInTheDocument();
  });

  it('keeps the built-in view for modes without a contribution', async () => {
    await renderWith(NO_CONTRIBUTIONS, '/stage');
    expect(await screen.findByRole('heading', { name: 'Stage' })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { name: 'Contributed stage editor' })).not.toBeInTheDocument();
  });

  it('renders a contributed inspector for its selection kinds and a hint for unknown kinds', async () => {
    const services = await renderWith(CONTRIBUTIONS, '/stage');
    act(() => {
      services.ui.getState().select({ k: 'prop', id: 'p1' });
    });
    expect(await screen.findByText('Prop inspector for p1')).toBeInTheDocument();
    act(() => {
      services.ui.getState().select({ k: 'canvas', id: 'c1' });
    });
    expect(screen.getByText('No inspector is available for this selection yet.')).toBeInTheDocument();
  });
});
