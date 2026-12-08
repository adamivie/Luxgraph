import { produce } from 'immer';
import { describe, expect, it } from 'vitest';

import { type ControllerSummaryInfo, type PixelAddrInfo, type SeenColor } from '@/gen/proto';

import { readStage } from '../stage/read';
import {
  moveRun,
  patchProp,
  patchRun,
  portPosition,
  setPortAlignment,
  setPortField,
  setSplitPixels,
  setStartAddress,
  unpatchRun,
} from './commands';
import {
  addressReadout,
  colorOrderChoices,
  colorOrderText,
  colorOrderWizard,
  type ColorOrderWizardState,
  controllerPatchModels,
  controllerProtocol,
  effectiveOrder,
  findReadout,
  installerCsv,
  installerRows,
  orderFromAnswers,
  parseFindQuery,
  portChannels,
  portStrip,
  stringNodeCount,
  universeLayout,
  universeRows,
} from './view';

const raw = {
  props: {
    roof: { id: 'roof', name: 'Roofline', model: { type: 'Line', nodes: 300, strings: 1, length_m: 9 } },
    mat: {
      id: 'mat',
      name: 'Garage matrix',
      model: {
        type: 'Matrix',
        layout: { strings: 2, nodes_per_string: 256, strands_per_string: 8 },
        orientation: 'Horizontal',
        start: 'BottomLeft',
        zigzag: true,
        size_m: [3.2, 1.6],
        pitch_m: null,
      },
    },
  },
  emitter_order: [{ Prop: 'roof' }, { Prop: 'mat' }],
  controllers: {
    f16: {
      id: 'f16',
      name: 'Falcon F16',
      transport: { Udp: { ip: '10.0.1.50', port: null } },
      output: { protocol: { type: 'Sacn', layout: { split_pixels: false, port_alignment: 'continue' } } },
      ports: [
        {
          index: 0,
          ic: 'ws2811',
          null_pixels_start: 1,
          max_pixels: 600,
          runs: [
            { String: { emitter: { Prop: 'roof' }, string: 0, nodes: null, mirror: false } },
            { Gap: { nodes: 10 } },
            {
              String: {
                emitter: { Prop: 'mat' },
                string: 0,
                nodes: null,
                mirror: false,
                start: { kind: 'pin', universe: 5, channel: 1 },
              },
            },
          ],
        },
        { index: 1, ic: 'sk6812_rgbw', color_order: { Custom: ['G', 'R', 'B', 'W'] }, runs: [] },
      ],
    },
    wled: {
      id: 'wled',
      name: 'WLED garage',
      transport: { Udp: { ip: '10.0.1.60', port: 4048 } },
      output: { protocol: { type: 'Ddp' } },
      ports: [{ index: 0, ic: 'ws2812b', addressing: 'PortNative', runs: [] }],
    },
  },
  controller_order: ['f16', 'wled'],
};

const doc = readStage(raw).doc;
const f16 = doc.controllers['f16'];
const wled = doc.controllers['wled'];
if (f16 === undefined || wled === undefined) throw new Error('fixture controllers missing');
const port0 = f16.ports[0];
const port1 = f16.ports[1];
if (port0 === undefined || port1 === undefined) throw new Error('fixture ports missing');

const summary: ControllerSummaryInfo = {
  controller: 'f16',
  name: 'Falcon F16',
  universes: [1, 5],
  pixels: 556,
  channels: 1668,
  ports: [
    {
      port: 0,
      pixels: 556,
      first: { universe: 1, channel: 4, len: 3, component0: 0 },
      last: { universe: 5, channel: 768, len: 3, component0: 0 },
      runs: [
        {
          index: 0,
          kind: 'string',
          prop: 'roof',
          prop_name: 'Roofline',
          string: 0,
          nodes: 300,
          first: { universe: 1, channel: 4, len: 3, component0: 0 },
          last: { universe: 2, channel: 393, len: 3, component0: 0 },
          byte_first: null,
          byte_last: null,
          start: { kind: 'auto' },
          status: 'ok',
        },
        {
          index: 1,
          kind: 'gap',
          prop: null,
          prop_name: null,
          string: null,
          nodes: 10,
          first: null,
          last: null,
          byte_first: null,
          byte_last: null,
          start: { kind: 'auto' },
          status: 'ok',
        },
        {
          index: 2,
          kind: 'string',
          prop: 'mat',
          prop_name: 'Garage matrix',
          string: 0,
          nodes: 256,
          first: { universe: 5, channel: 1, len: 3, component0: 0 },
          last: { universe: 6, channel: 258, len: 3, component0: 0 },
          byte_first: null,
          byte_last: null,
          start: { kind: 'pin', universe: 5, channel: 1 },
          status: 'overlaps',
        },
      ],
    },
    { port: 1, pixels: 0, first: null, last: null, runs: [] },
  ],
  universe_use: [
    {
      universe: 2,
      channels: 393,
      spans: [{ first_channel: 1, len: 393, prop: 'roof', first_pixel: 170, conflict: false }],
    },
    {
      universe: 1,
      channels: 512,
      spans: [
        { first_channel: 4, len: 510, prop: 'roof', first_pixel: 0, conflict: false },
        { first_channel: 1, len: 3, prop: 'mat', first_pixel: 300, conflict: true },
      ],
    },
  ],
};

