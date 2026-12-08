import { type Locator, type Page } from '@playwright/test';

import { expect, openStudio, test, trackErrors } from './fixtures/test';

/**
 * The WGSL shader editor on the real engine (docs/dev/M1c-B3.md §7): the three palette
 * templates reflect clean (`shader.reflect`), a template creates a `user.shader:` node in one
 * undo step, an edit typed in the editor reflects and auto-applies through
 * `set_shader_source` (new type, params reconciled), an error is caught before anything is
 * sent, and `shader.status` answers for the node (GPU or the CPU backend banner).
 */

type Rec = Record<string, unknown>;

/** First Light's "Rainbow chase" graph (examples/first-light/content/graphs). */
const G = '01JFG000000000000000GR0001';

const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});
const canvasOf = (page: Page): Locator => page.getByRole('application', { name: 'Graph Rainbow chase' });

async function openTrackGraph(page: Page): Promise<void> {
  await page.keyboard.press('Control+3');
  await page
    .getByRole('region', { name: 'Tracks' })
    .getByRole('button', { name: /^Rainbow chase/ })
    .click();
  await page.keyboard.press('Control+2');
  await expect(canvasOf(page)).toBeVisible();
}

test.describe.configure({ timeout: 180_000 });

test('templates reflect clean; a template node applies typed edits through set_shader_source', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);

  const shaderIds = async (): Promise<string[]> => {
    const nodes = rec(await probe.docGet(`/graphs/${G}/nodes`));
    return Object.keys(nodes).filter((id) => String(rec(nodes[id])['ty']).startsWith('user.shader:'));
  };
  expect(await shaderIds()).toEqual([]);

  // All three templates are offered (each reflected on this engine).
  await canvasOf(page).focus();
  await page.keyboard.press('Tab');
  const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
  const search = pal.getByRole('combobox', { name: 'Search nodes' });
  await search.fill('shader');
  for (const label of ['Field shader', 'Pixel shader', 'Image shader'])
    await expect(pal.getByRole('option', { name: new RegExp(label) })).toBeVisible({ timeout: 15_000 });
  await search.fill('field shader');
  await expect(pal.getByRole('option', { name: /Field shader/ }).first()).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(pal).toHaveCount(0);

  await expect.poll(shaderIds, { timeout: 15_000 }).toHaveLength(1);
  const node = (await shaderIds())[0] ?? '';
  const nodePath = `/graphs/${G}/nodes/${node}`;
  const original = String(await probe.docGet(`${nodePath}/params/source`));
  const tyBefore = String(await probe.docGet(`${nodePath}/ty`));

  // The engine's own reflect of the stored template: no errors.
  const reflected = rec(await probe.call('shader.reflect', { source: original }));
  const diags = Array.isArray(reflected['diagnostics']) ? (reflected['diagnostics'] as unknown[]) : [];
  expect(diags.map(rec).filter((d) => d['severity'] === 'Error')).toEqual([]);

  const editor = page.getByRole('textbox', { name: /^WGSL source of / });
  await expect(editor).toBeFocused({ timeout: 15_000 });
  const panel = page.getByTestId('shader-editor');
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('No problems', { timeout: 15_000 });

  // An error is reported by the engine's reflect and never sent.
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText('\nconst broken: f32 = undefined_value;');
  await expect(panel.getByTestId('shader-problem-count')).toContainText('error', { timeout: 15_000 });
  await page.waitForTimeout(1000);
  expect(await probe.docGet(`${nodePath}/params/source`)).toBe(original);

  // Fixed: auto-applied once, the node's type follows the source.
  await page.keyboard.press('Shift+Home');
  await page.keyboard.insertText('const ok_value: f32 = 1.0;');
  await expect
    .poll(async () => String(await probe.docGet(`${nodePath}/params/source`)), { timeout: 20_000 })
    .toContain('const ok_value: f32 = 1.0;');
  expect(String(await probe.docGet(`${nodePath}/ty`))).not.toBe(tyBefore);
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('No problems');

  // The engine reports a build state for the node; the CPU backend shows its banner.
  const status = rec(await probe.call('shader.status', { graph: G }));
  const entries = Array.isArray(status['nodes']) ? (status['nodes'] as unknown[]).map(rec) : [];
  const mine = entries.find((n) => n['node'] === node);
  expect(mine).toBeDefined();
  if (mine?.['state'] === 'cpu_backend')
    await expect(panel.getByText(/The engine renders on the CPU/)).toBeVisible({ timeout: 15_000 });

  expect(errors).toEqual([]);
});
