import { afterEach, describe, expect, it } from 'vitest';

import { createHarness, flush } from '../../tests/mock-engine/harness';

import { createFrameScheduler, manualRaf } from './frameScheduler';
import { createStudioStore } from './store';
import { connectEngineSync, type EngineSync } from './sync';

const set = (path: string, value: unknown) => ({ kind: 'Set', args: { path, value } }) as const;

const disposeAll: (() => void)[] = [];
afterEach(() => {
  for (const d of disposeAll.splice(0)) d();
});

function setup(engineOpts: Parameters<typeof createHarness>[0] = {}) {
  const store = createStudioStore();
  const h = createHarness(engineOpts, {}, () => store.getState().doc.rev);
  const raf = manualRaf();
  const scheduler = createFrameScheduler(raf);
  const sync: EngineSync = connectEngineSync({ client: h.client, store, scheduler, now: h.timers.now });
  disposeAll.push(() => {
    sync.dispose();
    h.client.dispose();
  });
  /** Delivers pending network traffic, then runs one animation frame. */
  const tick = async () => {
    await flush();
    raf.step();
    await flush();
  };
  return { h, store, sync, raf, tick, doc: () => store.getState().doc };
}

describe('engine sync (EngineClient + MockEngine + store)', () => {
  it('goes live with the snapshot in the store and applies patches once per frame', async () => {
    const { h, store, tick, doc } = setup({ doc: { tracks: {}, stage: { props: {} } } });
    h.client.connect();
    await h.timers.advance(0);
    expect(store.getState().conn.state.kind).toBe('live');
    expect(doc().rev).toBe(0);
    const commits: number[] = [];
    store.subscribe((s, prev) => {
      if (s.doc !== prev.doc) commits.push(s.doc.rev ?? -1);
    });
    h.engine.injectPatch([{ op: 'add', path: '/tracks/a', value: { name: 'A' } }]);
    h.engine.injectPatch([{ op: 'add', path: '/tracks/b', value: { name: 'B' } }]);
    h.engine.injectPatch([{ op: 'replace', path: '/tracks/a/name', value: 'A2' }]);
    await tick();
    expect(commits).toEqual([3]); // three patches, one commit
    expect(doc().mirror).toEqual({ tracks: { a: { name: 'A2' }, b: { name: 'B' } }, stage: { props: {} } });
  });

  it('detects a gap and re-snapshots', async () => {
    const { h, tick, doc } = setup();
    h.client.connect();
    await h.timers.advance(0);
    // The engine moves on but this client misses rev 1.
    h.engine.injectPatch([{ op: 'add', path: '/tracks/a', value: 1 }]);
    await flush();
    h.engine.ring.length = 0;
    h.engine.doc = { ...h.engine.doc, tracks: { a: 1, b: 2 } };
    h.engine.rev = 3;
    h.engine.sendRawPatch({
      rev: 3,
      base_rev: 2,
      ops: [{ op: 'add', path: '/tracks/b', value: 2 }],
      origin: { client: 9, kind: 'script' },
    });
    await tick();
    await tick();
    expect(h.engine.allReceived('doc.snapshot')).toHaveLength(2);
    expect(doc().rev).toBe(3);
    expect(doc().mirror['tracks']).toEqual({ a: 1, b: 2 });
    expect(h.states).toContain('resyncing');
    expect(h.client.state.kind).toBe('live');
  });

  it('predicts an edit, confirms it by origin.seq, and reverts a rejected one', async () => {
    const { h, sync, tick, doc } = setup();
    h.client.connect();
    await h.timers.advance(0);
    h.engine.hold.add('cmd.apply');
    const ok = sync.submit({
      commands: [set('/stage/props/x', 5)],
      label: 'Set x',
      predict: (d) => {
        ((d['stage'] as Record<string, unknown>)['props'] as Record<string, unknown>)['x'] = 5;
      },
    });
    expect(doc().pending).toHaveLength(1);
    expect((doc().view['stage'] as { props: { x?: number } }).props.x).toBe(5);
    expect((doc().mirror['stage'] as { props: { x?: number } }).props.x).toBeUndefined();
    h.engine.releaseHeld();
    h.engine.hold.clear();
    expect((await ok).rev).toBe(1);
    await tick();
    expect(doc().pending).toEqual([]);
    expect(doc().view).toBe(doc().mirror);
    expect((doc().mirror['stage'] as { props: { x?: number } }).props.x).toBe(5);

    const before = doc().mirror;
    const bad = sync.submit({
      commands: [set('/stage/props/y', { __reject: true })],
      label: 'Set y',
      predict: (d) => {
        ((d['stage'] as Record<string, unknown>)['props'] as Record<string, unknown>)['y'] = 1;
      },
    });
    await expect(bad).rejects.toMatchObject({ kind: 'ValidationFailed' });
    expect(doc().view).toBe(before);
    expect(doc().errors.map((e) => [e.label, e.error.kind])).toEqual([['Set y', 'ValidationFailed']]);
  });

  it('a resumed connection replays missed patches in order without a snapshot', async () => {
    const { h, tick, doc } = setup();
    h.client.connect();
    await h.timers.advance(0);
    h.engine.injectPatch([{ op: 'add', path: '/tracks/a', value: 1 }]);
    await tick();
    h.engine.dropAll();
    await flush();
    for (let i = 0; i < 5; i++) h.engine.injectPatch([{ op: 'add', path: `/tracks/t${i}`, value: i }]);
    await h.timers.advance(250);
    await tick();
    expect(h.client.session?.session).toBe('S1');
    expect(h.engine.allReceived('doc.snapshot')).toHaveLength(1);
    expect(doc().rev).toBe(6);
    expect(doc().mirror['tracks']).toEqual({ a: 1, t0: 0, t1: 1, t2: 2, t3: 3, t4: 4 });
  });

  it('feeds values frames into the LiveBus and opens the values stream on demand', async () => {
    const { h, sync, tick } = setup();
    h.client.connect();
    await h.timers.advance(0);
    h.engine.notifyAll('ctl.slots', { epoch: 1, slots: [{ slot: 0, path: '/stage/props/x' }] });
    await flush();
    expect(h.engine.allReceived('stream.open')).toHaveLength(0);
    let notified = 0;
    const unsub = sync.bus.subscribePath('/stage/props/x', () => notified++);
    await flush();
    expect(h.engine.allReceived('stream.open')).toHaveLength(1);
    h.engine.emitValues([{ slot: 0, value: 0.75 }]);
    await tick();
    expect(sync.bus.readPath('/stage/props/x')).toBe(0.75);
    expect(notified).toBe(1);
    unsub();
  });

  it('coalesces a drag into one live.set per frame and commits with gesture.end', async () => {
    const { h, sync, tick, raf } = setup();
    h.client.connect();
    await h.timers.advance(0);
    sync.gestures.begin('ptr', ['/stage/props/x'], [0]);
    for (let f = 1; f <= 3; f++) {
      for (let i = 0; i < 4; i++) sync.gestures.update('ptr', [f * 10 + i]);
      raf.step();
    }
    sync.gestures.end('ptr', true);
    await tick();
    const liveSets = h.engine.allReceived('live.set');
    expect(liveSets).toHaveLength(3);
    expect(liveSets.map((m) => (m.params as { items: { value: number }[] }).items[0]?.value)).toEqual([13, 23, 33]);
    expect(h.engine.allReceived('gesture.end')[0]?.params).toMatchObject({
      commit: true,
      final: { '/stage/props/x': 33 },
    });
    expect(h.engine.getAt('/stage/props/x')).toBe(33);
  });
});
