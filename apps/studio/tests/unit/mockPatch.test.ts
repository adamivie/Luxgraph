/**
 * The mock engine's 09 C.2 address model against the golden cases of 09 §8
 * (170/128 pixels per universe, split on/off, `port_alignment` both ways, pins,
 * DDP byte offsets) and the C.2/C.3 properties (auto never overlaps,
 * `find(lookup(p)) == p`), so the Output e2e scenarios run on faithful data.
 */
import { describe, expect, it } from 'vitest';

import { buildAddressMap, expandPatchCommand, MockPatchService } from '../mock-engine/mockPatch';

function line(id: string, nodes: number) {
  return { id, name: id.toUpperCase(), model: { type: 'Line', nodes, strings: 1, length_m: 1, spacing: 'Centers' } };
}

function run(prop: string, start?: unknown) {
  return {
    String: {
      emitter: { Prop: prop },
      string: 0,
      nodes: null,
      mirror: false,
      ...(start === undefined ? {} : { start }),
    },
  };
}

function docWith(opts: {
  readonly layout?: Record<string, unknown>;
  readonly ports: readonly Record<string, unknown>[];
  readonly props: readonly ReturnType<typeof line>[];
  readonly protocol?: string;
}) {
  return {
    stage: {
      props: Object.fromEntries(opts.props.map((p) => [p.id, p])),
      emitter_order: opts.props.map((p) => ({ Prop: p.id })),
      controllers: {
        c: {
          id: 'c',
          name: 'Ctl',
          transport: { Udp: { ip: '10.0.0.1', port: null } },
          output: { protocol: { type: opts.protocol ?? 'Sacn', layout: opts.layout ?? {} } },
          ports: opts.ports,
        },
      },
      controller_order: ['c'],
    },
  };
}

