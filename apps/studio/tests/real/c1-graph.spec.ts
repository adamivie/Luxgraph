import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { type Browser, type Locator, type Page } from '@playwright/test';

import { FIRST_LIGHT_PIXELS, GPU_WANTED } from './fixtures/engine';
import { type EngineProbe, sumRange } from './fixtures/probe';
import { expect, openStudio, palette, test, trackErrors } from './fixtures/test';

/**
 * M1c-C1 flows on the real engine (docs/dev/M1c-C1.md §6), every step checked on the engine
 * (`doc.get`, the decoded master pixel stream, the Studio's own WebSocket frames) and on disk:
 *
 * 1. X1: inside an inline subgraph, a node added from the palette lands wired (one command at
 *    the subgraph path), its thumbnail goes live through an `at`-addressed `node_tap`, and
 *    undo/redo walk the edit.
 * 2. X2: Materialize on a converter glyph turns the compiler's hidden Field-to-texture node
 *    into a real node with the hidden converter's id, so its state carries over: the output
 *    never drops a frame, and one undo entry takes it back.
 * 3. X4: a node preset saved from the inspector lands in the project document and on disk,
 *    reaches a second Studio live, survives a reopen and recalls its values.
 * 4. X5: the perf overlay shows per-node cost badges from `telemetry_frames`, on the CPU and the
 *    GPU backend (GPU time measured, or "GPU —" with the reason when the adapter cannot time).
 * 5. X7: two Studios on one graph instance both get live thumbnails (a per-session budget).
 * 6. Dev 12: removing a track whose clip thumbnail is open ends that track tap with
 *    `stream.closed` (target_removed, naming the track); the Studio drops the tile and does not
 *    reopen it.
 * 7. Polish: Perform strips share one fader height.
 *
 * Owner: integration (M1c-C1).
 */

type Rec = Record<string, unknown>;

/** First Light's "Rainbow chase" graph, its nodes and its track (examples/first-light). */
const G = '01JFG000000000000000GR0001';
const RAINBOW = '01JFG000000000000000ND0001';
const CHASE = '01JFG000000000000000ND0002';
const BLEND = '01JFG000000000000000ND0003';
const OUT = '01JFG000000000000000ND0004';
/** Neon Garden's Projector track (two clips; examples/neon-garden). */
const PROJECTOR = '01JNG000000000000000TR0002';
const nodePath = (node: string, rest = ''): string => `/graphs/${G}/nodes/${node}${rest}`;
/** A 26-character Crockford id (`EntityId`) from a two-letter tag and a number. */
const ulid = (tag: string, n: number): string => `01JC1X${'0'.repeat(14)}${tag}${String(n).padStart(4, '0')}`;

const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});

const canvasOf = (page: Page): Locator => page.getByRole('application', { name: /^Graph / });
const card = (page: Page, name: string): Locator =>
  page.locator(`[aria-roledescription="node"][aria-label^="${name},"]`);
const inspector = (page: Page): Locator => page.getByRole('region', { name: 'Right panels' });
const thumbOf = (page: Page, name: string): Locator => card(page, name).getByRole('img', { name: /preview/ });

async function selectNode(page: Page, name: string): Promise<void> {
  const c = card(page, name);
  await c.click({ position: { x: 24, y: 6 } });
  await expect(c).toHaveAttribute('aria-label', /, selected/);
  await expect(page.getByRole('textbox', { name: 'Node label' })).toBeVisible();
}

/** Drags a wire from one port to another in small steps (the canvas classifies the drop live). */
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

async function docValue(probe: EngineProbe, path: string): Promise<unknown> {
  try {
    return await probe.docGet(path);
  } catch {
    return null;
  }
}

async function nodeIds(probe: EngineProbe): Promise<string[]> {
  return Object.keys(rec(await probe.docGet(`/graphs/${G}/nodes`)));
}