describe('controllers', () => {
  it('reads protocol, layout and colour orders', () => {
    expect(controllerProtocol(f16)).toBe('sacn');
    expect(controllerProtocol(wled)).toBe('ddp');
    expect(universeLayout(f16)).toEqual({
      channelsPerUniverse: 512,
      splitPixels: false,
      rgbPixelsPerUniverse: null,
      rgbwPixelsPerUniverse: null,
      portAlignment: 'continue',
    });
    expect(universeLayout(wled)).toBeNull();
    expect(effectiveOrder(port0)).toBe('RGB');
    expect(effectiveOrder(port1)).toBe('GRBW');
    expect(colorOrderText('Grb')).toBe('GRB');
    expect(portChannels(port0)).toBe(3);
    expect(portChannels(port1)).toBe(4);
    expect(colorOrderChoices(3)).toHaveLength(6);
    expect(colorOrderChoices(4)).toHaveLength(24);
    expect(new Set(colorOrderChoices(4).map((c) => c.value)).size).toBe(24);
  });

  it('splits strings by node count', () => {
    const mat = doc.props['mat'];
    if (mat === undefined) throw new Error('mat');
    expect(stringNodeCount(mat.model, 0)).toBe(256);
    expect(stringNodeCount(mat.model, 1)).toBe(256);
    expect(stringNodeCount(mat.model, 2)).toBe(0);
    expect(stringNodeCount({ type: 'Line', nodes: 10, strings: 3, length_m: 1, spacing: 'Centers' }, 2)).toBe(4);
  });
});

describe('portStrip', () => {
  it('draws null pixels, runs and gaps in wire order with derived ranges', () => {
    const s = portStrip(doc, f16, port0, summary);
    expect(s.label).toBe('Port 1');
    expect(s.segments.map((x) => x.kind)).toEqual(['null', 'run', 'gap', 'run']);
    expect(s.totalNodes).toBe(1 + 300 + 10 + 256);
    expect(s.capacity).toBe(600);
    expect(s.overflow).toBe(0);
    expect(s.nearCapacity).toBe(true);
    const mat = s.segments[3];
    if (mat?.kind !== 'run') throw new Error('expected a run');
    expect(mat.status).toBe('overlaps');
    expect(mat.start).toEqual({ kind: 'pin', universe: 5, channel: 1 });
    expect(mat.range?.first?.universe).toBe(5);
    expect(mat.swatch).toBe(1);
  });

  it('predicts without a summary and marks overflow', () => {
    const small = { ...port0, max_pixels: 400 };
    const s = portStrip(doc, f16, small, null);
    expect(s.overflow).toBe(567 - 400);
    const roof = s.segments[1];
    expect(roof?.kind === 'run' && roof.range === null && roof.status === 'ok').toBe(true);
    const off = portStrip(doc, { ...f16, enabled: false }, port0, null).segments[1];
    expect(off?.kind === 'run' && off.status).toBe('disabled');
  });

  it('builds one model per controller in controller order', () => {
    const m = controllerPatchModels(doc, [summary], new Map());
    expect(m.map((c) => c.controller.id)).toEqual(['f16', 'wled']);
    expect(m[0]?.strips).toHaveLength(2);
    expect(m[1]?.summary).toBeNull();
  });
});

