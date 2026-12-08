import { appendFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';

import { type Locator, type Page } from '@playwright/test';

import { REPO } from './fixtures/engine';
import { LuxRecv } from './fixtures/luxRecv';
import { expect, openStudio, palette, test, trackErrors } from './fixtures/test';

// Independent C1 verification walkthrough (scratch; not part of the suite).
const SHOTS = join(REPO, 'docs/dev/screens/m1c-c1');
mkdirSync(SHOTS, { recursive: true });
const LOG = process.env['C1_LOG'] ?? '/tmp/c1-verify.log';
const note = (s: string): void => appendFileSync(LOG, `${s}\n`);
const shot = async (page: Page, name: string): Promise<void> => {
  await page.waitForTimeout(400);
  await page.screenshot({ path: join(SHOTS, `${name}.png`) });
};

type Rec = Record<string, unknown>;
const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});
const G = '01JFG000000000000000GR0001';
const CHASE = '01JFG000000000000000ND0002';
const OUT = '01JFG000000000000000ND0004';
const PROJECTOR = '01JNG000000000000000TR0002';
const ulid = (tag: string, n: number): string => `01JC1X${'0'.repeat(14)}${tag}${String(n).padStart(4, '0')}`;
const canvasOf = (page: Page): Locator => page.getByRole('application', { name: /^Graph / });
const card = (page: Page, name: string): Locator =>
  page.locator(`[aria-roledescription="node"][aria-label^="${name},"]`);
const inspector = (page: Page): Locator => page.getByRole('region', { name: 'Right panels' });
const thumbOf = (page: Page, name: string): Locator => card(page, name).getByRole('img', { name: /preview/ });

