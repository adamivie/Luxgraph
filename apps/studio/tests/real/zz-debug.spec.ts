import { type Page } from '@playwright/test';

import { type EngineProbe } from './fixtures/probe';
import { expect, openStudio, test, trackErrors } from './fixtures/test';

/**
 * The node editor against the real engine (CPU backend; 07 §27.6 tests 2 and
 * 8, docs/dev/M1c-B2-node-editor.md §9):
 *
 * - test 2: a node added through the palette goes ghost → solid; wiring a
 *   `Field<Color>` output into a `Frame` input shows the ▦ (Rasterize) glyph
 *   and the engine's "required input not connected" diagnostic (E0103)
 *   clears — checked on the engine with `doc.get` and `graph.diagnostics`;
 * - test 8: with 12 visible nodes the Studio holds at most 8 `node_tap`
 *   streams (counted on the wire, and the engine refuses a probe's taps once
 *   its 8 slots are taken); a scripted pan opens and closes none; selecting a
 *   node changes the set after settle.
 *
 * Owner: panels agent.
 */

type Rec = Record<string, unknown>;

const str = (v: unknown): string => (typeof v === 'string' ? v : '');
/** The `node` of a `node_tap` stream's params. */
const nodeOf = (params: unknown): string =>
  typeof params === 'object' && params !== null ? str((params as Rec)['node']) : '';

/** A 26-character Crockford id (`EntityId`) from a two-letter tag and a number. */
const ulid = (tag: string, n: number): string => `01JPB2${'0'.repeat(14)}${tag}${String(n).padStart(4, '0')}`;

const node = (id: string, ty: string, x: number, y: number): Rec => ({ id, ty, params: {}, pos: [x, y] });

let seq = 1;
async function apply(probe: EngineProbe, args: Rec): Promise<void> {
  await probe.call('cmd.apply', { seq: seq++, commands: [{ kind: 'graph', args }] });
}

async function addGraph(probe: EngineProbe, graph: Rec): Promise<void> {
  await apply(probe, {
    op: 'add_graph',
    graph: { schema: 'luxgraph/graph@1.0.0', kind: 'Content', edges: {}, ...graph },
  });
}

async function openGraph(page: Page, name: string): Promise<void> {
  await page.keyboard.press('Control+2');
  await page.getByRole('button', { name: 'Graphs…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open graph' });
  await dialog.getByRole('combobox', { name: 'Search graphs' }).fill(name);
  await dialog
    .getByRole('option', { name: new RegExp(name) })
    .first()
    .click();
  await expect(page.getByRole('application', { name: `Graph ${name}` })).toBeVisible();
}

/**
 * Node-tap stream bookkeeping from the Studio's own WebSocket frames: `stream.open {kind:
 * "node_tap"}` requests are matched with their replies (the stream id, or an error such as
 * Busy), and only closes of those stream ids count, so pixel/meter streams never skew it.
 */
export function watchTaps(page: Page): {
  readonly opens: () => string[];
  readonly closes: () => number;
  readonly held: () => number;
} {
  const opens: string[] = [];
  const requests = new Map<unknown, string>();
  const live = new Map<number, string>();
  let closes = 0;
  const parse = (payload: string | Buffer): Rec | null => {
    if (typeof payload !== 'string') return null;
    try {
      const v: unknown = JSON.parse(payload);
      return typeof v === 'object' && v !== null ? (v as Rec) : null;
    } catch {
      return null;
    }
  };
  page.on('websocket', (ws) => {
    ws.on('framesent', (f) => {
      const m = parse(f.payload);
      if (m === null) return;
      const params = m['params'] as Rec | undefined;
      if (m['method'] === 'stream.open' && params?.['kind'] === 'node_tap') {
        const n = nodeOf(params['params']);
        opens.push(n);
        requests.set(m['id'], n);
      }
      if (m['method'] === 'stream.close') {
        const id = params?.['stream_id'];
        if (typeof id === 'number' && live.delete(id)) closes += 1;
      }
    });
    ws.on('framereceived', (f) => {
      const m = parse(f.payload);
      if (m === null || !requests.has(m['id'])) return;
      const n = requests.get(m['id']) ?? '';
      requests.delete(m['id']);
      const id = (m['result'] as Rec | undefined)?.['stream_id'];
      if (typeof id === 'number') live.set(id, n);
    });
  });
  return { opens: () => [...opens], closes: () => closes, held: () => live.size };
}