/** Every edge (an object with `from` and `to` node refs) anywhere under `v`, as `a→b`. */
function edgesIn(v: unknown, out: string[] = []): string[] {
  if (Array.isArray(v)) {
    for (const x of v) edgesIn(x, out);
    return out;
  }
  const r = rec(v);
  const from = rec(r['from'])['node'];
  const to = rec(r['to'])['node'];
  if (typeof from === 'string' && typeof to === 'string') out.push(`${from}→${to}`);
  for (const x of Object.values(r)) if (typeof x === 'object' && x !== null) edgesIn(x, out);
  return out;
}

/** Sum over the roofline's pixels (the first 300): only "Rainbow chase" lights them. */
const roofSum = (probe: EngineProbe): number | null => {
  const f = probe.frame;
  return f?.count === FIRST_LIGHT_PIXELS ? sumRange(f, 0, 300) : null;
};

/** Opens First Light's "Rainbow chase" track graph from Perform (track pick → Content). */
async function openTrackGraph(page: Page): Promise<void> {
  await page.keyboard.press('Control+3');
  await page
    .getByRole('region', { name: 'Tracks' })
    .getByRole('button', { name: /^Rainbow chase/ })
    .click();
  await page.keyboard.press('Control+2');
  await expect(canvasOf(page)).toBeVisible();
}

/** A second Studio window (its own browser context, so its own engine session). */
async function secondStudio(browser: Browser, engine: { readonly url: string }): Promise<Page> {
  const context = await browser.newContext();
  const page = await context.newPage();
  await openStudio(page, engine);
  return page;
}

/** The `stream.closed` notifications a page receives, as their params. */
function watchClosed(page: Page): () => Rec[] {
  const seen: Rec[] = [];
  page.on('websocket', (ws) => {
    ws.on('framereceived', (f) => {
      if (typeof f.payload !== 'string' || !f.payload.includes('stream.closed')) return;
      try {
        const m = rec(JSON.parse(f.payload));
        if (m['method'] === 'stream.closed') seen.push(rec(m['params']));
      } catch {
        // Not JSON-RPC text: ignore.
      }
    });
  });
  return () => [...seen];
}

/** Track ids of the `tap: "track"` pixels streams a page opens. */
function watchTrackTapOpens(page: Page): () => string[] {
  const seen: string[] = [];
  page.on('websocket', (ws) => {
    ws.on('framesent', (f) => {
      if (typeof f.payload !== 'string' || !f.payload.includes('stream.open')) return;
      try {
        const p = rec(rec(rec(JSON.parse(f.payload))['params'])['params']);
        if (p['tap'] === 'track' && typeof p['track_id'] === 'string') seen.push(p['track_id']);
      } catch {
        // Not JSON-RPC text: ignore.
      }
    });
  });
  return () => [...seen];
}

test.describe.configure({ timeout: 180_000 });

