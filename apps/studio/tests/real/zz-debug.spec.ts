import { type Page } from '@playwright/test';
import { WsProxy } from './fixtures/wsProxy';
import { expect, expectLive, openStudio, test } from './fixtures/test';

async function drag(page: Page, name: string, fraction: number): Promise<void> {
  const fader = page.getByRole('slider', { name });
  const box = await fader.boundingBox();
  if (box === null) throw new Error('no box');
  const x = box.x + box.width / 2;
  const y0 = box.y + 6;
  await page.mouse.move(x, y0);
  await page.mouse.down();
  for (let i = 1; i <= 10; i++) await page.mouse.move(x, y0 + (box.height * fraction * i) / 10);
}

test('debug preempt', async ({ page, engine, probe, browser }) => {
  const a = await WsProxy.start(engine);
  const b = await WsProxy.start(engine);
  a.tap = (d, t) => { if (!t.includes('"values"') && !t.includes('meters') && !t.includes('engine.status') && !t.includes('live.state') && !t.includes('sys.ping')) console.log('A', d, t.slice(0, 300)); };
  b.tap = (d, t) => { if (!t.includes('"values"') && !t.includes('meters') && !t.includes('engine.status') && !t.includes('live.state') && !t.includes('sys.ping')) console.log('B', d, t.slice(0, 300)); };
  await openStudio(page, a, 'perform');
  const pairing = (await probe.call('auth.pairing.start', { role: 'editor', name: 'FOH editor' })) as { code: string };
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
  const editor = await ctx.newPage();
  await editor.goto(`${b.url}perform#pair=${pairing.code}`);
  await expectLive(editor);
  console.log('---- drags');
  await drag(page, 'Master intensity', 0.2);
  await drag(editor, 'Master intensity', 0.6);
  await editor.waitForTimeout(1500);
  await expect(page.getByText('Held by')).toBeVisible();
});
