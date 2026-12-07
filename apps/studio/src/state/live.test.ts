import { describe, expect, it } from 'vitest';

import { EngineClock } from '@/net';

import { encodeValuesPayload } from '../../tests/mock-engine/lxb1Encoder';

import { createFrameScheduler, manualRaf } from './frameScheduler';
import { LiveBus, SETTLE_EPSILON } from './liveBus';
import { SLEW_MS, TransportModel } from './transport';

function setup() {
  const raf = manualRaf();
  const scheduler = createFrameScheduler(raf);
  let t = 0;
  const bus = new LiveBus(scheduler, () => t);
  bus.setSlots({
    epoch: 1,
    slots: [
      { slot: 0, path: '/a', len: 1 },
      { slot: 1, path: '/b', len: 1 },
      { slot: 40, path: '/c', len: 1 },
    ],
  });
  raf.step();
  return {
    raf,
    scheduler,
    bus,
    setTime: (ms: number) => {
      t = ms;
    },
  };
}

const values = (entries: Parameters<typeof encodeValuesPayload>[0]) => {
  const p = encodeValuesPayload(entries);
  return [p, 0, p.length] as const;
};

describe('frame scheduler', () => {
  it('runs sync before draw, deduplicates tasks and idles without work', () => {
    const raf = manualRaf();
    const s = createFrameScheduler(raf);
    const log: string[] = [];
    const draw = () => log.push('draw');
    const sync = () => log.push('sync');
    s.schedule('draw', draw);
    s.schedule('sync', sync);
    s.schedule('sync', sync);
    raf.step();
    expect(log).toEqual(['sync', 'draw']);
    expect(raf.pending()).toBe(false);
    const stop = s.addDraw((tms) => log.push(`frame@${tms}`));
    raf.step(100);
    raf.step(200);
    stop();
    raf.step(300);
    expect(log.slice(2)).toEqual(['frame@100', 'frame@200']);
    expect(raf.pending()).toBe(false);
  });

  it('isolates a throwing task', () => {
    const raf = manualRaf();
    const s = createFrameScheduler(raf);
    const err = console.error;
    console.error = () => undefined;
    let ran = false;
    s.schedule('sync', () => {
      throw new Error('boom');
    });
    s.schedule('draw', () => {
      ran = true;
    });
    raf.step();
    console.error = err;
    expect(ran).toBe(true);
  });
});