test('X1: add and wire a node inside an inline subgraph; its thumbnail is live; undo/redo', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);

  // Group Chase into an inline subgraph and enter it.
  await selectNode(page, 'Chase');
  await canvasOf(page).focus();
  await page.keyboard.press('Control+g');
  await expect.poll(() => nodeIds(probe), { message: 'Chase moved into a host node' }).not.toContain(CHASE);
  const host = (await nodeIds(probe)).find((id) => ![RAINBOW, BLEND, OUT].includes(id)) ?? '';
  expect(host).not.toBe('');
  const hostCard = page.locator(`[aria-roledescription="node"][data-node="${host}"]`);
  await hostCard.click({ position: { x: 24, y: 6 } });
  await canvasOf(page).focus();
  await page.keyboard.press('Enter');
  const path = page.getByRole('navigation', { name: 'Graph path' });
  await expect(path.getByRole('button', { name: /\(subgraph\)$/ })).toHaveAttribute('aria-current', 'page');

  // Thumbnails inside the subgraph: `node_tap` with `at` (X1).
  await expect(thumbOf(page, 'Chase')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });

  // Palette → Hue shift with Chase selected: one history entry adds the node at the subgraph's
  // path and wires it from Chase there, as on the top level (an unwired add would be E0103).
  const chase = (await card(page, 'Chase').getAttribute('data-node')) ?? '';
  await selectNode(page, 'Chase');
  await canvasOf(page).focus();
  await page.keyboard.press('Tab');
  const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
  await pal.getByRole('combobox', { name: 'Search nodes' }).fill('hue shift');
  await expect(page.locator('[data-ghost="lux.fx.hue_shift@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(pal).toHaveCount(0);
  await expect(card(page, 'Hue shift')).toBeVisible();
  const hue = (await card(page, 'Hue shift').getAttribute('data-node')) ?? '';
  expect(hue).not.toBe('');
  const inner = async (): Promise<string> => JSON.stringify(await docValue(probe, nodePath(host)));
  const wired = async (): Promise<boolean> =>
    edgesIn(await docValue(probe, nodePath(host))).some((e) => e.startsWith(chase) && e.endsWith(`→${hue}`));
  await expect.poll(inner, { message: 'the new node lands inside the subgraph' }).toContain('lux.fx.hue_shift@1');
  expect(await nodeIds(probe)).not.toContain(hue);
  await expect.poll(wired, { message: 'the new node is wired from Chase inside the subgraph' }).toBe(true);
  await expect(thumbOf(page, 'Hue shift')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });

  // A wire by pointer inside the subgraph (one `connect` there): add Invert (the palette may wire
  // it from the selection), then drag a wire into it from the other card; undo and redo walk that
  // wire alone.
  const history = page.getByRole('region', { name: 'Bottom panels' });
  const undo = history.getByRole('button', { name: 'Undo', exact: true });
  const redo = history.getByRole('button', { name: 'Redo', exact: true });
  await canvasOf(page).focus();
  await page.keyboard.press('Tab');
  await pal.getByRole('combobox', { name: 'Search nodes' }).fill('invert');
  await expect(page.locator('[data-ghost="lux.fx.invert@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(pal).toHaveCount(0);
  await expect(card(page, 'Invert')).toBeVisible();
  const inv = (await card(page, 'Invert').getAttribute('data-node')) ?? '';
  expect(inv).not.toBe('');
  const edgeInto = async (from: string): Promise<boolean> =>
    edgesIn(await docValue(probe, nodePath(host))).includes(`${from}→${inv}`);
  const src = (await edgeInto(hue)) ? chase : hue;
  const dragged = (): Promise<boolean> => edgeInto(src);
  expect(await dragged()).toBe(false);
  // Fit with the minimap hidden, so both ports are on screen and not under the minimap.
  await page.getByRole('button', { name: 'Map', exact: true }).click();
  await page.getByRole('button', { name: 'Fit', exact: true }).click();
  await dragWire(page, page.locator(`[data-port="${src}|out|out"]`), page.locator(`[data-port="${inv}|in|in"]`));
  await expect.poll(dragged, { message: 'the pointer wire lands inside the subgraph' }).toBe(true);
  await undo.click();
  await expect.poll(dragged, { message: 'undo removes the pointer wire' }).toBe(false);
  await expect(card(page, 'Invert')).toBeVisible();
  await redo.click();
  await expect.poll(dragged, { message: 'redo restores the pointer wire' }).toBe(true);
  // Back out the pointer wire and Invert, so the history ends at Hue shift.
  await undo.click();
  await expect.poll(dragged, { message: 'undo removes the pointer wire again' }).toBe(false);
  await undo.click();
  await expect(card(page, 'Invert')).toHaveCount(0);

  // One undo walks back the node and its wire together; redo brings both back.
  await undo.click();
  await expect.poll(inner, { message: 'one undo removes the node and its wire' }).not.toContain('lux.fx.hue_shift@1');
  await expect(card(page, 'Hue shift')).toHaveCount(0);
  await redo.click();
  await expect.poll(inner, { message: 'redo restores the node' }).toContain('lux.fx.hue_shift@1');
  await expect.poll(wired, { message: 'redo restores the wire' }).toBe(true);

  await expect(card(page, 'Hue shift')).toBeVisible();
  await expect(thumbOf(page, 'Hue shift')).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
  expect(errors).toEqual([]);
});

test('X2: Materialize keeps the hidden converter id (its state): no dropped frame, one undo entry', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  // Gradient (a colour field) → Project (a texture input) → Out: the compiler inserts a hidden
  // Field-to-texture node on the first wire (a Rasterize alone is applied by the input itself).
  const gradient = ulid('ND', 91);
  const project = ulid('ND', 92);
  const wire = ulid('ED', 91);
  const graphCmd = (args: Rec): Rec => ({ kind: 'graph', args: { graph: G, ...args } });
  await probe.apply([
    graphCmd({ op: 'add_node', node: { id: gradient, ty: 'lux.gen.gradient@1', label: 'Gradient', pos: [320, 520] } }),
    graphCmd({ op: 'add_node', node: { id: project, ty: 'lux.conv.project@1', label: 'Project', pos: [560, 520] } }),
    graphCmd({ op: 'disconnect', edge: '01JFG000000000000000ED0003' }),
    graphCmd({
      op: 'connect',
      edge: { id: wire, from: { node: gradient, port: { Out: 'out' } }, to: { node: project, port: { In: 'in' } } },
    }),
    graphCmd({
      op: 'connect',
      edge: {
        id: ulid('ED', 92),
        from: { node: project, port: { Out: 'out' } },
        to: { node: OUT, port: { In: 'in' } },
      },
    }),
  ]);
  await openStudio(page, engine);
  await openTrackGraph(page);
  await expect.poll(() => roofSum(probe), { message: 'the projected gradient lights the roofline' }).toBeGreaterThan(0);
  const before = await nodeIds(probe);

  // Sample the output while the converter is materialized: a restarted chain would black out.
  const samples: number[] = [];
  const timer = setInterval(() => {
    const v = roofSum(probe);
    if (v !== null) samples.push(v);
  }, 20);
  try {
    const glyph = page.getByRole('button', { name: /^Converter Field to texture on wire Gradient out → Project/ });
    await glyph.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Materialize converter' }).click();
    await expect(card(page, 'Field to texture')).toBeVisible();
    await expect
      .poll(async () => (await nodeIds(probe)).length, { message: 'a real converter node' })
      .toBe(before.length + 1);
    await page.waitForTimeout(500);
  } finally {
    clearInterval(timer);
  }
  expect(samples.length).toBeGreaterThan(10);
  expect(Math.min(...samples), 'the output never drops while the converter is materialized').toBeGreaterThan(0);

  // The node carries the hidden converter's derived id (not a fresh client id), so the
  // compiled program is node for node the same and its state carries over.
  const added = (await nodeIds(probe)).find((id) => !before.includes(id)) ?? '';
  expect(await probe.docGet(nodePath(added, '/ty'))).toBe('lux.conv.field_to_tex@1');
  expect(added.startsWith('01JC1X')).toBe(false);
  expect(edgesIn(await probe.docGet(`/graphs/${G}/edges`))).toEqual(
    expect.arrayContaining([`${gradient}→${added}`, `${added}→${project}`]),
  );

  // One undo entry: the wire and its glyph come back, the node goes.
  await page.getByRole('region', { name: 'Bottom panels' }).getByRole('button', { name: 'Undo', exact: true }).click();
  await expect.poll(() => nodeIds(probe)).toEqual(before);
  await expect(
    page.getByRole('button', { name: /^Converter Field to texture on wire Gradient out → Project/ }),
  ).toBeVisible();
  expect(errors).toEqual([]);
});