async function selectNode(page: Page, name: string): Promise<void> {
  const c = card(page, name);
  await c.click({ position: { x: 24, y: 6 } });
  await expect(c).toHaveAttribute('aria-label', /, selected/);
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

test.describe.configure({ timeout: 240_000 });

for (const gpu of ['require', 'off'] as const) {
  const tag = gpu === 'off' ? 'cpu' : 'gpu';
  test.describe(`walkthrough ${tag}`, () => {
    test.use({ engineOptions: { gpu } });

    test(`graph editor C1 items (${tag})`, async ({ page, engine, probe, browser }) => {
      const errors = trackErrors(page);
      const status = await probe.status();
      note(`[${tag}] backend ${JSON.stringify(status['backend'])}`);
      const recv = await LuxRecv.start(engine);
      try {
        await openStudio(page, engine, 'perform');
        await page.getByRole('button', { name: 'Arm outputs' }).click();
        await expect.poll(() => recv.latest()?.sum ?? 0, { timeout: 20_000 }).toBeGreaterThan(0);
        note(`[${tag}] wire: ${JSON.stringify(recv.latest())}`);
        await shot(page, `${tag}-01-perform-armed`);

        // X1: group + enter + thumbnails + add node inside.
        await openTrackGraph(page);
        await shot(page, `${tag}-02-graph`);
        await selectNode(page, 'Chase');
        await canvasOf(page).focus();
        await page.keyboard.press('Control+g');
        await expect.poll(async () => Object.keys(rec(await probe.docGet(`/graphs/${G}/nodes`)))).not.toContain(CHASE);
        const nodes = Object.keys(rec(await probe.docGet(`/graphs/${G}/nodes`)));
        const host = nodes.find((id) => !id.startsWith('01JFG')) ?? '';
        await page.locator(`[aria-roledescription="node"][data-node="${host}"]`).click({ position: { x: 24, y: 6 } });
        await shot(page, `${tag}-03-subgraph-host`);
        await canvasOf(page).focus();
        await page.keyboard.press('Enter');
        await expect(thumbOf(page, 'Chase')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
        await selectNode(page, 'Chase');
        await canvasOf(page).focus();
        await page.keyboard.press('Tab');
        const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
        await pal.getByRole('combobox', { name: 'Search nodes' }).fill('hue shift');
        await page.waitForTimeout(300);
        await page.keyboard.press('Enter');
        await expect(card(page, 'Hue shift')).toBeVisible();
        const inner = JSON.stringify(await probe.docGet(`/graphs/${G}/nodes/${host}`));
        note(`[${tag}] X1 inner has hue shift: ${String(inner.includes('hue_shift'))}`);
        const edgesToHue = (inner.match(/hue/g) ?? []).length;
        note(`[${tag}] X1 palette add inside subgraph wired? inner json mentions: ${String(edgesToHue)}`);
        await expect(thumbOf(page, 'Hue shift')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
        await shot(page, `${tag}-04-inside-subgraph-thumbs`);
        const hist = await page
          .getByRole('list', { name: 'Undo history' })
          .getByRole('button')
          .allTextContents()
          .catch(() => []);
        note(`[${tag}] history after X1: ${JSON.stringify(hist)}`);

        // Diagnostics inside the subgraph.
        const diag = await probe.call('graph.diagnostics', { graph: G }).catch((e: unknown) => String(e));
        note(`[${tag}] graph.diagnostics: ${JSON.stringify(diag).slice(0, 1500)}`);
        await page.waitForTimeout(1500);
        await shot(page, `${tag}-05-diagnostics-in-subgraph`);
        const gutterText = await page
          .locator('body')
          .innerText()
          .then((t) => t.split('\n').filter((l) => /no_such|Mystery|unknown/i.test(l)));
        note(`[${tag}] UI diag lines: ${JSON.stringify(gutterText)}`);
        // Quick-fix inside subgraph?
        const fixes = await page.getByRole('button', { name: /fix|Remove|Replace/i }).allTextContents();
        note(`[${tag}] fix buttons visible: ${JSON.stringify(fixes.slice(0, 10))}`);

        // Back to root.
        await page
          .getByRole('navigation', { name: 'Graph path' })
          .getByRole('button')
          .first()
          .click();

        // X5 perf overlay.
        await canvasOf(page).focus();
        await page.keyboard.press('p');
        await expect(page.locator('[data-perf-badge]').first()).toBeVisible({ timeout: 20_000 });
        await page.waitForTimeout(1500);
        const badges = await page
          .locator('[data-perf-badge]')
          .evaluateAll((els) => els.map((e) => `${e.getAttribute('aria-label') ?? ''} | ${e.textContent ?? ''}`));
        note(`[${tag}] X5 badges: ${JSON.stringify(badges)}`);
        await shot(page, `${tag}-06-perf-overlay`);
        await page.keyboard.press('p');

        // X2: materialize.
        const gradient = ulid('ND', 91);
        const project = ulid('ND', 92);
        const graphCmd = (args: Rec): Rec => ({ kind: 'graph', args: { graph: G, ...args } });
        await probe.apply([
          graphCmd({
            op: 'add_node',
            node: { id: gradient, ty: 'lux.gen.gradient@1', label: 'Gradient', pos: [320, 520] },
          }),
          graphCmd({
            op: 'add_node',
            node: { id: project, ty: 'lux.conv.project@1', label: 'Project', pos: [560, 520] },
          }),
          graphCmd({ op: 'disconnect', edge: '01JFG000000000000000ED0003' }),
          graphCmd({
            op: 'connect',
            edge: {
              id: ulid('ED', 92),
              from: { node: project, port: { Out: 'out' } },
              to: { node: OUT, port: { In: 'in' } },
            },
          }),
          graphCmd({
            op: 'connect',
            edge: {
              id: ulid('ED', 91),
              from: { node: gradient, port: { Out: 'out' } },
              to: { node: project, port: { In: 'in' } },
            },
          }),
        ]);
        await page.waitForTimeout(1000);
        await page.getByRole('button', { name: 'Fit', exact: true }).click();
        await page.waitForTimeout(500);
        await shot(page, `${tag}-06b-x2-setup`);
        const glyph = page.getByRole('button', { name: /^Converter Field to texture on wire Gradient out → Project/ });
        await expect(glyph).toBeVisible({ timeout: 15_000 });
        await glyph.click({ button: 'right' });
        await shot(page, `${tag}-07-materialize-menu`);
        await page.getByRole('menuitem', { name: 'Materialize converter' }).click();
        await expect(card(page, 'Field to texture')).toBeVisible();
        await shot(page, `${tag}-08-materialized`);
        const histM = await page.getByRole('list', { name: 'Undo history' }).getByRole('button').allTextContents();
        note(`[${tag}] history after X2: ${JSON.stringify(histM.slice(-4))}`);
        note(`[${tag}] wire after materialize: ${JSON.stringify(recv.latest())}`);

        // X4: preset save, second Studio sees it.
        await selectNode(page, 'Rainbow');
        await inspector(page)
          .getByRole('button', { name: /^Presets/ })
          .click();
        await page.getByRole('menuitem', { name: 'Save current as preset…' }).click();
        const dialog = page.getByRole('dialog', { name: 'Save node preset' });
        await dialog.getByRole('textbox', { name: 'Name' }).fill('Slow wash');
        await shot(page, `${tag}-09-preset-save`);
        await dialog.getByRole('button', { name: 'Save' }).click();
        note(`[${tag}] presets doc: ${JSON.stringify(await probe.docGet('/project/node_presets')).slice(0, 300)}`);

        // X7: second Studio on the same graph.
        const ctx2 = await browser.newContext();
        const other = await ctx2.newPage();
        await openStudio(other, engine);
        await openTrackGraph(other);
        await selectNode(other, 'Rainbow');
        await inspector(other)
          .getByRole('button', { name: /^Presets/ })
          .click();
        await page.waitForTimeout(500);
        await shot(other, `${tag}-10-second-studio-presets`);
        await other.keyboard.press('Escape');
        await expect(thumbOf(other, 'Rainbow')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
        const states = await other
          .locator('[aria-roledescription="node"] [data-thumb-state]')
          .evaluateAll((els) => els.map((e) => e.getAttribute('data-thumb-state')));
        note(`[${tag}] X7 second studio thumb states: ${JSON.stringify(states)}`);
        await shot(other, `${tag}-11-second-studio-thumbs`);
        await ctx2.close();

        // Wire still lit after all edits.
        note(`[${tag}] wire at end: ${JSON.stringify(recv.latest())}`);
        note(`[${tag}] page errors: ${JSON.stringify(errors)}`);
      } finally {
        await recv.stop();
      }
    });
  });
}

test.describe('neon garden', () => {
  test.use({ engineOptions: { example: 'neon-garden', gpu: 'require' } });

  test('perform polish, tap tempo, removed track tap', async ({ page, engine, probe }) => {
    const errors = trackErrors(page);
    const closed: Rec[] = [];
    page.on('websocket', (ws) => {
      ws.on('framereceived', (f) => {
        if (typeof f.payload === 'string' && f.payload.includes('stream.closed')) {
          closed.push(rec(rec(JSON.parse(f.payload))['params']));
        }
      });
    });
    await openStudio(page, engine, 'perform', 'Neon Garden');
    await shot(page, 'ng-01-perform-mixer');
    const faders = await page
      .getByRole('slider', { name: /( opacity| level|^Master intensity)$/ })
      .evaluateAll((els) =>
        els.map((e) => {
          const r = e.getBoundingClientRect();
          return `${e.getAttribute('aria-label') ?? ''}:${String(Math.round(r.top))}/${String(Math.round(r.height))}`;
        }),
      );
    note(`[ng] faders top/height: ${JSON.stringify(faders)}`);

    // Tap tempo: 6 taps → one history entry.
    const bpmBefore = await probe.docGet('/project/settings/bpm');
    await page.getByRole('group', { name: 'Mixer' }).click({ position: { x: 5, y: 5 } }).catch(() => undefined);
    for (let i = 0; i < 6; i += 1) {
      await page.keyboard.press('t');
      await page.waitForTimeout(400);
    }
    await page.waitForTimeout(800);
    const bpmAfter = await probe.docGet('/project/settings/bpm');
    const hist = await page
      .getByRole('list', { name: 'Undo history' })
      .getByRole('button')
      .allTextContents()
      .catch(() => ['(no history list visible)']);
    note(`[ng] tap tempo bpm ${JSON.stringify(bpmBefore)} -> ${JSON.stringify(bpmAfter)}; history ${JSON.stringify(hist)}`);
    note(`[ng] probe history length ${String(await probe.historyLength())}`);

    // Clips: launch and look at the scoped thumbnails.
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    await grid.getByRole('button', { name: /Strobe bars/ }).click();
    await page.waitForTimeout(2500);
    await shot(page, 'ng-02-clips-scoped-thumbs');
    for (let i = 0; i < 4; i += 1) {
      await page.waitForTimeout(300);
      await grid
        .getByRole('button', { name: /Strobe bars/ })
        .screenshot({ path: join(SHOTS, `ng-02-tile-${String(i)}.png`) });
    }
    note(`[ng] thumb nodes: ${JSON.stringify(await page.locator('[data-testid^="clip-thumb-"]').evaluateAll((els) => els.map((e) => `${e.tagName}:${e.getAttribute('data-thumb-status') ?? ''}:${String(e.getBoundingClientRect().width)}x${String(e.getBoundingClientRect().height)}`)))}`);

    // Engine chip popover + low-FX (best effort).
    await page.getByRole('status', { name: 'Engine status' }).click().catch(() => undefined);
    await page.waitForTimeout(500);
    await shot(page, 'ng-03-engine-chip-popover');
    await page.keyboard.press('Escape');

    // Removed track: another client removes Projector.
    await probe.apply([{ kind: 'mixer', args: { op: 'remove_track', track: PROJECTOR } }]);
    await page.waitForTimeout(2000);
    note(`[ng] stream.closed seen: ${JSON.stringify(closed)}`);
    await shot(page, 'ng-04-after-track-removed');

    // Narrow window: mixer overflow affordance.
    await page.getByRole('radio', { name: 'Mixer' }).click().catch(() => undefined);
    await shot(page, 'ng-05a-mixer-overflow-1440');
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.waitForTimeout(800);
    await shot(page, 'ng-05b-mixer-1024');
    note(
      'narrow rects ' +
      (await page.evaluate(() => {
        const r = (sel: string): string => {
          const el = document.querySelector(sel);
          if (el === null) return `${sel}: none`;
          const b = el.getBoundingClientRect();
          const cs = getComputedStyle(el);
          return `${sel}: y=${String(Math.round(b.top))} h=${String(Math.round(b.height))} rows=${cs.gridTemplateRows} sh=${String(el.scrollHeight)}`;
        };
        let dock: Element | null = Array.from(document.querySelectorAll('button')).find((b) => b.textContent === 'Open stage') ?? null;
        while (dock !== null && dock.parentElement !== null && getComputedStyle(dock.parentElement).display !== 'grid') dock = dock.parentElement;
        const body = dock?.parentElement ?? null;
        const parts: string[] = [];
        const bodyInfo = body === null ? 'nobody' : `body y=${String(Math.round(body.getBoundingClientRect().top))} h=${String(Math.round(body.getBoundingClientRect().height))} rows=${getComputedStyle(body).gridTemplateRows} sh=${String(body.scrollHeight)} cls=${body.className}`;
        const kids = body === null ? [] : Array.from(body.children).map((c) => `${c.className.slice(0, 40)} y=${String(Math.round(c.getBoundingClientRect().top))} h=${String(Math.round(c.getBoundingClientRect().height))}`);
        return [bodyInfo, ...kids, ...parts.map(r)].join(' | ');
      })),
    );
    await page.setViewportSize({ width: 900, height: 800 });
    await page.waitForTimeout(800);
    await shot(page, 'ng-05-mixer-narrow-overflow');
    await page.setViewportSize({ width: 1440, height: 900 });
    note(`[ng] page errors: ${JSON.stringify(errors)}`);
  });
});

test.describe('first light misc', () => {
  test.use({ engineOptions: { gpu: 'require' } });

  test('shader editor layout, add controller, name prompt, palette', async ({ page, engine, probe }) => {
    const errors = trackErrors(page);
    await openStudio(page, engine);
    await openTrackGraph(page);
    await canvasOf(page).focus();
    await page.keyboard.press('Tab');
    const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
    await pal.getByRole('combobox', { name: 'Search nodes' }).fill('field shader');
    await expect(pal.getByRole('option', { name: /Field shader/ }).first()).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press('Enter');
    const panel = page.getByTestId('shader-editor');
    await expect(panel).toBeVisible({ timeout: 15_000 });
    await page.waitForTimeout(1500);
    const w = (await inspector(page).boundingBox())?.width;
    note(`[misc] shader inspector width ${String(w)}`);
    await shot(page, 'fl-01-shader-inspector');
    await panel.getByTestId('shader-dock').click();
    await page.waitForTimeout(800);
    await shot(page, 'fl-02-shader-docked');
    await page.getByRole('region', { name: 'Bottom panels' }).getByTestId('shader-dock').click();

    // Output: add controller sheet.
    await page.keyboard.press('Escape');
    await page.goto(`${engine.url}output`);
    await page.getByRole('button', { name: 'Add controller…' }).click();
    const sheet = page.getByRole('dialog', { name: 'Add controller' });
    await sheet.getByRole('textbox', { name: 'Name' }).fill('Garage Art-Net');
    await sheet.getByRole('textbox', { name: 'Address' }).fill('my-controller.local');
    await sheet.getByRole('button', { name: 'Add controller' }).click();
    await page.waitForTimeout(300);
    await shot(page, 'fl-03-add-controller-hostname');
    await sheet.getByRole('textbox', { name: 'Address' }).fill('127.0.0.1:6455');
    await shot(page, 'fl-04-add-controller-filled');
    await sheet.getByRole('button', { name: 'Add controller' }).click();
    await expect(sheet).toBeHidden();
    await shot(page, 'fl-05-controller-added');
    note(`[misc] controllers ${JSON.stringify(await probe.docGet('/stage/controller_order'))}`);

    // Connection dialog: name prompt.
    await palette(page, 'Connection').catch(() => undefined);
    await page.waitForTimeout(600);
    await shot(page, 'fl-06-connection-dialog');
    const session = await probe.call('session.list', {}).catch((e: unknown) => String(e));
    note(`[misc] sessions: ${JSON.stringify(session).slice(0, 600)}`);
    note(`[misc] page errors: ${JSON.stringify(errors)}`);
  });
});
