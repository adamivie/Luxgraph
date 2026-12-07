import { type ChildProcess, spawn } from 'node:child_process';
import { createServer } from 'node:net';
import { join } from 'node:path';

import { REPO } from './fixtures/engine';
import { expect, masterFader, openStudio, projectButton, test, trackErrors } from './fixtures/test';

/**
 * Dev mode (README "Develop against the engine"): `pnpm dev` with
 * `LUX_ENGINE_URL` pointing at a running engine. The Vite dev server proxies
 * `/ws` and `/api` (vite.config.ts), so the page finds the engine on its own
 * origin and connects by itself, exactly as when the engine serves the build.
 */

const STUDIO = join(REPO, 'apps/studio');

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      const port = typeof addr === 'object' && addr !== null ? addr.port : 0;
      srv.close(() => {
        resolve(port);
      });
    });
  });
}

async function startDevServer(engineUrl: string): Promise<{ url: string; proc: ChildProcess; log: () => string }> {
  const port = await freePort();
  const proc = spawn(
    join(STUDIO, 'node_modules/.bin/vite'),
    ['--host', '127.0.0.1', '--port', String(port), '--strictPort'],
    { cwd: STUDIO, env: { ...process.env, LUX_ENGINE_URL: engineUrl }, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let out = '';
  const onData = (chunk: Buffer): void => {
    out += chunk.toString('utf8');
  };
  proc.stdout.on('data', onData);
  proc.stderr.on('data', onData);
  const url = `http://127.0.0.1:${String(port)}/`;
  const deadline = Date.now() + 60_000;
  for (;;) {
    if (proc.exitCode !== null) throw new Error(`vite exited (${String(proc.exitCode)}):\n${out}`);
    try {
      if ((await fetch(url)).ok) break;
    } catch {
      // Not listening yet.
    }
    if (Date.now() > deadline) throw new Error(`vite did not start:\n${out}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  return { url, proc, log: () => out };
}

test('dev mode: the Vite dev server proxies to the running engine and the page connects by itself', async ({
  page,
  engine,
  probe,
}) => {
  test.setTimeout(120_000);
  const errors = trackErrors(page);
  const dev = await startDevServer(`http://127.0.0.1:${String(engine.port)}`);
  try {
    // The health probe is answered by the engine through the proxy.
    const health = await fetch(`${dev.url}api/v1/health`);
    expect(health.headers.get('content-type') ?? '').toContain('json');

    await openStudio(page, { url: dev.url }, 'perform');
    expect(await page.evaluate(() => globalThis.crossOriginIsolated)).toBe(true);
    await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
    const master = masterFader(page);
    await master.focus();
    await master.press('Home');
    await expect.poll(() => probe.docGet('/mixer/master/intensity')).toBe(0);
    await expect.poll(() => probe.brightness).toBe(0);
    expect(errors).toEqual([]);
  } catch (err) {
    throw new Error(`${err instanceof Error ? err.message : String(err)}\n--- vite ---\n${dev.log()}`, { cause: err });
  } finally {
    dev.proc.kill('SIGTERM');
  }
});
