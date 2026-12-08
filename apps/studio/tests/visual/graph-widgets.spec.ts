import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';

/**
 * Visual goldens for the node editor widgets on the living `/design` page
 * (07 §7.11 VD-3, docs/dev/M1c-B2-node-editor.md §4.2): the angle dial state
 * matrix and the colour wheel with an HDR (above 1) value.
 *
 * Owner: panels agent.
 */

test('VD-3 node editor widgets: angle dial states and colour wheel', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto('/design?frozen');
  await expect(page.getByRole('heading', { level: 1, name: 'Design system' })).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  const section = page.locator('#ds-graph-widgets');
  await section.scrollIntoViewIfNeeded();
  await page.waitForTimeout(300);

  // Keyboard: the dial steps and reports its value.
  const dial = section.getByRole('slider', { name: 'Angle rest' });
  await expect(dial).toHaveAttribute('aria-valuenow', '135');
  await dial.focus();
  await page.keyboard.press('PageUp');
  await expect(dial).toHaveAttribute('aria-valuenow', '150');
  await page.keyboard.press('PageDown');
  await expect(dial).toHaveAttribute('aria-valuenow', '135');
  await expect(section.getByRole('slider', { name: 'Angle disabled' })).toHaveAttribute('aria-disabled', 'true');

  const axe = await new AxeBuilder({ page }).include('#ds-graph-widgets').analyze();
  expect(axe.violations.map((v) => `${v.id}: ${v.help}`)).toEqual([]);

  await dial.blur();
  await page.mouse.move(0, 0);
  await expect(section.getByTestId('angle-matrix')).toHaveScreenshot('vd3-angle-dials.png');
  await expect(section).toHaveScreenshot('vd3-graph-widgets.png');
  expect(errors).toEqual([]);
});