describe('universeRows', () => {
  it('sorts universes and spans and counts conflicts', () => {
    const rows = universeRows(summary);
    expect(rows.map((r) => r.universe)).toEqual([1, 2]);
    expect(rows[0]?.spans.map((s) => s.first_channel)).toEqual([1, 4]);
    expect(rows[0]?.conflicts).toBe(1);
    expect(rows[1]?.conflicts).toBe(0);
  });
});

describe('readouts', () => {
  const addr: PixelAddrInfo = {
    pixel: 436,
    prop: 'mat',
    prop_name: 'Garage matrix',
    prop_node: 136,
    controller: 'f16',
    controller_name: 'Falcon F16',
    port: 2,
    node: 400,
    parts: [{ universe: 3, channel: 409, len: 3, component0: 0 }],
    byte: null,
    bytes_per_px: 3,
    order: 'GRB',
  };

  it('formats the click-to-address readout of 09 C.4', () => {
    expect(addressReadout(addr, { propPixels: 512, nativeXy: [8, 4] })).toBe(
      'Garage matrix · pixel 137 of 512 · column 9, row 5 → Falcon F16 · port 3 · U3 ch 409–411 · wire order G R B',
    );
  });

  it('reads byte streams and split pixels', () => {
    expect(addressReadout({ ...addr, parts: [], byte: 1230 }, { propPixels: 0, nativeXy: null })).toBe(
      'Garage matrix · pixel 137 → Falcon F16 · port 3 · byte 1,231 · wire order G R B',
    );
    expect(
      addressReadout(
        {
          ...addr,
          parts: [
            { universe: 3, channel: 511, len: 2, component0: 0 },
            { universe: 4, channel: 1, len: 1, component0: 2 },
          ],
        },
        { propPixels: 512, nativeXy: null },
      ),
    ).toContain('U3 ch 511–512 + U4 ch 1 ·');
  });

  it('formats find results', () => {
    expect(findReadout({ epoch: 1, unused: true }, doc)).toBe('Nothing is patched at this address');
    expect(
      findReadout(
        {
          epoch: 1,
          unused: false,
          pixel: 436,
          prop: 'mat',
          controller: 'f16',
          port: 0,
          component: 'G',
          wire_order: 'GRB',
        },
        doc,
        136,
      ),
    ).toBe('Garage matrix · pixel 137 · component G (wire order G R B) · Falcon F16 port 1');
  });

  it('parses find queries', () => {
    expect(parseFindQuery('U12.301', null)).toEqual({
      ok: true,
      query: { kind: 'universe', universe: 12, channel: 301 },
    });
    expect(parseFindQuery(' 12 301 ', null)).toEqual({
      ok: true,
      query: { kind: 'universe', universe: 12, channel: 301 },
    });
    expect(parseFindQuery('byte 1,231', 'wled')).toEqual({
      ok: true,
      query: { kind: 'byte', controller: 'wled', byte: 1230 },
    });
    expect(parseFindQuery('byte 5', null).ok).toBe(false);
    expect(parseFindQuery('U1.513', null)).toEqual({ ok: false, error: 'Channels run from 1 to 512.' });
    expect(parseFindQuery('hello', null).ok).toBe(false);
  });
});

describe('installer sheet', () => {
  it('lists each port run with addresses, IC, order and notes', () => {
    const rows = installerRows(doc, 'f16', summary);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toEqual({
      port: 1,
      run: 1,
      prop: 'Roofline',
      string: 1,
      pixels: 300,
      startAddress: 'U1.4',
      endAddress: 'U2.395',
      ic: 'WS2811',
      colorOrder: 'R G B',
      nullPixels: '1 / 0',
      notes: '',
    });
    expect(rows[1]?.prop).toBe('(gap)');
    expect(rows[2]?.notes).toBe('Pinned at U5.1; Overlaps an earlier run: not sent');
    expect(installerRows(doc, 'missing', summary)).toEqual([]);
  });

  it('writes RFC 4180 CSV with CRLF and quoted, injection-safe fields', () => {
    const csv = installerCsv([
      {
        port: 1,
        run: 1,
        prop: 'Arch "big", left',
        string: null,
        pixels: 50,
        startAddress: 'U1.1',
        endAddress: 'U1.150',
        ic: 'WS2811',
        colorOrder: 'R G B',
        nullPixels: '0 / 0',
        notes: '=HYPERLINK("x")',
      },
    ]);
    const lines = csv.split('\r\n');
    expect(lines).toHaveLength(3);
    expect(lines[2]).toBe('');
    expect(lines[0]?.startsWith('"Port","Run","Prop"')).toBe(true);
    expect(lines[1]).toBe(
      '"1","1","Arch ""big"", left","","50","U1.1","U1.150","WS2811","R G B","0 / 0","\'=HYPERLINK(""x"")"',
    );
  });
});