test('X4: a node preset is saved to the project, reaches a second Studio, survives a reopen and recalls', async ({
  page,
  engine,
  probe,
  browser,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);

  // Width to 0, then save it as a preset of the Chase node type.
  await selectNode(page, 'Chase');
  const width = inspector(page).getByRole('slider', { name: 'Width' });
  await width.focus();
  await width.press('Home');
  await expect.poll(() => docValue(probe, nodePath(CHASE, '/params/width'))).toBe(0);
  await inspector(page)
    .getByRole('button', { name: /^Presets/ })
    .click();
  await page.getByRole('menuitem', { name: 'Save current as preset…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Save node preset' });
  await dialog.getByRole('textbox', { name: 'Name' }).fill('Hairline');
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toHaveCount(0);
  await expect
    .poll(async () => JSON.stringify(await docValue(probe, '/project/node_presets')), {
      message: 'the preset lands in the project document',
    })
    .toContain('Hairline');

  // A second Studio sees it live, in the same menu.
  const other = await secondStudio(browser, engine);
  try {
    await openTrackGraph(other);
    await selectNode(other, 'Chase');
    await inspector(other)
      .getByRole('button', { name: /^Presets/ })
      .click();
    await expect(other.getByRole('menuitem', { name: 'Hairline', exact: true })).toBeVisible();
    await other.keyboard.press('Escape');
  } finally {
    await other.context().close();
  }

  // Width to the top, save the project: the preset is in project.json on disk.
  await width.focus();
  await width.press('End');
  await expect.poll(() => docValue(probe, nodePath(CHASE, '/params/width'))).not.toBe(0);
  await page.keyboard.press('Control+s');
  await expect(page.getByRole('button', { name: 'Project: First Light' })).toBeVisible();
  const project = readFileSync(join(engine.project, 'project.json'), 'utf8');
  expect(project).toContain('Hairline');

  // Reopen from disk; the preset is still offered and recalls width 0.
  await palette(page, 'Open project');
  const open = page.getByRole('dialog', { name: 'Open project' });
  await open.getByLabel('Project path on the engine').fill(engine.project);
  await open.getByRole('button', { name: 'Open' }).click();
  await expect(open).toHaveCount(0);
  await openTrackGraph(page);
  // (The reopen keeps the canvas selection; Escape clears it so the click selects afresh.)
  await canvasOf(page).focus();
  await page.keyboard.press('Escape');
  await selectNode(page, 'Chase');
  await inspector(page)
    .getByRole('button', { name: /^Presets/ })
    .click();
  await page.getByRole('menuitem', { name: 'Hairline', exact: true }).click();
  await expect.poll(() => docValue(probe, nodePath(CHASE, '/params/width'))).toBe(0);
  expect(errors).toEqual([]);
});

