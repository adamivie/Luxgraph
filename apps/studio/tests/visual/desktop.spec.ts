import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Desktop shell goldens (07 §2.2, §7): the Studio bundle as the Tauri webview
 * runs it, with the Tauri IPC replaced by an in-page fake shell (the same
 * `__TAURI_INTERNALS__` contract `@tauri-apps/api` calls) whose engine is the
 * mock engine. Covers the engine start / failure screen, the status-bar
 * engine chip and its popover, and the quit-with-show-running dialog.
 *
 * Owner: desktop agent.
 */

/** Rust `StatusView` JSON (snake_case), as the shell sends it. */
type RustStatus = Record<string, unknown>;

interface FakeShell {
  status: RustStatus;
  readonly calls: { cmd: string; args: unknown }[];
  emit(event: string, payload: unknown): void;
  setStatus(s: RustStatus): void;
}

declare global {
  interface Window {
    __fakeShell?: FakeShell;
  }
}

/** Installed before the bundle runs (`page.addInitScript`). */
function installFakeTauri(init: { readonly status: RustStatus; readonly token: string; readonly log: string }): void {
  // Tauri rejects `invoke` with the command's serialized error value (not an `Error`).
  const reject = (value: unknown): Promise<never> =>
    Promise.resolve().then(() => {
      throw value;
    });
  const callbacks = new Map<number, (e: unknown) => void>();
  const listeners = new Map<string, Map<number, number>>();
  let nextId = 1;
  const g = window as unknown as Record<string, unknown>;
  const shell: FakeShell = {
    status: init.status,
    calls: [],
    emit(event, payload) {
      for (const [eventId, handler] of listeners.get(event) ?? new Map<number, number>())
        callbacks.get(handler)?.({ event, id: eventId, payload });
    },
    setStatus(s) {
      shell.status = s;
      shell.emit('sidecar://event', { event: null, status: s });
    },
  };
  window.__fakeShell = shell;
  g['isTauri'] = true;
  g['__TAURI_EVENT_PLUGIN_INTERNALS__'] = {
    unregisterListener(event: string, id: number) {
      listeners.get(event)?.delete(id);
    },
  };
  g['__TAURI_INTERNALS__'] = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { windowLabel: 'main', label: 'main' } },
    transformCallback(cb: (e: unknown) => void) {
      const id = nextId++;
      callbacks.set(id, cb);
      return id;
    },
    unregisterCallback(id: number) {
      callbacks.delete(id);
    },
    convertFileSrc: (p: string) => p,
    invoke(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
      shell.calls.push({ cmd, args });
      const s = shell.status;
      switch (cmd) {
        case 'plugin:event|listen': {
          const event = String(args['event']);
          const id = nextId++;
          const map = listeners.get(event) ?? new Map<number, number>();
          map.set(id, Number(args['handler']));
          listeners.set(event, map);
          return Promise.resolve(id);
        }
        case 'plugin:event|unlisten':
          return Promise.resolve(null);
        case 'engine_status':
          return Promise.resolve(s);
        case 'engine_endpoint':
          return s['state'] === 'attached'
            ? Promise.resolve({ url: s['url'], token: init.token, spawnedByUs: s['spawned_by_us'] })
            : reject(s);
        case 'engine_logs_tail':
          return Promise.resolve(init.log);
        case 'engine_restart':
        case 'engine_stop':
        case 'engine_connect_remote':
        case 'quit_decision':
        case 'menu_sync':
          return Promise.resolve(null);
        default:
          return reject(`command ${cmd} not allowed`);
      }
    },
  };
}

const ENGINE_LOG = [
  '2026-12-08T09:14:02Z  INFO lux_engine: LuxGraph engine 0.1.0 starting',
  '2026-12-08T09:14:02Z  INFO lux_engine::project: opened /shows/Demo Show (rev 41)',
  '2026-12-08T09:14:02Z  INFO lux_api::server: listening on 127.0.0.1:41873',
  '2026-12-08T09:14:03Z  WARN lux_render::gpu: no GPU adapter; rendering on the CPU',
].join('\n');

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer();
    await use(server);
    await server.close();
  },
});

function attached(url: string): RustStatus {
  return { state: 'attached', url, pid: 48213, spawned_by_us: true, project: '/shows/Demo Show', safe_mode: false };
}