/** How many `node_tap` streams a probe can still open before the engine answers Busy. */
export async function freeTapSlots(probe: EngineProbe, graph: string, nodeId: string): Promise<number> {
  const opened: number[] = [];
  try {
    for (let i = 0; i < 9; i += 1) {
      const r = (await probe.call('stream.open', {
        kind: 'node_tap',
        rate_hz: 1,
        params: { graph, node: nodeId, port: 'out', preview: 'scalar' },
      })) as { stream_id?: number };
      if (typeof r.stream_id === 'number') opened.push(r.stream_id);
    }
  } catch (err) {
    expect(String(err)).toMatch(/Busy|-32011/);
  } finally {
    for (const id of opened) await probe.call('stream.close', { stream_id: id });
  }
  return opened.length;
}

test('07 §27.6 test 2: palette → ghost → solid; Field<Color> → Frame shows ▦ and clears E0103 on the engine', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  const graph = ulid('GR', 1);
  const source = ulid('ND', 1);
  await addGraph(probe, { id: graph, name: 'B2 source', nodes: { [source]: node(source, 'lux.gen.plasma@1', 0, 0) } });
  await openStudio(page, engine);
  await openGraph(page, 'B2 source');

  const canvas = page.getByRole('application', { name: 'Graph B2 source' });
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('blur');
  await expect(page.locator('[data-ghost="lux.fx.blur@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(palette).toHaveCount(0);
  const blur = page.locator('[aria-roledescription="node"][aria-label*="Blur"]');
  await expect(blur).toBeVisible();
  const blurId = await blur.getAttribute('data-node');
  if (blurId === null) throw new Error('the Blur card has no node id');
  expect(await probe.docGet(`/graphs/${graph}/nodes/${blurId}/ty`)).toBe('lux.fx.blur@1');

  const codes = async (): Promise<string[]> => {
    const r = (await probe.call('graph.diagnostics', { graph })) as { diagnostics?: { diagnostic: Rec }[] };
    return (r.diagnostics ?? [])
      .filter((d) => str(d.diagnostic['target']).includes(blurId))
      .map((d) => String(d.diagnostic['code']));
  };
  await expect.poll(codes, { message: 'the engine reports the unconnected Blur input' }).toContain('E0103');

  const from = page.locator(`[data-port="${source}|out|out"]`);
  const to = blur.locator('[data-port$="|in|in"]');
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (a === null || b === null) throw new Error('ports have no boxes');
  console.log('BOX', JSON.stringify(a), JSON.stringify(b));
  await page.screenshot({ path: '/tmp/claude-0/s/032335647701/scratchpad/t2-before.png' });
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 10; i += 1)
    await page.mouse.move(a.x + a.width / 2 + ((b.x - a.x) * i) / 10, a.y + a.height / 2 + ((b.y - a.y) * i) / 10);
  await page.screenshot({ path: '/tmp/claude-0/s/032335647701/scratchpad/t2-drag.png' });
  await page.mouse.up();
  await page.waitForTimeout(500);
  await page.screenshot({ path: '/tmp/claude-0/s/032335647701/scratchpad/t2-after.png' });

  const glyph = page.getByLabel(/^Converter .*Rasteri[sz]e/);
  await expect(glyph).toBeVisible();
  await expect(glyph).toContainText('▦');
  await expect.poll(codes, { message: 'E0103 clears once wired' }).not.toContain('E0103');
  const edges = (await probe.docGet(`/graphs/${graph}/edges`)) as Rec;
  expect(Object.values(edges).some((e) => ((e as Rec)['to'] as Rec)['node'] === blurId)).toBe(true);
  expect(errors).toEqual([]);
});