for (const gpu of ['off', GPU_WANTED] as const) {
  test.describe(`X5 perf overlay, ${gpu === 'off' ? 'CPU' : 'GPU'} backend`, () => {
    test.use({ engineOptions: { gpu } });

    test('P shows per-node cost badges from telemetry_frames', async ({ page, engine, probe }) => {
      const errors = trackErrors(page);
      const status = await probe.status();
      const onGpu = rec(status['backend'])['kind'] === 'gpu';
      test.skip(gpu !== 'off' && !onGpu, 'no GPU adapter: the engine fell back to the CPU backend');
      await openStudio(page, engine);
      await openTrackGraph(page);
      const chip = page.locator('[data-perf-toggle]');
      await expect(chip).toBeEnabled();
      await canvasOf(page).focus();
      await page.keyboard.press('p');
      await expect(chip).toHaveAttribute('aria-pressed', 'true');

      const badges = page.locator('[data-perf-badge]');
      await expect(badges.first()).toBeVisible({ timeout: 20_000 });
      const labels = async (): Promise<string[]> =>
        (await badges.evaluateAll((els) => els.map((e) => e.getAttribute('aria-label') ?? ''))).filter((l) => l !== '');
      await expect
        .poll(async () => (await labels()).length, { message: 'several nodes are timed' })
        .toBeGreaterThanOrEqual(2);
      for (const l of await labels()) expect(l).toMatch(/cost .*(ns|µs|ms) · .*%/);
      if (onGpu) {
        // Measured GPU time on some node, or "GPU —" with the adapter's reason: never a silent 0.
        await expect
          .poll(
            async () => {
              const all = await labels();
              return (
                all.some((l) => /GPU \d/.test(l)) || all.some((l) => /GPU timing (unavailable|is disabled)/.test(l))
              );
            },
            { message: 'the GPU part of the badges is honest' },
          )
          .toBe(true);
      } else {
        await expect(page.getByText('GPU —')).toHaveCount(0);
        for (const l of await labels()) expect(l).not.toMatch(/GPU/);
      }

      await chip.click();
      await expect(chip).toHaveAttribute('aria-pressed', 'false');
      await expect(badges).toHaveCount(0);
      expect(errors).toEqual([]);
    });
  });
}

