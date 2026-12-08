/**
 * The real shell as the desktop build wires it (`src/app/main.tsx`): a fake
 * `DesktopHost`, the desktop connection factory and the desktop session,
 * against the in-process mock engine.
 *
 * Owner: desktop agent.
 */

import { render, type RenderResult } from '@testing-library/react';
import { onTestFinished } from 'vitest';

import { createInProcessPort } from '@/net';
import { createMemoryHistory, RouterProvider, type RouterHistory } from '@/router';
import { RouteOutlet } from '@/routes';
import {
  createDesktopConnectionFactory,
  createDesktopSession,
  createShellServices,
  memoryPrefsBackend,
  Prefs,
  type ShellServices,
  ShellProvider,
  type SidecarStatus,
} from '@/shell';
import { createStudioStore } from '@/state';

import { createFakeDesktopHost, type FakeDesktopHost } from './fakeDesktopHost';
import { createM1aEngine, type M1aEngine } from './m1aEngine';

export const DESKTOP_URL = 'ws://127.0.0.1:7700/ws';

export interface DesktopHarness {
  readonly m1a: M1aEngine;
  readonly host: FakeDesktopHost;
  readonly services: ShellServices;
  readonly history: RouterHistory;
  readonly view: RenderResult;
}

export function renderDesktopShell(
  opts: { readonly status?: SidecarStatus; readonly path?: string; readonly smoke?: boolean } = {},
): DesktopHarness {
  const m1a = createM1aEngine();
  const store = createStudioStore();
  const host = createFakeDesktopHost(opts.status, opts.smoke ?? false);
  const session = createDesktopSession(host);
  const services = createShellServices({
    store,
    platform: 'other',
    prefs: new Prefs(memoryPrefsBackend()),
    defaultEngineUrl: DESKTOP_URL,
    desktop: host,
    connectionFactory: createDesktopConnectionFactory({
      host,
      localUrl: session.localUrl,
      deviceName: 'LuxGraph Studio on Linux',
      extra: { store, spawnNet: () => createInProcessPort(m1a.engine.socketFactory), spawnDecoder: null },
    }),
  });
  const stop = session.start(services);
  onTestFinished(async () => {
    stop();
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
  return { m1a, host, services, history, view };
}
