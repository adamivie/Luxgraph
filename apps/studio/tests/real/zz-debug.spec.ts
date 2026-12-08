import { openStudio, test } from './fixtures/test';
test('debug', async ({ page, engine, probe }) => {
  page.on('websocket', (ws) => {
    ws.on('framesent', (f) => { if (typeof f.payload === 'string' && /telemetry|stream.open/.test(f.payload)) console.log('SENT', f.payload.slice(0, 400)); });
    ws.on('framereceived', (f) => { if (typeof f.payload === 'string' && /telemetry|stream_id|error/.test(f.payload)) console.log('RECV', f.payload.slice(0, 600)); });
  });
  console.log('LAYOUT', JSON.stringify(await probe.call('telemetry.layout', {})).slice(0, 1500));
  await openStudio(page, engine);
  await page.keyboard.press('Control+3');
  await page.getByRole('region', { name: 'Tracks' }).getByRole('button', { name: /^Rainbow chase/ }).click();
  await page.keyboard.press('Control+2');
  await page.getByRole('application', { name: 'Graph Rainbow chase' }).focus();
  await page.keyboard.press('p');
  await page.waitForTimeout(4000);
  console.log('STORE', await page.evaluate(() => document.querySelectorAll('[data-perf-badge]').length));
});
