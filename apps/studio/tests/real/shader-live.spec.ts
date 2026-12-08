import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { type Locator, type Page } from '@playwright/test';

import { FIRST_LIGHT_PIXELS, GPU_WANTED } from './fixtures/engine';
import { LuxRecv } from './fixtures/luxRecv';
import { decodePng } from './fixtures/png';
import { type EngineProbe, type PixelFrame } from './fixtures/probe';
import { expect, openStudio, palette, projectButton, test, trackErrors } from './fixtures/test';

/**
 * A user shader on the real engine, end to end (M1c-B3 integration; docs/dev/M1c-B3.md §9):
 *
 * 1. "Image shader" from the node palette creates a `user.shader:` node in one undo step and
 *    focuses its WGSL editor.
 * 2. A typed error on a line with non-ASCII text before it (`🎨` is two UTF-16 units and four
 *    UTF-8 bytes) is squiggled on exactly the unknown identifier: the engine's reflect reports
 *    UTF-16 columns and the editor places them without conversion errors; the gutter, the
 *    hover tooltip and the problems list carry it; nothing is sent.
 * 3. The fix auto-applies through `set_shader_source`: the reflected `Level` param appears in
 *    the inspector, the node wired to the track output turns the roofline green on the master
 *    stream, in the Stage viewport and on the wire (tools/lux-recv), and the inspector param
 *    drives the light.
 * 4. A version naga accepts but the GPU rejects (an output wider than the adapter's
 *    `max_texture_dimension_2d`, E0707) is applied: the rejected-build banner shows "Last good
 *    version running" and the last good program keeps lighting the roofline.
 * 5. Engine undo / redo walk the applies (the editor follows), save writes the source to the
 *    graph file, and reopening the project brings the saved source back into the editor.
 *
 * Needs the GPU backend (shader nodes are GPU-only): CI runs it on lavapipe
 * (`LUX_REQUIRE_GPU=1`); without an adapter the test is skipped.
 */

type Rec = Record<string, unknown>;

/** First Light's "Rainbow chase" graph and its output node (examples/first-light/content/graphs). */
const G = '01JFG000000000000000GR0001';
const OUT = '01JFG000000000000000ND0004';
const BLEND = '01JFG000000000000000ND0003';
/** The roofline's pixels: only "Rainbow chase" lights them (app.spec.ts). */
const ROOF = 300;

const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});
const canvasOf = (page: Page): Locator => page.getByRole('application', { name: 'Graph Rainbow chase' });
const inspector = (page: Page): Locator => page.getByRole('region', { name: 'Right panels' });
const history = (page: Page): Locator => page.getByRole('region', { name: 'Bottom panels' });
const nodeCard = (page: Page, id: string): Locator =>
  page.locator(`[aria-roledescription="node"][data-node="${id}"]`);

/** The non-ASCII line and the error after it: the squiggle must cover exactly `undefined_level`. */
const BAD_LINE = '    let shade = /* 🎨 ünïcödé */ undefined_level;';

/** A green wash whose level is a reflected param; `width` is the output texture width. */
function green(width: number, extra = ''): string {
  return `//! lux.node name="Green wash" doc="A flat green texture; the level is a param."
//! lux.output out : texture size(${String(width)}, 64)
//! lux.param level : f32 = 0.5 range(0, 1) label("Level")

// Grün 🎨: non-ASCII text before code moves UTF-16 and UTF-8 columns apart.
struct Params { level: f32 }
@group(0) @binding(0) var<uniform> params: Params;

fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
${extra}    return vec4<f32>(0.0, params.level, 0.0, 1.0);
}
`;
}

const GOOD = green(64);
const BROKEN = green(64, `${BAD_LINE}\n`);
/** Wider than any adapter's `max_texture_dimension_2d` (lavapipe 16384, desktop GPUs ≤ 32768). */
const TOO_WIDE = green(65_536);

/** Red, green and blue byte sums of pixels `[0, end)` of a master frame. */
function channels(frame: PixelFrame | null, end: number): readonly [number, number, number] | null {
  if (frame?.count !== FIRST_LIGHT_PIXELS) return null;
  const sums: [number, number, number] = [0, 0, 0];
  for (let i = 0; i < end; i++) {
    sums[0] += frame.rgb[i * 3] ?? 0;
    sums[1] += frame.rgb[i * 3 + 1] ?? 0;
    sums[2] += frame.rgb[i * 3 + 2] ?? 0;
  }
  return sums;
}

/** The roofline on the master stream is green (and only green). */
function roofGreen(probe: EngineProbe): boolean {
  const c = channels(probe.frame, ROOF);
  return c !== null && c[1] > ROOF * 40 && c[0] === 0 && c[2] === 0;
}