describe('colour-order wizard', () => {
  const SEEN: Readonly<Record<string, SeenColor>> = { R: 'red', G: 'green', B: 'blue', W: 'white' };
  const perms = (xs: string[]): string[][] =>
    xs.length <= 1 ? [xs] : xs.flatMap((x, i) => perms([...xs.slice(0, i), ...xs.slice(i + 1)]).map((p) => [x, ...p]));

  function run(order: string[]): ColorOrderWizardState {
    let s: ColorOrderWizardState = colorOrderWizard({ step: 'idle' }, { t: 'start', bytes: order.length as 3 | 4 });
    for (const l of order) {
      const seen = SEEN[l];
      if (seen === undefined) throw new Error(l);
      s = colorOrderWizard(s, { t: 'answer', seen });
    }
    return s;
  }

  it('derives every RGB and RGBW order (6 + 24 truth table)', () => {
    const all = [...perms(['R', 'G', 'B']), ...perms(['R', 'G', 'B', 'W'])];
    expect(all).toHaveLength(30);
    for (const order of all)
      expect(run(order)).toEqual({ step: 'ready', answers: order.map((l) => SEEN[l]), order: order.join('') });
  });

  it('never yields an order for non-permutations', () => {
    expect(orderFromAnswers(['red', 'red', 'blue'], 3).ok).toBe(false);
    expect(orderFromAnswers(['red', 'nothing', 'blue'], 3).ok).toBe(false);
    expect(orderFromAnswers(['red', 'white', 'blue'], 3).ok).toBe(false);
    expect(orderFromAnswers(['red', 'green'], 3).ok).toBe(false);
    const bad = run(['R', 'R', 'B']);
    expect(bad.step).toBe('invalid');
    expect(colorOrderWizard(bad, { t: 'applied' })).toBe(bad);
    expect(colorOrderWizard(bad, { t: 'restart' })).toEqual({ step: 'asking', byte: 0, bytes: 3, answers: [] });
  });

  it('steps byte by byte, applies only when ready and cancels to idle', () => {
    let s = colorOrderWizard({ step: 'idle' }, { t: 'start', bytes: 3 });
    s = colorOrderWizard(s, { t: 'answer', seen: 'green' });
    expect(s).toEqual({ step: 'asking', byte: 1, bytes: 3, answers: ['green'] });
    expect(colorOrderWizard(s, { t: 'applied' })).toBe(s);
    expect(colorOrderWizard(s, { t: 'cancel' })).toEqual({ step: 'idle' });
    const ready = run(['G', 'R', 'B']);
    expect(colorOrderWizard(ready, { t: 'applied' })).toEqual({ step: 'applied', order: 'GRB' });
    expect(colorOrderWizard({ step: 'idle' }, { t: 'answer', seen: 'red' })).toEqual({ step: 'idle' });
  });
});

