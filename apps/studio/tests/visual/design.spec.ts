import AxeBuilder from '@axe-core/playwright';
import { expect, type Locator, type Page, test } from '@playwright/test';

/**
 * Expected values from `src/design/tokens.ts` / `glyphs.ts` (the e2e project
 * cannot import app sources; the unit tests pin these to the token file).
 */
const BLUR = { panel: 18, popover: 28 };
const SLOW_MS = 200;
const EASINGS: Record<string, string> = {
  standard: 'cubic-bezier(0.2, 0.8, 0.2, 1)',
  enter: 'cubic-bezier(0.0, 0.0, 0.2, 1)',
  exit: 'cubic-bezier(0.4, 0.0, 1, 1)',
  press: 'cubic-bezier(0.3, 0.0, 0.2, 1)',
  release: 'cubic-bezier(0.34, 1.30, 0.64, 1)',
};
const STATE_GLYPHS: Record<string, string> = {
  ok: '✓',
  warn: '▲',
  error: '✕',
  info: 'ℹ',
  live: '●',
  armed: '◉',
  queued: '◷',
  recording: '⏺',
  ghost: '◌',
};

/**
 * Visual goldens for the design system (07 §7.11) against the living `/design`
 * page. `?frozen` stops the synthetic waveform, so every glow, meter and pad is
 * driven by fixed values. Reduced motion is emulated by the project config;
 * VD-8 opts out where it measures motion.
 */

async function openDesign(page: Page): Promise<void> {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto('/design?frozen');
  await expect(page.getByRole('heading', { level: 1, name: 'Design system' })).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // Let canvases (meters, viewport copy) and glow drivers draw their first frames.
  await page.waitForTimeout(300);
  expect(errors).toEqual([]);
}

/** The numbers in a CSS function (`cubic-bezier(0.0, 0, 0.2, 1)` → [0, 0, 0.2, 1]). */
const numbers = (css: string): number[] => (css.match(/-?\d*\.?\d+/g) ?? []).map(Number);

/** Counts style/attribute writes under `root` during `ms` (glow drivers write only on change). */
/** Attribute writes under `root` and animation frames, both counted over the same `ms` window. */
async function writesPerFrame(root: Locator, ms: number): Promise<{ writes: number; frames: number }> {
  return root.evaluate(
    (el, wait) =>
      new Promise<{ writes: number; frames: number }>((resolve) => {
        let writes = 0;
        let frames = 0;
        let raf = 0;
        const tick = (): void => {
          frames += 1;
          raf = requestAnimationFrame(tick);
        };
        raf = requestAnimationFrame(tick);
        const obs = new MutationObserver((records) => {
          writes += records.length;
        });
        obs.observe(el, { attributes: true, subtree: true });
        setTimeout(() => {
          obs.disconnect();
          cancelAnimationFrame(raf);
          resolve({ writes, frames });
        }, wait);
      }),
    ms,
  );
}

async function mutationsDuring(root: Locator, ms: number): Promise<number> {
  return root.evaluate(
    (el, wait) =>
      new Promise<number>((resolve) => {
        let n = 0;
        const obs = new MutationObserver((records) => {
          n += records.length;
        });
        obs.observe(el, { attributes: true, subtree: true });
        setTimeout(() => {
          obs.disconnect();
          resolve(n);
        }, wait);
      }),
    ms,
  );
}

