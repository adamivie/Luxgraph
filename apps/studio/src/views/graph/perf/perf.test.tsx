import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { type StreamSpec } from '@/net';
import {
  encodeTelemetryFrames,
  GPU_NONE,
  GpuTiming,
  type GpuTimingCode,
  kernelNode,
  type TelemetryMessage,
  type TelemetryNodeEntry,
} from '@/preview';

import { PerfBadge, samePerfBadge } from './PerfBadge';
import {
  badgeOf,
  formatNs,
  formatPct,
  GPU_UNAVAILABLE_TEXT,
  heatOf,
  parsePerfLayout,
  PerfAggregator,
  perfBadges,
  perfEdgeBadges,
  type PerfScope,
  scopeInstances,
} from './perfModel';
import { PERF_MAX_NODES, PERF_OVERLAY_PREF, PerfHub, type PerfTimers, type PerfTransport } from './perfStore';

// M1c-C1 X5 (07 §8.8 R9): EWMA α = 0.1 per (instance, node), layout/origins mapping, fused kernels,
// heat against the frame budget, GPU states, and a stream open only while the overlay is on.

const BUDGET = 16_666_666;

function message(
  nodes: readonly TelemetryNodeEntry[],
  opts: { epoch?: number; gpu?: GpuTimingCode } = {},
): TelemetryMessage {
  return {
    gpu_timing: opts.gpu ?? GpuTiming.cpuBackend,
    gpu_lag: 0,
    dropped: 0,
    frame_budget_ns: BUDGET,
    records: [
      {
        frame: 1,
        epoch: opts.epoch ?? 1,
        wake_lateness_ns: 0,
        phase_ns: [0, 0, 0, 0, 0, 0],
        arr_ns: 0,
        cpu_render_ns: 0,
        gpu_frame_ns: GPU_NONE,
        events_drained: 0,
        events_dropped: 0,
        flags: 0,
        other_nodes_ns: 0,
        nodes,
      },
    ],
  };
}

const entry = (instance: number, node: number, cpu: number, gpu = GPU_NONE): TelemetryNodeEntry => ({
  instance,
  node,
  cpu_ns: cpu,
  gpu_ns: gpu,
});

const LAYOUT = {
  epoch: 1,
  instances: [
    {
      idx: 0,
      owner: { Clip: { track: 't1', clip: 'c1', voice: 0 } },
      graph: 'g1',
      nodes: ['a', 'b', 'c', 'h', 'x'],
      kernels: [{ id: 3, nodes: [1, 2] }],
      origins: [
        { node: 'a' },
        { node: 'b' },
        { node: 'c' },
        { at: ['h'], node: 'inner' },
        { node: 'conv', edge: 'e1' },
      ],
    },
    { idx: 1, owner: { Insert: { insert: 'i1' } }, graph: 'g1', nodes: ['a'], kernels: [] },
    { idx: 2, owner: { Insert: { insert: 'i2' } }, graph: 'other', nodes: ['z'], kernels: [] },
  ],
};

const ROOT: PerfScope = { graph: 'g1', chain: [], owner: null };

function aggregator(): PerfAggregator {
  const agg = new PerfAggregator();
  agg.setLayout(parsePerfLayout(LAYOUT));
  return agg;
}