describe('mock address model (09 C.2)', () => {
  it('packs 170 RGB pixels per universe without splitting', () => {
    const doc = docWith({ props: [line('a', 200)], ports: [{ index: 0, ic: 'ws2811', runs: [run('a')] }] });
    const map = buildAddressMap(doc);
    expect(map.byPixel.get(169)?.parts).toEqual([{ universe: 1, channel: 508, len: 3, component0: 0 }]);
    expect(map.byPixel.get(170)?.parts).toEqual([{ universe: 2, channel: 1, len: 3, component0: 0 }]);
    expect(map.summaries[0]?.universes).toEqual([1, 2]);
  });

  it('packs 128 RGBW pixels per universe', () => {
    const doc = docWith({ props: [line('a', 130)], ports: [{ index: 0, ic: 'sk6812_rgbw', runs: [run('a')] }] });
    const map = buildAddressMap(doc);
    expect(map.byPixel.get(127)?.parts[0]).toEqual({ universe: 1, channel: 509, len: 4, component0: 0 });
    expect(map.byPixel.get(128)?.parts[0]?.universe).toBe(2);
  });

  it('splits a pixel across universes when split_pixels is on', () => {
    const doc = docWith({
      layout: { split_pixels: true },
      props: [line('a', 200)],
      ports: [{ index: 0, ic: 'ws2811', runs: [run('a')] }],
    });
    expect(buildAddressMap(doc).byPixel.get(170)?.parts).toEqual([
      { universe: 1, channel: 511, len: 2, component0: 0 },
      { universe: 2, channel: 1, len: 1, component0: 2 },
    ]);
  });

  it('starts each port on a new universe or continues, per port_alignment', () => {
    const ports = [
      { index: 0, ic: 'ws2811', runs: [run('a')] },
      { index: 1, ic: 'ws2811', runs: [run('b')] },
    ];
    const props = [line('a', 10), line('b', 10)];
    const fresh = buildAddressMap(docWith({ props, ports }));
    expect(fresh.byPixel.get(10)?.parts[0]).toEqual({ universe: 2, channel: 1, len: 3, component0: 0 });
    const cont = buildAddressMap(docWith({ props, ports, layout: { port_alignment: 'continue' } }));
    expect(cont.byPixel.get(10)?.parts[0]).toEqual({ universe: 1, channel: 31, len: 3, component0: 0 });
  });

  it('moves the cursor to pins and continues after them', () => {
    const doc = docWith({
      props: [line('a', 5), line('b', 5), line('c', 5)],
      ports: [
        { index: 0, ic: 'ws2811', runs: [run('a'), run('b', { kind: 'pin', universe: 4, channel: 7 }), run('c')] },
      ],
    });
    const map = buildAddressMap(doc);
    expect(map.byPixel.get(5)?.parts[0]?.universe).toBe(4);
    expect(map.byPixel.get(5)?.parts[0]?.channel).toBe(7);
    expect(map.byPixel.get(10)?.parts[0]?.channel).toBe(22);
  });

  it('addresses DDP ports as byte offsets', () => {
    const doc = docWith({
      protocol: 'Ddp',
      props: [line('a', 4)],
      ports: [{ index: 0, ic: 'ws2812b', addressing: 'PortNative', runs: [run('a')] }],
    });
    const map = buildAddressMap(doc);
    expect(map.byPixel.get(3)?.byte).toBe(9);
    expect(map.byPixel.get(3)?.parts).toEqual([]);
    const svc = new MockPatchService();
    expect(svc.find(doc, 1, { controller: 'c', byte: 10 })).toMatchObject({
      pixel: 3,
      component: 'R',
      wire_order: 'GRB',
    });
  });

  it('never overlaps with auto starts and round-trips find(lookup(p))', () => {
    const doc = docWith({
      props: [line('a', 333), line('b', 77)],
      ports: [
        { index: 0, ic: 'ws2811', runs: [run('a')] },
        { index: 1, ic: 'sk6812_rgbw', runs: [run('b')] },
      ],
    });
    const svc = new MockPatchService();
    expect(svc.guardrails(doc, 1).guardrails).toEqual([]);
    for (let p = 0; p < 410; p += 1) {
      const a = svc.lookup(doc, 1, { pixel: p }).addr;
      const part = a?.parts[0];
      if (part === undefined) throw new Error(`pixel ${String(p)} unaddressed`);
      expect(svc.find(doc, 1, { universe: part.universe, channel: part.channel }).pixel).toBe(p);
    }
  });

  it('raises S0806 for colliding pins with both fixes', () => {
    const doc = docWith({
      props: [line('a', 10), line('b', 10)],
      ports: [{ index: 0, ic: 'ws2811', runs: [run('a'), run('b', { kind: 'pin', universe: 1, channel: 1 })] }],
    });
    const svc = new MockPatchService();
    const g = svc.guardrails(doc, 1).guardrails;
    expect(g.map((x) => x.diagnostic.code)).toEqual(['S0806']);
    expect(g[0]?.fixes.map((f) => f.label)).toEqual(['Set all to Auto', 'Move later run to next free universe']);
    const s = svc.summary(doc, 1, { detail: true }).controllers[0];
    expect(s?.ports[0]?.runs?.[1]?.status).toBe('overlaps');
    expect(s?.universe_use[0]?.spans?.every((x) => x.conflict)).toBe(true);
    expect(svc.fix(doc, { code: 'S0806', target: g[0]?.diagnostic.target, fix: 0 }).commands).toHaveLength(1);
  });

  it('expands the patch commands', () => {
    const doc = docWith({ props: [line('a', 10)], ports: [{ index: 3, runs: [run('a')] }] });
    expect(expandPatchCommand(doc, { op: 'unpatch_run', controller: 'c', port: 3, index: 0 })).toEqual([
      { path: '/stage/controllers/c/ports/0/runs', value: [] },
    ]);
    expect(() => expandPatchCommand(doc, { op: 'unpatch_run', controller: 'c', port: 1, index: 0 })).toThrow();
    expect(expandPatchCommand(doc, { op: 'add_prop' })).toBeNull();
  });
});