test('X7: two Studios on one graph instance both get live thumbnails', async ({ page, engine, browser }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);
  const names = ['Rainbow', 'Chase', 'Chase over rainbow'];
  for (const n of names)
    await expect(thumbOf(page, n)).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
  const other = await secondStudio(browser, engine);
  try {
    await openTrackGraph(other);
    for (const n of names)
      await expect(thumbOf(other, n)).toHaveAttribute('data-thumb-state', 'live', { timeout: 20_000 });
    await expect(other.getByRole('img', { name: /engine busy/ })).toHaveCount(0);
    // The first Studio keeps its own.
    for (const n of names) await expect(thumbOf(page, n)).toHaveAttribute('data-thumb-state', 'live');
  } finally {
    await other.context().close();
  }
  expect(errors).toEqual([]);
});

test.describe('dev 12 (Neon Garden)', () => {
  test.use({ engineOptions: { example: 'neon-garden' } });

  test('removing a track with an open tap ends it with stream.closed; the Studio does not reopen it', async ({
    page,
    engine,
    probe,
  }) => {
    const errors = trackErrors(page);
    const closed = watchClosed(page);
    const opens = watchTrackTapOpens(page);
    await probe.watchLive();
    await openStudio(page, engine, 'perform', 'Neon Garden');
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    const strobe = grid.getByRole('button', { name: /Strobe bars/ });
    await expect(strobe).toBeEnabled();
    await strobe.click();
    await expect
      .poll(() => probe.session().find((t) => t['track'] === PROJECTOR)?.['playing'], { timeout: 15_000 })
      .toBe(1);
    // The playing tile reads the track through a `tap: "track"` pixels stream.
    await expect(page.getByTestId(`clip-thumb-${PROJECTOR}`)).toBeAttached();
    await expect.poll(() => opens().filter((t) => t === PROJECTOR).length, { timeout: 15_000 }).toBeGreaterThan(0);

    // Another client removes the track: the engine ends the tap (not a silent stream).
    await probe.apply([{ kind: 'mixer', args: { op: 'remove_track', track: PROJECTOR } }]);
    await expect
      .poll(() => closed().filter((c) => c['reason'] === 'target_removed').length, {
        message: 'the engine ends the tap with stream.closed (target_removed)',
        timeout: 15_000,
      })
      .toBeGreaterThan(0);
    const notice = closed().find((c) => c['reason'] === 'target_removed') ?? {};
    expect(notice['kind']).toBe('pixels');
    expect(String(notice['message'])).toMatch(/Projector.* was removed/);
    await expect(page.getByTestId(`clip-thumb-${PROJECTOR}`)).toHaveCount(0);
    // No retry loop on the removed track.
    const before = opens().filter((t) => t === PROJECTOR).length;
    await page.waitForTimeout(1500);
    expect(opens().filter((t) => t === PROJECTOR).length).toBe(before);
    expect(errors).toEqual([]);
  });
});

test('polish: Perform strips share one fader height', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  // Track and bus strips end in their opacity / level fader, the master in its intensity fader.
  const faders = page.getByRole('slider', { name: /( opacity| level|^Master intensity)$/ });
  await expect(faders.first()).toBeVisible();
  const rows = (
    await faders.evaluateAll((els) =>
      els.map((e) => ({ name: e.getAttribute('aria-label') ?? '', h: e.getBoundingClientRect().height })),
    )
  ).filter((r) => r.h > 0);
  const heights = rows.map((r) => r.h);
  expect(heights.length).toBeGreaterThanOrEqual(3);
  expect(Math.max(...heights) - Math.min(...heights), JSON.stringify(rows)).toBeLessThanOrEqual(1);
  expect(errors).toEqual([]);
});
