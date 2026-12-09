import { describe, expect, it, vi } from 'vitest';

import { powerChip } from '../chrome/TopBar';
import {
  parsePowerMeters,
  POWER_NOTIFY_MS,
  PowerFeed,
  powerLimitingPsus,
  type PowerState,
  psuBudgetA,
  readPowerModel,
} from './power';

const meter = (psu: string, over: Record<string, unknown> = {}) => ({
  psu,
  est_a: 2,
  out_a: 2,
  gain_min: 1,
  limiting: false,
  est_w: 10,
  ...over,
});

function fakeClient() {
  const listeners = new Set<(method: string, params: unknown) => void>();
  const unsubscribe = vi.fn();
  return {
    subscribe: vi.fn(() => unsubscribe),
    onNotification: vi.fn((l: (method: string, params: unknown) => void) => {
      listeners.add(l);
      return () => listeners.delete(l);
    }),
    unsubscribe,
    emit: (method: string, params: unknown) => {
      for (const l of listeners) l(method, params);
    },
  };
}

describe('power meters', () => {
  it('parses the power entries of a meters message, normalising nulls', () => {
    expect(parsePowerMeters({ strips: [] })).toEqual([]);
    expect(parsePowerMeters('nope')).toBeNull();
    expect(parsePowerMeters({ power: 3 })).toBeNull();
    expect(
      parsePowerMeters({
        power: [meter('a', { est_a: null, gain_min: 1.5, limiting: true }), { psu: 7 }, meter('b')],
      }),
    ).toEqual([
      { psu: 'a', estA: 0, outA: 2, gainMin: 1, limiting: true, estW: 10 },
      { psu: 'b', estA: 2, outA: 2, gainMin: 1, limiting: false, estW: 10 },
    ]);
  });

  it('reads the power model and the power-limiting issues', () => {
    const model = readPowerModel({
      power: {
        psus: [
          { id: 'p1', name: 'Left', voltage_v: 5, rated_a: 40, derate: 0.8, enabled: true },
          { id: 'p2', name: '', voltage_v: 12, rated_a: 10, derate: 1, enabled: false },
          { name: 'no id' },
        ],
        zones: [{ id: 'z1', name: 'Roof', psu: 'p1', max_a: null }, { id: 'z2' }],
      },
    });
    expect(model.psus.map((p) => [p.id, p.name, p.enabled])).toEqual([
      ['p1', 'Left', true],
      ['p2', 'p2', false],
    ]);
    expect(model.zones).toEqual([{ id: 'z1', name: 'Roof', psu: 'p1', max_a: null }]);
    const [left] = model.psus;
    expect(left === undefined ? 0 : psuBudgetA(left)).toBeCloseTo(32);
    expect(readPowerModel({})).toEqual({ psus: [], zones: [] });
    expect([
      ...powerLimitingPsus({
        health_issues: [{ kind: 'power_limiting', psu: 'p1', since_ms: 1 }, { kind: 'other' }],
      }),
    ]).toEqual(['p1']);
    expect(powerLimitingPsus(null).size).toBe(0);
  });

  it('feeds React at most every 250 ms, at once when limiting changes, with the 1 s minimum gain', () => {
    const client = fakeClient();
    let now = 0;
    const feed = new PowerFeed(client, () => now);
    const seen = vi.fn();
    feed.subscribe(seen);
    const release = feed.retain();
    expect(client.subscribe).toHaveBeenCalledWith({ topic: 'meters' });
    client.emit('meters', { power: [meter('a', { gain_min: 0.9 })] });
    expect(seen).toHaveBeenCalledTimes(1);
    now = 100;
    client.emit('meters', { power: [meter('a', { gain_min: 0.5 })] });
    expect(seen).toHaveBeenCalledTimes(1);
    now = 150;
    client.emit('meters', { power: [meter('a', { gain_min: 0.8, limiting: true })] });
    expect(seen).toHaveBeenCalledTimes(2);
    expect(feed.snapshot()[0]?.minGain1s).toBe(0.5);
    now = 150 + POWER_NOTIFY_MS;
    client.emit('meters', { power: [meter('a', { gain_min: 0.8, limiting: true })] });
    expect(seen).toHaveBeenCalledTimes(3);
    // The 0.5 sample is older than a second now.
    now = 1200;
    client.emit('meters', { power: [meter('a', { gain_min: 0.8, limiting: true })] });
    expect(feed.snapshot()[0]?.minGain1s).toBe(0.8);
    release();
    expect(client.unsubscribe).toHaveBeenCalled();
    expect(feed.snapshot()).toEqual([]);
  });
});

describe('power chip', () => {
  const base: PowerState = {
    available: true,
    stale: false,
    model: {
      psus: [
        { id: 'p1', name: 'Left', voltage_v: 5, rated_a: 10, derate: 0.8, enabled: true },
        { id: 'p2', name: 'Right', voltage_v: 5, rated_a: 10, derate: 1, enabled: true },
      ],
      zones: [],
    },
    meters: [
      { psu: 'p1', estA: 4, outA: 4, gainMin: 1, limiting: false, estW: 20, minGain1s: 1 },
      { psu: 'p2', estA: 2, outA: 2, gainMin: 1, limiting: false, estW: 10, minGain1s: 1 },
    ],
    issues: new Set(),
  };

  it('is hidden without PSUs and shows the worst load otherwise', () => {
    expect(powerChip({ ...base, model: { psus: [], zones: [] }, meters: [] })).toBeNull();
    expect(powerChip(base)).toMatchObject({ state: 'ok', label: 'Power', value: '50%', lit: false });
    expect(powerChip({ ...base, stale: true })).toMatchObject({ state: 'ghost', value: '—' });
  });

  it('turns amber while a PSU limits, and on sustained limiting', () => {
    const limiting = powerChip({
      ...base,
      meters: base.meters.map((m) => (m.psu === 'p1' ? { ...m, limiting: true, gainMin: 0.6 } : m)),
    });
    expect(limiting).toMatchObject({ state: 'warn', label: 'Power limiting', lit: true });
    expect(limiting?.title).toContain('Left: limiting');
    const sustained = powerChip({ ...base, issues: new Set(['p2']) });
    expect(sustained).toMatchObject({ state: 'warn', label: 'Power limiting', lit: false });
    expect(sustained?.title).toContain('Right: sustained limiting');
  });
});