describe('perf model (07 §8.8 R9)', () => {
  it('parses the layout, defaulting origins to the node list', () => {
    const l = parsePerfLayout(LAYOUT);
    expect(l?.instances).toHaveLength(3);
    expect(l?.instances[1]?.origins).toEqual([{ at: [], node: 'a', edge: null }]);
    expect(l?.instances[0]?.kernels.get(3)).toEqual([1, 2]);
    expect(parsePerfLayout({ epoch: -1, instances: [] })).toBeNull();
    expect(parsePerfLayout(null)).toBeNull();
  });

  it('matches the clip owner whatever the key order of the engine JSON', () => {
    const l = parsePerfLayout({
      epoch: 1,
      instances: [
        { idx: 4, graph: 'g', nodes: ['a'], owner: { Clip: { clip: 'c', track: 't', voice: 0 } } },
        { idx: 5, graph: 'g', nodes: ['a'], owner: { Clip: { clip: 'c2', track: 't', voice: 0 } } },
      ],
    });
    const owner = { Clip: { track: 't', clip: 'c', voice: 0 } };
    expect(scopeInstances(l, { graph: 'g', chain: [], owner }).map((i) => i.idx)).toEqual([4]);
  });

  it('smooths with α = 0.1 and sums every instance of the graph', () => {
    const agg = aggregator();
    agg.ingest(message([entry(0, 0, 1_000_000), entry(1, 0, 500_000)]));
    expect(agg.view(ROOT).byNode.get('a')?.cpuNs).toBe(1_500_000);
    agg.ingest(message([entry(0, 0, 2_000_000), entry(1, 0, 500_000)]));
    const a = agg.view(ROOT).byNode.get('a');
    expect(a?.cpuNs).toBeCloseTo(1_100_000 + 500_000);
    expect(a?.instances).toBe(2);
    // The focused instance narrows the sum.
    const focused = agg.view({ ...ROOT, owner: { Insert: { insert: 'i1' } } });
    expect(focused.byNode.get('a')?.cpuNs).toBe(500_000);
  });

  it('decays entries missing from a frame and restarts on a new epoch', () => {
    const agg = aggregator();
    agg.ingest(message([entry(0, 0, 1_000_000)]));
    agg.ingest(message([]));
    expect(agg.view(ROOT).byNode.get('a')?.cpuNs).toBeCloseTo(900_000);
    agg.ingest(message([entry(0, 0, 50)], { epoch: 2 }));
    // The layout is of epoch 1: nothing is mapped until the new layout arrives.
    expect(agg.view(ROOT).byNode.size).toBe(0);
    agg.setLayout(parsePerfLayout({ ...LAYOUT, epoch: 2 }));
    expect(agg.view(ROOT).byNode.get('a')?.cpuNs).toBe(50);
  });

  it('shares fused kernels, routes converters to their edge and nests inner nodes on the host', () => {
    const agg = aggregator();
    agg.ingest(message([entry(0, kernelNode(3), 800), entry(0, 3, 300), entry(0, 4, 200)]));
    const v = agg.view(ROOT);
    expect(v.byNode.get('b')).toMatchObject({ cpuNs: 400, approx: true, kernel: 3 });
    expect(v.byNode.get('c')).toMatchObject({ cpuNs: 400, approx: true, kernel: 3 });
    expect(v.byNode.get('h')).toMatchObject({ cpuNs: 300, nested: true });
    expect(v.byEdge.get('e1')?.cpuNs).toBe(200);
    expect(v.byNode.has('conv')).toBe(false);
    // The converter's cost is drawn on its edge (C1 §6.8).
    expect([...perfEdgeBadges(v).keys()]).toEqual(['e1']);
    expect(perfEdgeBadges(v).get('e1')?.text).toBe('200 ns · <1 %');
    // Inside the host the inner node is its own.
    const inner = agg.view({ ...ROOT, chain: ['h'] });
    expect(inner.byNode.get('inner')).toMatchObject({ cpuNs: 300, nested: false });
    expect(inner.byNode.has('a')).toBe(false);
  });

  it('keeps GPU only when measured', () => {
    const agg = aggregator();
    agg.ingest(message([entry(0, 0, 100, 900)], { gpu: GpuTiming.measured }));
    expect(agg.view(ROOT).byNode.get('a')?.gpuNs).toBe(900);
    const cpu = aggregator();
    cpu.ingest(message([entry(0, 0, 100, 900)], { gpu: GpuTiming.unsupported }));
    expect(cpu.view(ROOT).byNode.get('a')?.gpuNs).toBeNull();
  });

  it('formats time and budget share, never clamping', () => {
    expect(formatNs(420_000)).toBe('0.42 ms');
    expect(formatNs(8_000)).toBe('8 µs');
    expect(formatNs(25_000_000)).toBe('25.0 ms');
    expect(formatPct(3.2)).toBe('3 %');
    expect(formatPct(0.2)).toBe('<1 %');
    expect(formatPct(250)).toBe('250 %');
    expect(heatOf(1, false)).toBe('cool');
    expect(heatOf(5, false)).toBe('warm');
    expect(heatOf(10, false)).toBe('hot');
    expect(heatOf(0.1, true)).toBe('hot');
  });

  it('builds badges: heat, approximation, GPU states and W0901', () => {
    const view = { gpuTiming: GpuTiming.unsupported, frameBudgetNs: BUDGET } as const;
    const p = { cpuNs: 500_000, gpuNs: null, approx: true, kernel: 3, nested: false, instances: 1 };
    const b = badgeOf(p, view, false);
    expect(b.text).toBe('≈0.50 ms · 3 %');
    expect(b.heat).toBe('warm');
    expect(b.gpu).toEqual({ kind: 'unavailable', reason: GPU_UNAVAILABLE_TEXT });
    expect(b.detail).toContain('fused kernel 3');
    const agg = aggregator();
    agg.ingest(message([entry(0, 0, 10)]));
    const badges = perfBadges(agg.view(ROOT), new Map([['a', [{ diagnostic: { code: 'W0901' } }]]]));
    expect(badges.get('a')?.heat).toBe('hot');
    expect(badgeOf(p, { gpuTiming: GpuTiming.cpuBackend, frameBudgetNs: BUDGET }, false).gpu.kind).toBe('hidden');
  });
});