test.describe('design system goldens', () => {
  test.beforeEach(async ({ page }) => {
    await openDesign(page);
  });

  test('VD-1 colour tokens: every swatch shows and paints its tokens.ts value', async ({ page }) => {
    const items = page.locator('#ds-tokens li[data-token]');
    const n = await items.count();
    expect(n).toBeGreaterThan(80);
    await expect(page.locator('[data-token="color.content.0"] [data-token-value]')).toHaveText('#FF3B5C');
    // Opaque hex swatches paint exactly their value.
    const mismatches = await items.evaluateAll((lis) =>
      lis.flatMap((li) => {
        const value = li.querySelector('[data-token-value]')?.textContent ?? '';
        const m = /^#([0-9A-F]{2})([0-9A-F]{2})([0-9A-F]{2})$/i.exec(value);
        if (!m) return [];
        const chip = li.querySelector('span[aria-hidden="true"]');
        if (!(chip instanceof HTMLElement)) return [`${value}: no chip`];
        const want = `rgb(${String(parseInt(m[1] ?? '', 16))}, ${String(parseInt(m[2] ?? '', 16))}, ${String(parseInt(m[3] ?? '', 16))})`;
        const got = getComputedStyle(chip).backgroundColor;
        return got === want ? [] : [`${value}: ${got}`];
      }),
    );
    expect(mismatches).toEqual([]);
    await expect(page.locator('#ds-tokens')).toHaveScreenshot('vd1-tokens.png');
    await expect(page.locator('#ds-contrast')).toHaveScreenshot('vd1-contrast.png');
  });

  test('VD-2 elevation ladder: well, panel, raised, floating', async ({ page }) => {
    const ladder = page.getByTestId('elevation-ladder');
    const blur = (level: string) =>
      ladder.locator(`[data-elevation="${level}"]`).evaluate((el) => getComputedStyle(el).backdropFilter);
    expect(await blur('panel')).toContain(`blur(${String(BLUR.panel)}px)`);
    expect(await blur('floating')).toContain(`blur(${String(BLUR.popover)}px)`);
    expect(await blur('raised')).toBe('none');
    await expect(page.locator('#ds-elevation')).toHaveScreenshot('vd2-elevation.png');
  });

  test('VD-3 widget state matrices', async ({ page }) => {
    await expect(page.getByTestId('pad-matrix')).toHaveScreenshot('vd3-pads.png');
    await expect(page.locator('#ds-knobs')).toHaveScreenshot('vd3-knobs.png');
    await expect(page.locator('#ds-faders')).toHaveScreenshot('vd3-faders.png');
    await expect(page.locator('#ds-buttons')).toHaveScreenshot('vd3-buttons.png');
    await expect(page.locator('#ds-fields')).toHaveScreenshot('vd3-fields.png');
    await expect(page.locator('#ds-meters')).toHaveScreenshot('vd3-meters.png');
    await expect(page.locator('#ds-chips')).toHaveScreenshot('vd3-chips.png');
    await expect(page.locator('#ds-feedback')).toHaveScreenshot('vd3-feedback.png');
  });

  test('VD-3 editor widget matrices and geometry', async ({ page }) => {
    // Geometry (07 §7.3, §22.1): build-mode targets ≥ 24 px, md segments ≥ 28 px, square tool buttons.
    const box = async (sel: string) => {
      const b = await page.locator(sel).first().boundingBox();
      if (b === null) throw new Error(`${sel} has no box`);
      return b;
    };
    expect((await box('[data-testid="segmented-matrix"] [role="radio"]')).height).toBeGreaterThanOrEqual(24);
    expect((await box('#ds-segmented [aria-label="Gizmo"] [role="radio"]')).height).toBeGreaterThanOrEqual(28);
    const tool = await box('[data-testid="tool-matrix"] button');
    expect(tool.height).toBeGreaterThanOrEqual(24);
    expect(tool.width).toBe(tool.height);
    expect((await box('[data-testid="select-matrix"] [role="combobox"]')).height).toBeGreaterThanOrEqual(24);
    await expect(page.locator('#ds-segmented')).toHaveScreenshot('vd3-segmented-sliders.png');
    await expect(page.locator('#ds-tools')).toHaveScreenshot('vd3-tools.png');
    await expect(page.locator('#ds-inspector')).toHaveScreenshot('vd3-inspector.png');
    await expect(page.locator('#ds-tree')).toHaveScreenshot('vd3-tree-perf.png');
  });

  test('VD-3 status banners with actions: the title never wraps word by word', async ({ page }) => {
    const matrix = page.getByTestId('status-banner-matrix');
    for (const w of [560, 340, 240]) {
      const cell = matrix.locator(`[data-banner-width="${String(w)}"]`);
      const title = cell.locator('[data-banner-part="text"] strong, [data-banner-part="text"] > :first-child').first();
      const text = cell.locator('[data-banner-part="text"]');
      const actions = cell.locator('[data-banner-part="actions"]');
      const t = await text.boundingBox();
      const a = await actions.boundingBox();
      if (t === null || a === null) throw new Error(`banner ${String(w)} has no box`);
      // The text column keeps a readable measure: at least 18em-ish, never a one-word column.
      expect(t.width).toBeGreaterThanOrEqual(Math.min(200, w - 80));
      // Words per line: the title's line count stays near its width share.
      const lines = await title.evaluate((el) => {
        const lh = parseFloat(getComputedStyle(el).lineHeight);
        return Math.round(el.getBoundingClientRect().height / (Number.isFinite(lh) ? lh : 16));
      });
      expect(lines).toBeLessThanOrEqual(w >= 500 ? 2 : 4);
      if (w <= 340) {
        // Narrow: the action wraps below the text instead of squeezing it.
        expect(a.y).toBeGreaterThanOrEqual(t.y + t.height - 1);
      } else {
        // Wide: the action sits beside the text.
        expect(a.x).toBeGreaterThanOrEqual(t.x + t.width - 1);
      }
    }
    await expect(matrix).toHaveScreenshot('vd3-status-banners.png');
  });

  test('VD-3 a toast steps aside from an open popover instead of covering it', async ({ page }) => {
    // A narrow window puts the popover where the toast stack lives (bottom right).
    await page.setViewportSize({ width: 560, height: 700 });
    const open = page.getByRole('button', { name: 'Open popover' });
    await open.evaluate((el) => {
      el.scrollIntoView({ block: 'end' });
    });
    // The toast first (a press outside would close the popover), then the popover opens over
    // its home: the stack moves aside.
    await page.getByRole('button', { name: 'Push toast' }).click();
    await open.click();
    const pop = page.getByRole('dialog', { name: 'Popover demo' });
    await expect(pop).toBeVisible();
    const region = page.getByRole('region', { name: 'Notifications' }).filter({ hasText: 'Switched to low-FX' });
    await expect(region).toBeVisible();
    await expect(region).toHaveAttribute('data-placement', /^(home|beside-popover)$/);
    const p = await pop.boundingBox();
    const t = await region.locator('[role="status"], [role="alert"]').first().boundingBox();
    if (p === null || t === null) throw new Error('no boxes');
    const overlapX = Math.min(p.x + p.width, t.x + t.width) - Math.max(p.x, t.x);
    const overlapY = Math.min(p.y + p.height, t.y + t.height) - Math.max(p.y, t.y);
    expect(overlapX <= 0 || overlapY <= 0).toBe(true);
    // ...and it stays on screen (the page's containing block is not the viewport).
    expect(t.x).toBeGreaterThanOrEqual(0);
    expect(t.y).toBeGreaterThanOrEqual(0);
    expect(t.x + t.width).toBeLessThanOrEqual(560);
    expect(t.y + t.height).toBeLessThanOrEqual(700);
    // Park the pointer on the page margin (the top-left corner would show a toolbar tooltip).
    await page.mouse.move(552, 300);
    await expect(page).toHaveScreenshot('vd3-toast-beside-popover.png');
  });

  test('VD-4 glow follows data and freezes with the engine', async ({ page }) => {
    const demo = page.getByTestId('glow-demo');
    const chip = demo.locator('[aria-label="Chip lit by meter"]');
    const intensity = () => chip.evaluate((el) => getComputedStyle(el).getPropertyValue('--glow-i').trim());
    const slider = page.getByRole('slider', { name: 'Synthetic meter' });

    await slider.focus();
    await page.keyboard.press('Home');
    await expect.poll(intensity).toBe('0.000');
    await page.keyboard.press('End');
    await expect.poll(intensity).toBe('1.000');

    // Back to the reference level for the golden.
    await page.keyboard.press('Home');
    for (let i = 0; i < 6; i += 1) await page.keyboard.press('PageUp');
    await expect.poll(intensity).not.toBe('1.000');
    // The key presses land over the next frames (slow under load): wait for the input to settle.
    // A writer that keeps running while frozen never yields a quiet window, so this hides nothing.
    await expect.poll(() => mutationsDuring(demo, 200)).toBe(0);
    const level = await intensity();

    // Engine frozen: no glow writes at all.
    expect(await mutationsDuring(demo, 600)).toBe(0);
    await expect(page.getByTestId('glow-demo')).toHaveScreenshot('vd4-glow.png');

    // Waveform running: the glows are written on (nearly) every frame, and the level moves.
    // Counted against the frames of the same window, so a slow software renderer cannot fail it.
    await page.getByRole('button', { name: 'Test waveform' }).click();
    const running = await writesPerFrame(demo, 800);
    expect(running.frames).toBeGreaterThan(1);
    expect(running.writes).toBeGreaterThanOrEqual(running.frames);
    await expect.poll(intensity).not.toBe(level);
    await page.getByRole('button', { name: 'Test waveform' }).click();
    // Stopping lands over the next frames (the glow settles on the frozen level); a writer that
    // kept running would never give a quiet window, so waiting for one hides nothing.
    await expect.poll(() => mutationsDuring(demo, 200)).toBe(0);
    expect(await mutationsDuring(demo, 400)).toBe(0);
  });

  test('VD-6 low-FX: no backdrop blur, opaque fills, same layout', async ({ page }) => {
    const before = await page.locator('#ds-pads').boundingBox();
    await page.getByRole('button', { name: 'Low-FX' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-fx', 'low');
    const panel = page.locator('#ds-pads');
    expect(await panel.evaluate((el) => getComputedStyle(el).backdropFilter)).toBe('none');
    expect(await panel.evaluate((el) => getComputedStyle(el).backgroundColor)).toBe('rgb(20, 22, 30)');
    expect(await panel.boundingBox()).toEqual(before);
    await expect(page.locator('#ds-pads')).toHaveScreenshot('vd6-lowfx-pads.png');
    await expect(page.locator('#ds-elevation')).toHaveScreenshot('vd6-lowfx-elevation.png');
    await page.getByRole('button', { name: 'Low-FX' }).click();
    await expect(page.locator('html')).not.toHaveAttribute('data-fx', 'low');
  });

  test('VD-7 glass over the viewport: pre-blurred copy matches CSS backdrop blur', async ({ page }) => {
    const copyPanel = page.getByTestId('viewport-copy-panel');
    const cssPanel = page.getByTestId('viewport-css-panel');
    expect(await copyPanel.evaluate((el) => getComputedStyle(el).backdropFilter)).toBe('none');
    expect(await cssPanel.evaluate((el) => getComputedStyle(el).backdropFilter)).toContain('blur(');
    await expect(copyPanel.locator('canvas')).toHaveCount(1);
    await expect(page.locator('#ds-viewport')).toHaveScreenshot('vd7-viewport-glass.png');
  });

  test('VD-8 motion: easing tracks; reduced motion makes moves instant', async ({ page }) => {
    const dot = page.locator('[data-easing="standard"]');
    // Reduced motion (project default): the move completes at once.
    await page.getByRole('button', { name: 'Play', exact: true }).click();
    expect(await dot.evaluate((el) => getComputedStyle(el).transitionDuration)).toBe('0s');
    expect(await dot.evaluate((el) => getComputedStyle(el).transform)).toBe('matrix(1, 0, 0, 1, 206, 0)');
    await expect(page.locator('#ds-motion')).toHaveScreenshot('vd8-motion-played.png');

    // Full motion: the spine's durations and per-track easings apply.
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.getByRole('button', { name: 'Play', exact: true }).click();
    expect(await dot.evaluate((el) => getComputedStyle(el).transitionDuration)).toBe(`${String(SLOW_MS / 1000)}s`);
    for (const [name, curve] of Object.entries(EASINGS)) {
      const tf = await page
        .locator(`[data-easing="${name}"]`)
        .evaluate((el) => getComputedStyle(el).transitionTimingFunction);
      expect(numbers(tf)).toEqual(numbers(curve));
    }

    // The in-app setting forces reduced motion even when the system allows motion.
    await page.getByRole('button', { name: 'Reduced motion' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-motion', 'reduced');
    expect(await dot.evaluate((el) => getComputedStyle(el).transitionDuration)).toBe('0s');
  });

  test('VD-10 accessibility: axe clean, state = colour + glyph, CVD palette', async ({ page }) => {
    const results = await new AxeBuilder({ page }).include('main').analyze();
    expect(results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(', ')}`)).toEqual([]);

    const cells = page.locator('[data-state-cell]');
    await expect(cells).toHaveCount(Object.keys(STATE_GLYPHS).length);
    for (const [state, glyph] of Object.entries(STATE_GLYPHS)) {
      await expect(page.locator(`[data-state-cell="${state}"] [data-glyph]`)).toHaveText(glyph);
    }
    const okChip = page.locator('[data-state-cell="ok"] > span').first();
    const okColor = () => okChip.evaluate((el) => getComputedStyle(el).getPropertyValue('--glow-g').trim());
    const before = await okColor();
    await page.getByRole('button', { name: 'CVD palette' }).click();
    await expect(page.locator('html')).toHaveAttribute('data-palette', 'cvd');
    await expect.poll(okColor).not.toBe(before);
    await expect(page.locator('[data-state-cell="ok"] [data-glyph]')).toHaveText(STATE_GLYPHS['ok'] ?? '');
    await expect(page.getByTestId('state-cells')).toHaveScreenshot('vd10-states-cvd.png');
  });
});
