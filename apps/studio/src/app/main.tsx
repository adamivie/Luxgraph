import '@/design';

import { createRoot } from 'react-dom/client';

import { getFxMode, setFxMode, startAutoLowFx } from '@/design';
import { isRecord } from '@/net';
import { createBrowserHistory } from '@/router';
import { createEngineConnection, defaultEngineUrl } from '@/state';
import { createShellServices, indexedDbPrefsBackend, parseString, PREF_KEYS, Prefs, validateEngineUrl } from '@/shell';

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

async function start(): Promise<void> {
  const container = document.getElementById('root');
  if (container === null) throw new Error('index.html is missing #root');

  const prefs = new Prefs(indexedDbPrefsBackend(), {
    onError: (err) => {
      console.warn('preferences unavailable; using defaults', err);
    },
  });
  await prefs.load();

  const services = createShellServices({
    prefs,
    defaultEngineUrl: defaultEngineUrl(),
    // Pairing mode keeps one encrypted device token per engine host (07 §2.3).
    connectionFactory: ({ url }) => createEngineConnection({ url, authMode: 'pairing' }),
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
    void prefs.flush();
  });

  createRoot(container).render(<App history={createBrowserHistory(import.meta.env.BASE_URL)} services={services} />);

  // Connect to the remembered engine, or to the engine serving this page.
  const saved = prefs.get(PREF_KEYS.engineUrl, parseString, '');
  const savedUrl = saved === '' ? null : validateEngineUrl(saved);
  if (savedUrl !== null && 'url' in savedUrl) services.host.connect(savedUrl.url);
  else if (await sameOriginEngine()) services.host.connect(services.defaultEngineUrl);
}

void start();
