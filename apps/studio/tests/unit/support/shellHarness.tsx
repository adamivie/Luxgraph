/**
 * Renders the real shell against the M1a-emulating mock engine, in process:
 * net core + EngineClient + state layer + shell, with only the socket faked.
 */

import { act, render, type RenderResult, waitFor } from '@testing-library/react';
import { onTestFinished } from 'vitest';

import { createInProcessPort, memoryTokenStore } from '@/net';
import { createMemoryHistory, RouterProvider, type RouterHistory } from '@/router';
import { RouteOutlet } from '@/routes';
import { createShellServices, memoryPrefsBackend, Prefs, type ShellServices, ShellProvider } from '@/shell';
import { createEngineConnection, createStudioStore } from '@/state';

import { createM1aEngine, type M1aEngine, type M1aOptions } from './m1aEngine';

export const TEST_URL = 'ws://engine.test:7700/ws';

export interface ShellHarness {
  readonly m1a: M1aEngine;
  readonly services: ShellServices;
  readonly history: RouterHistory;
  readonly view: RenderResult;
  /** Connects with the test token and waits until the session is live with a document. */
  readonly connect: () => Promise<void>;
}

export function renderShell(
  opts: { readonly path?: string; readonly engine?: M1aOptions; readonly prefs?: Prefs } = {},
): ShellHarness {
  const m1a = createM1aEngine(opts.engine);
  const store = createStudioStore();
  const services = createShellServices({
    store,
    platform: 'other',
    prefs: opts.prefs ?? new Prefs(memoryPrefsBackend()),
    defaultEngineUrl: TEST_URL,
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
  // Tear the connection down inside the test's own environment. Otherwise its reconnect
  // loop outlives the test, and a queued socket callback (e.g. `new CloseEvent`) can run
  // after jsdom is gone and fail the whole run with an unhandled error.
  onTestFinished(async () => {
    services.host.dispose();
    await new Promise<void>((resolve) => {
      setTimeout(resolve, 0);
    });
  });
  const history = createMemoryHistory(opts.path ?? '/perform');
  const view = render(
    <RouterProvider history={history}>
      <ShellProvider services={services}>
        <RouteOutlet />
      </ShellProvider>
    </RouterProvider>,
  );
  const connect = async (): Promise<void> => {
    act(() => {
      services.host.connect(TEST_URL);
    });
    await waitFor(() => {
      const s = store.getState();
      if (s.conn.state.kind !== 'live' || s.doc.rev === null || s.status.engine === null)
        throw new Error('not live yet');
    });
  };
  return { m1a, services, history, view, connect };
}