async function open(page: Page, status: RustStatus, path = '/perform'): Promise<void> {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.addInitScript(installFakeTauri, { status, token: 'test-token', log: ENGINE_LOG });
  await page.goto(path);
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  expect(errors).toEqual([]);
}

const setStatus = (page: Page, s: RustStatus): Promise<void> =>
  page.evaluate((st) => {
    window.__fakeShell?.setStatus(st);
  }, s);

const axeViolations = async (page: Page, selector: string): Promise<string[]> => {
  const r = await new AxeBuilder({ page }).include(selector).analyze();
  return r.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(', ')}`);
};

test('desktop: engine starting, then the workspace on the shell’s engine', async ({ page, engine }) => {
  await open(page, { state: 'spawning', attempt: 0, safe_mode: false });
  const screen = page.getByTestId('desktop-engine-screen');
  await expect(screen.getByRole('heading', { name: 'Starting LuxGraph' })).toBeVisible();
  await expect(screen).toHaveScreenshot('desktop-starting.png');
  await setStatus(page, attached(engine.url));
  await expect(page.getByRole('group', { name: 'Mixer' })).toBeVisible();
  const chip = page.getByTestId('engine-sidecar-chip');
  await expect(chip).toHaveAttribute('data-sidecar-state', 'attached');
  await expect(chip).toHaveText(/Engine: running/);
  // The mock engine's port changes per run: mask the address.
  const bar = page.getByRole('contentinfo', { name: 'Status bar' });
  await expect(bar).toHaveScreenshot('desktop-statusbar.png', { mask: [bar.getByTitle('Engine endpoint')] });
});

test('desktop: engine chip popover with the engine log', async ({ page, engine }) => {
  await open(page, attached(engine.url));
  await expect(page.getByRole('group', { name: 'Mixer' })).toBeVisible();
  await page.getByTestId('engine-sidecar-chip').getByRole('button').click();
  const pop = page.getByRole('dialog', { name: 'Engine' });
  await pop.getByRole('button', { name: 'Show engine log' }).click();
  await expect(pop.getByLabel('Engine log')).toContainText('listening on 127.0.0.1:41873');
  await expect(pop).toHaveScreenshot('desktop-chip-popover.png', { mask: [pop.getByTestId('engine-address')] });
  expect(await axeViolations(page, '[role="dialog"]')).toEqual([]);
});

test('desktop: a failed engine explains itself', async ({ page }) => {
  await open(page, {
    state: 'failed',
    error: { kind: 'crash_loop', message: 'the engine crashed 3 times in 60 s' },
  });
  const screen = page.getByTestId('desktop-engine-screen');
  await expect(screen.getByRole('heading', { name: 'The engine is not running' })).toBeVisible();
  await screen.getByRole('button', { name: 'Show engine log' }).click();
  await expect(screen.getByLabel('Engine log')).toBeVisible();
  await expect(screen).toHaveScreenshot('desktop-failed.png');
  expect(await axeViolations(page, '[data-testid="desktop-engine-screen"]')).toEqual([]);
});

test('desktop: quitting with outputs armed asks, keep is the default', async ({ page, engine }) => {
  await open(page, attached(engine.url));
  await expect(page.getByRole('group', { name: 'Mixer' })).toBeVisible();
  engine.m1a.engine.setStatus({ armed: true });
  await page.waitForTimeout(200);
  await page.evaluate(() => {
    window.__fakeShell?.emit('app://quit-requested', { spawnedByUs: true });
  });
  const dialog = page.getByRole('dialog', { name: 'Quit LuxGraph Studio?' });
  await expect(dialog).toContainText('Outputs are armed.');
  await expect(dialog.getByRole('button', { name: 'Quit Studio, keep show running' })).toBeFocused();
  await expect(dialog).toHaveScreenshot('desktop-quit-dialog.png');
  expect(await axeViolations(page, '[role="dialog"]')).toEqual([]);
  await dialog.getByRole('button', { name: 'Quit Studio, keep show running' }).click();
  await expect
    .poll(() =>
      page.evaluate(() => window.__fakeShell?.calls.filter((c) => c.cmd === 'quit_decision').map((c) => c.args) ?? []),
    )
    .toEqual([{ choice: 'asking' }, { choice: 'keep_engine' }]);
});
