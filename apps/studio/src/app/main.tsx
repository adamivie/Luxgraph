import '@/design';

import { createRoot } from 'react-dom/client';

import { getFxMode, setFxMode, startAutoLowFx } from '@/design';
import { isRecord, takeLaunchCode } from '@/net';
import { createTauriDesktopHost, inDesktopShell } from '@/platform';
import { createBrowserHistory } from '@/router';
import { browserDeviceName, createEngineConnection, defaultEngineUrl } from '@/state';
import {
  type ConnectionFactory,
  createDesktopConnectionFactory,
  createDesktopSession,
  createShellServices,
  type DesktopSession,
  indexedDbPrefsBackend,
  localStoragePrefsJournal,
  parseString,
  PREF_KEYS,
  Prefs,
  validateEngineUrl,
} from '@/shell';

import { App } from './App';

/**
 * Web build served by the engine (07 §2.3): the engine answers
 * `GET /api/v1/health` with JSON on the page's own origin. A static server
 * (dev server, preview) answers with its HTML fallback instead (the probe accepts
 * any type so it gets that page rather than a 404), so the two are told apart
 * without a failing WebSocket attempt.
 */
async function sameOriginEngine(): Promise<boolean> {
  try {
    const res = await fetch('/api/v1/health', {
      headers: { Accept: 'application/json, */*;q=0.1' },
      cache: 'no-store',
    });
    if (!res.ok || !(res.headers.get('content-type') ?? '').includes('json')) return false;
    const body: unknown = await res.json();
    return isRecord(body);
  } catch {
    return false;
  }
}

/**
 * The single-use pairing code of a launch link (`lux-engine studio` prints
 * `http://127.0.0.1:7700/#pair=123456` when it cannot grant a local session).
 * It is removed from the address bar at once, so it does not stay in the
 * history or get bookmarked; the fragment never reaches any server.
 */
function takeLaunchCodeFromUrl(): string | null {
  const { code, rest } = takeLaunchCode(location.hash);
  if (location.hash !== rest) history.replaceState(history.state, '', `${location.pathname}${location.search}${rest}`);
  return code;
}

/** Device name a remote engine lists for this desktop install (`LuxGraph Studio on macOS`). */
function desktopDeviceName(): string {
  return browserDeviceName().replace(/^\S+/, 'LuxGraph Studio');
}

async function start(): Promise<void> {
  const container = document.getElementById('root');
  if (container === null) throw new Error('index.html is missing #root');
  // Desktop (Tauri, 07 §2.2): the shell runs the engine and hands over its endpoint.
  const desktop = inDesktopShell() ? createTauriDesktopHost() : null;
  const desktopSession: DesktopSession | null = desktop === null ? null : createDesktopSession(desktop);
  const launchCode = desktop === null ? takeLaunchCodeFromUrl() : null;
  const pageEngineUrl = defaultEngineUrl();

  const prefs = new Prefs(indexedDbPrefsBackend(), {
    journal: localStoragePrefsJournal(),
    onError: (err) => {
      console.warn('preferences unavailable; using defaults', err);
    },
  });
  await prefs.load();
  // Desktop: the default display name is "<computer> Studio" (`device_name`); kept in prefs
  // so it is there before the shell answers on the next launch.
  if (desktop !== null)
    void desktop.deviceName().then((name) => {
      if (name !== null && prefs.get(PREF_KEYS.computerName, parseString, '') !== name)
        prefs.set(PREF_KEYS.computerName, name);
    });

  // Pairing mode keeps one encrypted device token per engine host (07 §2.3). The engine that
  // served this page is also asked for a local session (no code on its own machine) and gets
  // the launch link's code.
  const webFactory: ConnectionFactory = ({ url }) =>
    createEngineConnection({
      url,
      authMode: 'pairing',
      autoAuth: {
        pageOrigin: location.origin,
        launchCode: url === pageEngineUrl ? launchCode : null,
        deviceName: browserDeviceName(),
      },
    });
  const services = createShellServices({
    prefs,
    defaultEngineUrl: pageEngineUrl,
    desktop,
    connectionFactory:
      desktop === null || desktopSession === null
        ? webFactory
        : createDesktopConnectionFactory({
            host: desktop,
            localUrl: desktopSession.localUrl,
            deviceName: desktopDeviceName(),
          }),
  });

  // Visual settings: the saved FX choice, else automatic low-FX on slow frames (07 §7.5).
  const fx = prefs.get(PREF_KEYS.fxMode, (v) => (v === 'low' || v === 'normal' ? v : undefined), undefined);
  if (fx !== undefined) setFxMode(fx);
  else
    startAutoLowFx(() => {
      services.toasts.push({
        severity: 'info',
        message: 'Switched to low effects to keep the interface smooth.',
        key: 'fx.auto',
        action: {
          label: 'Keep full effects',
          run: () => {
            setFxMode('normal');
            prefs.set(PREF_KEYS.fxMode, getFxMode());
          },
        },
      });
    });

  addEventListener('pagehide', () => {
    prefs.persistNow();
  });

  createRoot(container).render(<App history={createBrowserHistory(import.meta.env.BASE_URL)} services={services} />);

  // Desktop: connect to the shell's engine whenever it (re)attaches.
  if (desktopSession !== null) {
    desktopSession.start(services);
    return;
  }

  // A page served by an engine connects to that engine (`lux-engine studio`: one command, no
  // address to type). A page from a static server (dev server, preview) connects to the
  // remembered engine, else shows the connection screen.
  if (await sameOriginEngine()) {
    services.host.connect(pageEngineUrl);
    return;
  }
  const saved = prefs.get(PREF_KEYS.engineUrl, parseString, '');
  const savedUrl = saved === '' ? null : validateEngineUrl(saved);
  if (savedUrl !== null && 'url' in savedUrl) services.host.connect(savedUrl.url);
}

void start();