describe('PerfBadge', () => {
  it('shows the value, the heat in words and "GPU —" with its reason', () => {
    const model = badgeOf(
      { cpuNs: 2_000_000, gpuNs: null, approx: false, kernel: null, nested: false, instances: 1 },
      { gpuTiming: GpuTiming.unsupported, frameBudgetNs: BUDGET },
      false,
    );
    render(<PerfBadge model={model} nodeLabel="Blur" />);
    const badge = screen.getByRole('img', { name: /Blur cost 2\.00 ms · 12 % \(high\)/ });
    expect(badge.getAttribute('data-perf-badge')).toBe('hot');
    expect(screen.getByText('GPU —').getAttribute('title')).toBe(GPU_UNAVAILABLE_TEXT);
    expect(samePerfBadge(model, { ...model })).toBe(true);
    expect(samePerfBadge(model, { ...model, text: 'x' })).toBe(false);
    expect(samePerfBadge(null, model)).toBe(false);
  });
});

function fakeTransport(): PerfTransport & {
  readonly opened: { spec: StreamSpec; released: boolean; push: (p: Uint8Array) => void }[];
  layoutCalls: number;
  pushLayout: (l: unknown) => void;
} {
  const opened: { spec: StreamSpec; released: boolean; push: (p: Uint8Array) => void }[] = [];
  const listeners = new Set<(l: unknown) => void>();
  const t = {
    opened,
    layoutCalls: 0,
    pushLayout: (l: unknown) => {
      for (const fn of listeners) fn(l);
    },
    requestLayout: () => {
      t.layoutCalls += 1;
      return Promise.resolve(LAYOUT);
    },
    onLayout: (fn: (l: unknown) => void) => {
      listeners.add(fn);
      return () => {
        listeners.delete(fn);
      };
    },
    openFrames: (spec: StreamSpec, onPayload: (p: Uint8Array) => void) => {
      const s = { spec, released: false, push: onPayload };
      opened.push(s);
      return {
        release: () => {
          s.released = true;
        },
      };
    },
  };
  return t;
}

const noTimers: PerfTimers = { setInterval: () => 1, clearInterval: () => undefined };

function memoryPrefs(): {
  get: <T>(k: string, p: (r: unknown) => T | undefined, d: T) => T;
  set: (k: string, v: unknown) => void;
  data: Map<string, unknown>;
} {
  const data = new Map<string, unknown>();
  return {
    data,
    get: <T,>(k: string, p: (r: unknown) => T | undefined, d: T): T => p(data.get(k)) ?? d,
    set: (k: string, v: unknown) => {
      data.set(k, v);
    },
  };
}

describe('PerfHub', () => {
  it('opens the stream only while on, for the graph instances, and remembers the toggle', async () => {
    const prefs = memoryPrefs();
    const hub = new PerfHub({ prefs, timers: noTimers });
    const t = fakeTransport();
    hub.attach(t, true);
    hub.setScope(ROOT);
    expect(t.layoutCalls).toBe(0);
    hub.setEnabled(true);
    expect(prefs.data.get(PERF_OVERLAY_PREF)).toBe(true);
    await Promise.resolve();
    expect(t.opened).toHaveLength(1);
    expect(t.opened[0]?.spec).toMatchObject({
      kind: 'telemetry_frames',
      rate_hz: 10,
      params: { nodes: true, instances: [0, 1], max_nodes: PERF_MAX_NODES },
    });
    t.opened[0]?.push(encodeTelemetryFrames(message([entry(0, 0, 1_000_000)])));
    hub.flush();
    expect(hub.getSnapshot().view.byNode.get('a')?.cpuNs).toBe(1_000_000);
    // A layout push that changes the instance set reopens the stream.
    t.pushLayout({ ...LAYOUT, instances: LAYOUT.instances.slice(0, 1) });
    expect(t.opened[0]?.released).toBe(true);
    expect(t.opened[1]?.spec.params).toMatchObject({ instances: [0] });
    hub.toggle();
    expect(t.opened[1]?.released).toBe(true);
    expect(hub.getSnapshot()).toMatchObject({ enabled: false });
    expect(new PerfHub({ prefs, timers: noTimers }).getSnapshot().enabled).toBe(false);
    hub.dispose();
  });

  it('stays closed without the feature', async () => {
    const hub = new PerfHub({ timers: noTimers });
    const t = fakeTransport();
    hub.attach(t, false);
    hub.setScope(ROOT);
    hub.setEnabled(true);
    await Promise.resolve();
    expect(t.layoutCalls).toBe(0);
    expect(t.opened).toHaveLength(0);
    expect(hub.getSnapshot()).toMatchObject({ enabled: true, available: false });
  });
});
