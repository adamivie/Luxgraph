import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';

/**
 * Visual goldens for the WGSL shader editor on the living `/design` page
 * (07 §7.11 VD-1/VD-3, docs/dev/M1c-B3.md §3.10): the syntax roles on the
 * editor well with their contrast labels, and the build banner state matrix.
 *
 * Owner: editor agent.
 */

test('WGSL editor: syntax roles with contrast and the build banner states', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto('/design?frozen');
  await expect(page.getByRole('heading', { level: 1, name: 'Design system' })).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  const section = page.locator('#ds-shader-editor');
  await section.scrollIntoViewIfNeeded();
  await page.waitForTimeout(300);

  // Every syntax role meets AA on the editor's surfaces (labels read from contrast.ts).
  const roles = section.getByTestId('shader-syntax-roles').getByRole('listitem');
  await expect(roles).toHaveCount(15);
  for (const text of await roles.allTextContents()) {
    const m = /(\d+\.\d):1$/.exec(text);
    expect(m, text).not.toBeNull();
    expect(Number(m?.[1] ?? 0), text).toBeGreaterThanOrEqual(4.5);
  }
  // Banners: errors interrupt, the rest are polite; every state has its glyph and action.
  const matrix = section.getByTestId('shader-banner-matrix');
  await expect(matrix.getByRole('alert')).toHaveCount(2);
  await expect(matrix.getByRole('status')).toHaveCount(3);
  await expect(matrix.getByRole('button', { name: 'Retry GPU' })).toBeVisible();
  await expect(matrix.getByRole('button', { name: 'Enable' })).toBeVisible();

  const axe = await new AxeBuilder({ page }).include('#ds-shader-editor').analyze();
  expect(axe.violations.map((v) => `${v.id}: ${v.help}`)).toEqual([]);

  await page.mouse.move(0, 0);
  await expect(section.getByTestId('shader-sample')).toHaveScreenshot('shader-syntax-sample.png');
  await expect(section.getByTestId('shader-syntax-roles')).toHaveScreenshot('shader-syntax-roles.png');
  await expect(matrix).toHaveScreenshot('shader-build-banners.png');
  expect(errors).toEqual([]);
});
