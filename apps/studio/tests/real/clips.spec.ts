import { type Page } from '@playwright/test';

import { type EngineProcess, GPU_WANTED, type GpuMode } from './fixtures/engine';
import { type EngineProbe } from './fixtures/probe';
import { expect, openStudio, test, trackErrors } from './fixtures/test';

/**
 * Perform's clip grid, meters and live clip thumbnails against the real engine (M1c A2 W7/W8,
 * 07 §12, 05 §6.4): `examples/neon-garden` has a Projector track with two clips. A press
 * launches `clip.launch`, the engine's `live.state.session` reports it playing, the playing
 * tile draws the track's own output (a `tap: "track"` pixels stream), strip meters show real
 * levels, and the stop square stops it. Once on the CPU backend and once on the GPU backend
 * (lavapipe in CI, `LUX_REQUIRE_GPU=1`; elsewhere whichever backend the engine picks).
 */

const PROJECTOR = '01JNG000000000000000TR0002';

/** Sum of the RGB bytes of a canvas (the live thumbnail is a main-thread 2D canvas). */
async function canvasSum(page: Page, testId: string): Promise<number> {
  return page.getByTestId(testId).evaluate((el) => {
    if (!(el instanceof HTMLCanvasElement)) return -1;
    const ctx = el.getContext('2d');
    if (ctx === null) return -1;
    const data = ctx.getImageData(0, 0, el.width, el.height).data;
    let sum = 0;
    for (let i = 0; i < data.length; i += 4) sum += (data[i] ?? 0) + (data[i + 1] ?? 0) + (data[i + 2] ?? 0);
    return sum;
  });
}

function projectorEntry(session: readonly Record<string, unknown>[]): Record<string, unknown> | undefined {
  return session.find((t) => t['track'] === PROJECTOR);
}

async function clipSession(page: Page, engine: EngineProcess, probe: EngineProbe, gpu: GpuMode): Promise<void> {
  const errors = trackErrors(page);
  expect(probe.serverFeatures).toEqual(expect.arrayContaining(['clips.v1', 'meters.v1']));
  const backend = (await probe.status())['backend'];
  const kind = typeof backend === 'object' && backend !== null ? (backend as Record<string, unknown>)['kind'] : null;
  if (gpu === 'off') expect(kind).toBe('cpu');
  if (gpu === 'require') expect(kind).toBe('gpu');
  await probe.watchLive();
  await openStudio(page, engine, 'perform', 'Neon Garden');
  const perform = page.getByTestId('perform-mode');

  // Meters: the engine serves them; a playing strip reports a level.
  await expect(perform.getByText('not served')).toHaveCount(0);
  await expect
    .poll(
      async () => {
        const levels = await perform
          .locator('[data-level]')
          .evaluateAll((els) => els.map((e) => Number(e.getAttribute('data-level') ?? '0')));
        return Math.max(0, ...levels);
      },
      { message: 'a strip meter shows a level', timeout: 20_000 },
    )
    .toBeGreaterThan(0);

  await page.getByRole('radio', { name: 'Clips' }).click();
  const grid = page.getByRole('table', { name: 'Clip grid' });
  await expect(grid).toBeVisible();
  const strobe = grid.getByRole('button', { name: /Strobe bars/ });
  await expect(strobe).toBeVisible();
  await expect(strobe).not.toHaveAttribute('aria-disabled', 'true');

  // Launch on press: the engine plays slot 2 (index 1).
  await strobe.click();
  await expect
    .poll(() => projectorEntry(probe.session())?.['playing'], { message: 'live.state.session', timeout: 15_000 })
    .toBe(1);
  await expect(strobe).toHaveAttribute('data-state', 'playing');
  await expect(grid.getByRole('button', { name: 'Stop Projector' })).toBeEnabled();

  // The playing tile draws the Projector's own output (not black).
  const thumb = `clip-thumb-${PROJECTOR}`;
  await expect(page.getByTestId(thumb)).toBeAttached();
  await expect
    .poll(() => canvasSum(page, thumb), { message: 'the live thumbnail draws the track', timeout: 20_000 })
    .toBeGreaterThan(0);

  // Launch the other clip from the keyboard (arrow to it, Enter).
  await strobe.focus();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Enter');
  await expect.poll(() => projectorEntry(probe.session())?.['playing'], { timeout: 15_000 }).toBe(0);

  // The stop square stops the track on the engine.
  await grid.getByRole('button', { name: 'Stop Projector' }).click();
  await expect
    .poll(() => projectorEntry(probe.session())?.['playing'] ?? null, { message: 'stopped', timeout: 15_000 })
    .toBeNull();
  await expect(grid.locator('button[data-state="playing"]')).toHaveCount(0);
  expect(errors).toEqual([]);
}

for (const gpu of ['off', GPU_WANTED] as const) {
  test.describe(`${gpu === 'off' ? 'CPU' : 'GPU'} backend`, () => {
    test.use({ engineOptions: { example: 'neon-garden', gpu } });

    test('clips: a press launches on the engine, the tile shows the track live, meters move, stop stops it', async ({
      page,
      engine,
      probe,
    }) => {
      await clipSession(page, engine, probe, gpu);
    });
  });
}