describe('patch commands', () => {
  const draftOf = () => structuredClone({ stage: raw }) as unknown as Record<string, unknown>;
  interface DraftShape {
    stage: { controllers: Record<string, { ports: { runs?: unknown[] }[] }> };
  }
  const runsOf = (d: unknown, c: string, pos: number): unknown[] => {
    const ctl = (d as DraftShape).stage.controllers[c];
    return ctl?.ports[pos]?.runs ?? [];
  };

  it('maps physical port numbers to array positions', () => {
    expect(portPosition([{ index: 3 }, { index: 1 }], 1)).toBe(1);
    expect(portPosition([{}, {}], 1)).toBe(1);
    expect(portPosition([{ index: 4 }], 0)).toBe(-1);
  });

  it('patches a prop string per run and predicts the insert', () => {
    const e = patchProp('mat', [0, 1], { controller: 'f16', port: 1, index: 0 });
    expect(e.commands).toEqual([
      {
        kind: 'stage',
        args: {
          op: 'patch_run',
          controller: 'f16',
          port: 1,
          index: 0,
          run: { String: { emitter: { Prop: 'mat' }, string: 0, nodes: null, mirror: false, start: { kind: 'auto' } } },
        },
      },
      {
        kind: 'stage',
        args: {
          op: 'patch_run',
          controller: 'f16',
          port: 1,
          index: 1,
          run: { String: { emitter: { Prop: 'mat' }, string: 1, nodes: null, mirror: false, start: { kind: 'auto' } } },
        },
      },
    ]);
    const next = produce(draftOf(), (d) => {
      e.predict(d);
    });
    expect(runsOf(next, 'f16', 1)).toHaveLength(2);
    const gap = produce(draftOf(), (d) => {
      patchRun({ Gap: { nodes: 4 } }, { controller: 'f16', port: 0, index: 99 }).predict(d);
    });
    expect(runsOf(gap, 'f16', 0)[3]).toEqual({ Gap: { nodes: 4 } });
  });

  it('moves runs with the post-removal index, unpatches and sets starts', () => {
    const moved = produce(draftOf(), (d) => {
      moveRun({ controller: 'f16', port: 0, index: 0 }, { controller: 'f16', port: 0, index: 2 }).predict(d);
    });
    expect(runsOf(moved, 'f16', 0).map((r) => Object.keys(r as object)[0])).toEqual(['Gap', 'String', 'String']);
    expect((runsOf(moved, 'f16', 0)[2] as { String: { emitter: { Prop: string } } }).String.emitter.Prop).toBe('roof');
    const across = produce(draftOf(), (d) => {
      moveRun({ controller: 'f16', port: 0, index: 2 }, { controller: 'wled', port: 0, index: 0 }).predict(d);
    });
    expect(runsOf(across, 'f16', 0)).toHaveLength(2);
    expect(runsOf(across, 'wled', 0)).toHaveLength(1);
    const un = produce(draftOf(), (d) => {
      unpatchRun({ controller: 'f16', port: 0, index: 1 }).predict(d);
    });
    expect(runsOf(un, 'f16', 0)).toHaveLength(2);
    const pin = setStartAddress({ controller: 'f16', port: 0, index: 0 }, { kind: 'pin', universe: 7, channel: 1 });
    expect(pin.commands[0]).toEqual({
      kind: 'stage',
      args: {
        op: 'set_start_address',
        run: { controller: 'f16', port: 0, index: 0 },
        start: { kind: 'pin', universe: 7, channel: 1 },
      },
    });
    const pinned = produce(draftOf(), (d) => {
      pin.predict(d);
    });
    expect((runsOf(pinned, 'f16', 0)[0] as { String: { start: unknown } }).String.start).toEqual({
      kind: 'pin',
      universe: 7,
      channel: 1,
    });
  });

  it('writes layout toggles and port fields at the engine paths', () => {
    expect(setPortAlignment('f16', true).commands[0]).toEqual({
      kind: 'set',
      args: { path: '/stage/controllers/f16/output/protocol/layout/port_alignment', value: 'new_universe' },
    });
    expect(setSplitPixels('f16', true).commands[0]).toEqual({
      kind: 'set',
      args: { path: '/stage/controllers/f16/output/protocol/layout/split_pixels', value: true },
    });
    const split = produce(draftOf(), (d) => {
      setSplitPixels('f16', true).predict(d);
    });
    expect(
      (split as { stage: { controllers: { f16: { output: { protocol: { layout: unknown } } } } } }).stage.controllers
        .f16.output.protocol.layout,
    ).toEqual({ split_pixels: true, port_alignment: 'continue' });
    const e = setPortField(f16, 1, 'output/brightness', 0.8);
    expect(e?.commands[0]).toEqual({
      kind: 'set',
      args: { path: '/stage/controllers/f16/ports/1/output/brightness', value: 0.8 },
    });
    const bright = produce(draftOf(), (d) => {
      e?.predict(d);
    });
    expect(
      (bright as { stage: { controllers: { f16: { ports: { output?: unknown }[] } } } }).stage.controllers.f16.ports[1]
        ?.output,
    ).toEqual({ brightness: 0.8 });
    expect(setPortField(f16, 9, 'reverse', true)).toBeNull();
  });
});