/** Sum of the roofline's channel bytes on the master stream (null before a full frame). */
function roofSum(probe: EngineProbe): number | null {
  const c = channels(probe.frame, ROOF);
  return c === null ? null : c[0] + c[1] + c[2];
}

/** Share of viewport pixels that glow green (green ≥ 96 and well above red and blue). */
async function viewportGreen(page: Page): Promise<number> {
  const img = decodePng(new Uint8Array(await page.locator('canvas[data-viewport]').first().screenshot()));
  let n = 0;
  const all = img.width * img.height;
  for (let i = 0; i < all; i++) {
    const r = img.rgb[i * 3] ?? 0;
    const g = img.rgb[i * 3 + 1] ?? 0;
    const b = img.rgb[i * 3 + 2] ?? 0;
    if (g >= 96 && g > 2 * r && g > 2 * b) n++;
  }
  return all === 0 ? 0 : n / all;
}

/** A document value, or null while the path does not exist. */
async function docValue(probe: EngineProbe, path: string): Promise<unknown> {
  try {
    return await probe.docGet(path);
  } catch {
    return null;
  }
}

async function shaderIds(probe: EngineProbe): Promise<string[]> {
  const nodes = rec(await probe.docGet(`/graphs/${G}/nodes`));
  return Object.keys(nodes).filter((id) => String(rec(nodes[id])['ty']).startsWith('user.shader:'));
}

/** Drags a wire between two ports in small steps (the canvas classifies the drop live). */
async function dragWire(page: Page, from: Locator, to: Locator): Promise<void> {
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (a === null || b === null) throw new Error('ports have no layout boxes');
  const ax = a.x + a.width / 2;
  const ay = a.y + a.height / 2;
  const bx = b.x + b.width / 2;
  const by = b.y + b.height / 2;
  await page.mouse.move(ax, ay);
  await page.mouse.down();
  for (let i = 1; i <= 12; i += 1) await page.mouse.move(ax + ((bx - ax) * i) / 12, ay + ((by - ay) * i) / 12);
  await page.mouse.up();
}

/** Replaces the whole editor text the way a user does (select all, type). */
async function typeSource(page: Page, editor: Locator, source: string): Promise<void> {
  await editor.focus();
  await page.keyboard.press('Control+a');
  await page.keyboard.insertText(source);
}

async function openTrackGraph(page: Page): Promise<void> {
  await page.keyboard.press('Control+3');
  await page
    .getByRole('region', { name: 'Tracks' })
    .getByRole('button', { name: /^Rainbow chase/ })
    .click();
  await page.keyboard.press('Control+2');
  await expect(canvasOf(page)).toBeVisible();
}

test.describe.configure({ timeout: 300_000 });
test.use({ engineOptions: { gpu: GPU_WANTED } });

