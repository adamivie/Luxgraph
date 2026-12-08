import { test } from '@playwright/test';

import { startPerfStreamServer } from './fixtures/perfStreamServer';

test('dbg perf', async ({ page }) => {
  test.setTimeout(120_000);
  const engine = await startPerfStreamServer(1_000_000);
  const log: string[] = [];
  page.on('console', (m) => log.push(`${m.type()}: ${m.text()}`));
  page.on('pageerror', (e) => log.push(`pageerror: ${e.message}`));
  page.on('websocket', (ws) => {
    let bins = 0;
    ws.on('framereceived', (f) => {
      if (typeof f.payload === 'string') log.push(`<< ${f.payload.slice(0, 160)}`);
      else if (bins++ < 3) log.push(`<< bin ${String(f.payload.length)}`);
    });
    ws.on('framesent', (f) => log.push(`>> ${typeof f.payload === 'string' ? f.payload.slice(0, 160) : 'bin'}`));
    ws.on('close', () => log.push('WS CLOSE'));
  });
  await page.goto(`/__perf/stage?engine=${encodeURIComponent(engine.url)}&token=perf`);
  await page.waitForTimeout(15_000);
  log.push(`readout: ${(await page.getByTestId('perf-readout').textContent()) ?? ''} sent ${String(engine.framesSent())}`);
  console.log(log.join('\n'));
  await engine.close();
});