describe('LiveBus', () => {
  it('reads values frames by slot and path and batches notifications per frame', () => {
    const { bus, raf } = setup();
    const calls: string[] = [];
    bus.subscribe(0, () => calls.push('slot0'));
    bus.subscribePath('/b', () => calls.push('/b'));
    expect(bus.read(0)).toBeNaN();
    expect(
      bus.applyValues(
        ...values([
          { slot: 0, value: 0.25 },
          { slot: 1, value: 0.5 },
        ]),
      ),
    ).toBe(2);
    expect(bus.applyValues(...values([{ slot: 0, value: 0.75 }]))).toBe(1);
    expect(calls).toEqual([]);
    raf.step();
    expect(calls).toEqual(['slot0', '/b']);
    expect(bus.read(0)).toBe(0.75);
    expect(bus.readPath('/b')).toBe(0.5);
    // Vector entries; unknown slots are ignored.
    bus.applyValues(
      ...values([
        { slot: 40, vec: [1, 0.5, 0.25, 1] },
        { slot: 99, value: 1 },
      ]),
    );
    expect([...(bus.vec.get(40) ?? [])]).toEqual([1, 0.5, 0.25, 1]);
    expect(bus.applyValues(new Uint8Array(2), 0, 2)).toBe('short');
  });

  it('a local gesture override wins until released, then settles against readback', () => {
    const { bus, raf, setTime } = setup();
    bus.applyValues(...values([{ slot: 0, value: 0.1 }]));
    bus.setLocal('/a', 0.9, 7);
    expect(bus.read(0)).toBe(0.9);
    // Stream values keep arriving underneath without moving the displayed value.
    bus.applyValues(...values([{ slot: 0, value: 0.2 }]));
    expect(bus.read(0)).toBe(0.9);
    bus.settleLocal('/a', 7, 300);
    raf.step();
    expect(bus.read(0)).toBe(0.9);
    // Readback agrees → released.
    bus.applyValues(...values([{ slot: 0, value: 0.9 + SETTLE_EPSILON / 2 }]));
    expect(bus.local.has('/a')).toBe(false);

    // Readback never agrees → released at the deadline.
    bus.setLocal('/b', 0.4, 8);
    bus.settleLocal('/b', 8, 300);
    setTime(299);
    raf.step();
    expect(bus.local.has('/b')).toBe(true);
    setTime(300);
    raf.step();
    expect(bus.local.has('/b')).toBe(false);
  });

  it('clearLocal only drops the named gesture', () => {
    const { bus } = setup();
    bus.setLocal('/a', 1, 1);
    bus.clearLocal('/a', 99);
    expect(bus.local.has('/a')).toBe(true);
    bus.clearLocal('/a', 1);
    expect(bus.local.has('/a')).toBe(false);
  });

  it('keeps overrides and path subscriptions across an epoch change that renumbers slots', () => {
    const { bus, raf } = setup();
    let n = 0;
    bus.subscribePath('/a', () => n++);
    bus.setLocal('/a', 0.6, 7);
    raf.step();
    n = 0;
    bus.setSlots({ epoch: 2, slots: [{ slot: 5, path: '/a', len: 1 }] });
    raf.step();
    expect(n).toBe(1);
    expect(bus.slotOf('/a')).toBe(5);
    expect(bus.read(5)).toBe(0.6);
    expect(bus.readPath('/b')).toBeNaN();
  });

  it('takes live.state live_slots for the current epoch only (lux-api LiveStateMsg)', () => {
    const { bus } = setup();
    expect(bus.setLiveSlots(1, [40, 1, 999, -1, 1.5])).toBe(true);
    expect(bus.isLive(40)).toBe(true);
    expect(bus.isLive(1)).toBe(true);
    expect(bus.isLive(0)).toBe(false);
    // A message from another epoch numbers slots differently: ignored.
    expect(bus.setLiveSlots(2, [0])).toBe(false);
    expect(bus.isLive(0)).toBe(false);
    expect(bus.isLive(40)).toBe(true);
    expect(bus.setLiveSlots(1, [])).toBe(true);
    expect(bus.isLive(40)).toBe(false);
  });

  it('tracks live overrides as a bitmask and reports demand transitions', () => {
    const { bus } = setup();
    bus.setLiveOverrides(['/c', '/nope']);
    expect(bus.isLive(40)).toBe(true);
    expect(bus.isLive(0)).toBe(false);
    const demand: number[] = [];
    bus.onDemand((n) => demand.push(n));
    const u1 = bus.subscribe(0, () => undefined);
    const u2 = bus.subscribePath('/a', () => undefined);
    u1();
    u2();
    u2();
    expect(demand).toEqual([1, 0]);
  });

  it('decodes meters and audio features', () => {
    const { bus } = setup();
    const m = new Uint8Array(8);
    new DataView(m.buffer).setFloat32(0, 0.5, true);
    new DataView(m.buffer).setFloat32(4, -1, true);
    expect(bus.applyMeters(m, 0, 8)).toBe(2);
    expect([...bus.meters]).toEqual([0.5, -1]);
    const a = new Uint8Array(18 + 8);
    const dv = new DataView(a.buffer);
    dv.setUint16(0, 2, true);
    dv.setFloat32(2, 0.3, true);
    dv.setFloat32(14, 128, true);
    dv.setFloat32(22, 0.75, true);
    expect(bus.applyAudio(a, 0, a.length)).toBeNull();
    expect(bus.audio.bpm).toBe(128);
    expect(bus.audio.bandCount).toBe(2);
    expect(bus.audio.bands[1]).toBe(0.75);
    expect(bus.applyAudio(a, 0, 20)).toBe('truncated');
  });
});

describe('TransportModel', () => {
  const clock = () => {
    const c = new EngineClock();
    // Engine time = local time (ms → ns).
    c.update({ t0: 0, t1: 0, serverNs: 0 });
    return c;
  };

  it('interpolates while playing and holds while stopped', () => {
    const c = clock();
    const m = new TransportModel();
    m.onSnapshot({ beat: 4, bpm: 120, playing: true, at_ns: 0 }, c, 0);
    expect(m.beatNow(c, 500)).toBeCloseTo(5); // 120 bpm = 2 beats/s
    m.onSnapshot({ beat: 8, bpm: 120, playing: false, at_ns: 2e9 }, c, 2000);
    expect(m.beatNow(c, 5000)).toBe(8);
  });

  it('slews small errors over 100 ms and snaps large ones', () => {
    const c = clock();
    const m = new TransportModel();
    m.onSnapshot({ beat: 0, bpm: 120, playing: true, at_ns: 0 }, c, 0);
    // Snapshot says we are 1/32 beat behind (within the 1/16 threshold): slew.
    m.onSnapshot({ beat: 2 - 1 / 32, bpm: 120, playing: true, at_ns: 1e9 }, c, 1000);
    expect(m.beatNow(c, 1000)).toBeCloseTo(2);
    expect(m.beatNow(c, 1000 + SLEW_MS / 2)).toBeCloseTo(2 - 1 / 32 + 0.1 + 1 / 64);
    expect(m.beatNow(c, 1000 + SLEW_MS)).toBeCloseTo(2 - 1 / 32 + 0.2);
    // A 1-beat jump snaps.
    m.onSnapshot({ beat: 10, bpm: 120, playing: true, at_ns: 2e9 }, c, 2000);
    expect(m.beatNow(c, 2000)).toBeCloseTo(10);
  });
});