test('shader node from a template: UTF-16 diagnostics, apply, params, pixels on preview and wire, last good program, undo/redo, save/reopen', async ({
  page,
  engine,
  probe,
}) => {
  const backend = rec(rec(await probe.status())['backend'])['kind'];
  test.skip(backend !== 'gpu', 'shader nodes render on the GPU backend only (no adapter here)');
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine);
  try {
    await openStudio(page, engine, 'perform');
    // Only "Rainbow chase" (roofline) is lit: the matrix track is muted, so the wire carries
    // nothing but what the shader renders.
    await page.getByRole('button', { name: 'Mute Matrix sparkle' }).click();
    await openTrackGraph(page);
    const pathRoot = `/graphs/${G}/nodes`;
    expect(await shaderIds(probe)).toEqual([]);
    const historyBefore = await probe.historyLength();

    // 1. Palette → "Image shader": one envelope, one undo entry, the editor takes focus.
    await canvasOf(page).focus();
    await page.keyboard.press('Tab');
    const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
    await pal.getByRole('combobox', { name: 'Search nodes' }).fill('image shader');
    await expect(pal.getByRole('option', { name: /Image shader/ }).first()).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press('Enter');
    await expect(pal).toHaveCount(0);
    await expect.poll(() => shaderIds(probe), { timeout: 15_000 }).toHaveLength(1);
    const node = (await shaderIds(probe))[0] ?? '';
    const sourcePath = `${pathRoot}/${node}/params/source`;
    expect(await probe.historyLength()).toBe(historyBefore + 1);
    const editor = page.getByRole('textbox', { name: /^WGSL source of / });
    await expect(editor).toBeFocused({ timeout: 15_000 });
    const panel = page.getByTestId('shader-editor');
    const count = panel.getByTestId('shader-problem-count');
    await expect(count).toHaveText('No problems', { timeout: 15_000 });

    // 2. An error after non-ASCII text: the squiggle covers exactly the identifier.
    await typeSource(page, editor, BROKEN);
    await expect(count).toContainText('1 error', { timeout: 15_000 });
    const squiggle = panel.locator('.cm-lintRange-error');
    await expect(squiggle).toHaveText('undefined_level');
    const badLine = BROKEN.split('\n').indexOf(BAD_LINE) + 1;
    const col = BAD_LINE.indexOf('undefined_level') + 1; // JS strings index UTF-16 units.
    expect(Buffer.byteLength(BAD_LINE.slice(0, col - 1), 'utf8') + 1).toBeGreaterThan(col);
    const problems = panel.getByRole('listbox', { name: 'Shader problems' });
    if (!(await problems.isVisible())) await panel.getByRole('button', { name: /Problems/ }).click();
    const problem = problems.getByRole('option').first();
    await expect(problem).toContainText(`${String(badLine)}:${String(col)}`);
    await expect(problem).toContainText('undefined_level');
    await expect(panel.locator('.cm-lint-marker-error')).toHaveCount(1);
    await squiggle.hover();
    await expect(page.locator('.cm-tooltip-lint')).toContainText('E0701');
    await expect(panel.getByTestId('shader-apply-state')).toHaveText('✕ Has errors — not applied');
    await page.waitForTimeout(1200); // longer than the auto-apply pause: still nothing sent
    expect(String(await probe.docGet(sourcePath))).not.toContain('undefined_level');
    expect(await probe.historyLength()).toBe(historyBefore + 1);

    // 3. The fix auto-applies; the reflected param appears in the inspector.
    await typeSource(page, editor, GOOD);
    await expect.poll(() => docValue(probe, sourcePath), { timeout: 20_000 }).toBe(GOOD);
    await expect(count).toHaveText('No problems');
    await expect(panel.locator('.cm-lintRange-error')).toHaveCount(0);
    const level = inspector(page).getByRole('slider', { name: 'Level' });
    await expect(level).toBeVisible({ timeout: 15_000 });
    expect(await probe.historyLength()).toBe(historyBefore + 2);

    // Wire the shader into the track output (Texture → Frame: the compiler's Project converter).
    await dragWire(
      page,
      page.locator(`[data-port="${node}|out|out"]`),
      page.locator(`[data-port="${OUT}|in|in"]`),
    );
    await expect
      .poll(async () => JSON.stringify(await probe.docGet(`/graphs/${G}/edges`)))
      .toContain(`"node":"${node}"`);
    expect(JSON.stringify(await probe.docGet(`/graphs/${G}/edges`))).not.toMatch(
      new RegExp(`"from":\\{"node":"${BLEND}"[^}]*\\}[^}]*"to":\\{"node":"${OUT}"`),
    );
    await expect
      .poll(() => roofGreen(probe), { message: 'the master stream turns green', timeout: 30_000 })
      .toBe(true);

    // On the wire: arm, then lux-recv decodes green frames (and nothing else).
    await page.getByRole('button', { name: 'Arm outputs' }).click();
    await expect(page.getByRole('button', { name: 'Disarm outputs' })).toHaveAttribute('aria-pressed', 'true');
    await expect
      .poll(
        () => {
          const f = recv.latest();
          return f !== null && f.rgb[1] > 0 && f.rgb[0] === 0 && f.rgb[2] === 0;
        },
        { message: `lux-recv receives green frames\n${recv.log()}`, timeout: 20_000 },
      )
      .toBe(true);

    // The inspector param drives the light: Level 0 → black on the stream and the wire.
    await level.focus();
    await level.press('Home');
    await expect.poll(() => docValue(probe, `${pathRoot}/${node}/params/level`)).toBe(0);
    await expect.poll(() => roofSum(probe), { message: 'Level 0 renders black' }).toBe(0);
    await expect.poll(() => recv.latest()?.sum, { message: 'black on the wire' }).toBe(0);
    await level.press('End');
    await expect.poll(() => docValue(probe, `${pathRoot}/${node}/params/level`)).toBe(1);
    await expect.poll(() => roofGreen(probe), { message: 'Level 1 relights it' }).toBe(true);

    // The Stage viewport draws the green roofline (the stage preview of the same stream).
    await page.keyboard.press('Control+1');
    const vp = page.getByRole('application', { name: 'Stage viewport' });
    await expect(vp.getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });
    await expect
      .poll(() => viewportGreen(page), { message: 'the viewport shows green LEDs', timeout: 30_000 })
      .toBeGreaterThan(0.0005);
    await page.keyboard.press('Control+2');
    await expect(canvasOf(page)).toBeVisible();
    await nodeCard(page, node).click({ position: { x: 24, y: 6 } });
    await expect(panel).toBeVisible();

    // 4. A version the GPU rejects: applied (naga accepts it), the last good program keeps
    //    running and the banner says so.
    const historyGood = await probe.historyLength();
    await typeSource(page, editor, TOO_WIDE);
    await expect.poll(() => docValue(probe, sourcePath), { timeout: 20_000 }).toBe(TOO_WIDE);
    const banner = panel.getByText('Last good version running — the GPU rejected this version');
    await expect(banner).toBeVisible({ timeout: 30_000 });
    await expect(panel).toContainText('max_texture_dimension_2d');
    const status = rec(await probe.call('shader.status', { graph: G }));
    const mine = (Array.isArray(status['nodes']) ? (status['nodes'] as unknown[]) : [])
      .map(rec)
      .find((n) => n['node'] === node);
    expect(mine?.['state']).toBe('rejected_last_good');
    for (let i = 0; i < 5; i++) {
      await page.waitForTimeout(200);
      expect(roofGreen(probe), 'the last good program keeps the roofline green').toBe(true);
    }
    const onWire = recv.latest();
    expect(onWire !== null && onWire.rgb[1] > 0 && onWire.rgb[0] === 0 && onWire.rgb[2] === 0).toBe(true);
    expect(await probe.historyLength()).toBe(historyGood + 1);

    // 5. Engine undo: the good source returns (the editor follows, the banner clears); redo
    //    re-applies the rejected one.
    await history(page).getByRole('button', { name: 'Undo', exact: true }).click();
    await expect.poll(() => docValue(probe, sourcePath)).toBe(GOOD);
    await expect(banner).toHaveCount(0, { timeout: 30_000 });
    await expect(editor).toContainText('size(64, 64)');
    await history(page).getByRole('button', { name: 'Redo', exact: true }).click();
    await expect.poll(() => docValue(probe, sourcePath)).toBe(TOO_WIDE);
    await expect(banner).toBeVisible({ timeout: 30_000 });
    await expect(editor).toContainText('size(65536, 64)');
    expect(roofGreen(probe)).toBe(true);
    await history(page).getByRole('button', { name: 'Undo', exact: true }).click();
    await expect.poll(() => docValue(probe, sourcePath)).toBe(GOOD);
    await expect(banner).toHaveCount(0, { timeout: 30_000 });

    // Save: the graph file holds the node with the applied source and the param value.
    await canvasOf(page).focus();
    await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
    await page.keyboard.press('Control+s');
    await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
    const file = JSON.parse(readFileSync(join(engine.project, `content/graphs/${G}.json`), 'utf8')) as Rec;
    const saved = rec(rec(file['nodes'])[node]);
    expect(String(saved['ty'])).toMatch(/^user\.shader:/);
    expect(rec(saved['params'])['source']).toBe(GOOD);
    expect(rec(saved['params'])['level']).toBe(1);

    // An unsaved edit, then reopen: the saved source comes back into the editor.
    await nodeCard(page, node).click({ position: { x: 24, y: 6 } });
    await typeSource(page, editor, green(32));
    await expect.poll(() => docValue(probe, sourcePath), { timeout: 20_000 }).toBe(green(32));
    await canvasOf(page).focus();
    await palette(page, 'Open project');
    const open = page.getByRole('dialog', { name: 'Open project' });
    await open.getByLabel('Project path on the engine').fill(engine.project);
    await open.getByRole('button', { name: 'Open' }).click();
    await expect(open).toHaveCount(0);
    // The engine autosaves the unsaved edit after a few seconds; when it has, reopening offers
    // to recover it: the user keeps the last save.
    const recover = page.getByRole('dialog').filter({ hasText: 'Recover project' });
    const offered = await recover.waitFor({ state: 'visible', timeout: 5_000 }).then(
      () => true,
      () => false,
    );
    if (offered) {
      await recover.getByRole('radio', { name: /^Open last save/ }).check();
      await recover.getByRole('button', { name: 'Continue' }).click();
      await expect(recover).toHaveCount(0);
    }
    await expect.poll(() => docValue(probe, sourcePath), { timeout: 20_000 }).toBe(GOOD);
    await page.keyboard.press('Control+2');
    await expect(canvasOf(page)).toBeVisible();
    await nodeCard(page, node).click({ position: { x: 24, y: 6 } });
    await expect(editor).toContainText('size(64, 64)', { timeout: 15_000 });
    await expect(count).toHaveText('No problems', { timeout: 15_000 });
    await expect(inspector(page).getByRole('slider', { name: 'Level' })).toBeVisible();
    await expect.poll(() => roofGreen(probe), { message: 'the reopened project renders the saved shader' }).toBe(true);
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});
