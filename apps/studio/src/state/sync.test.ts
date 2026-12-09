import { afterEach, describe, expect, it } from 'vitest';

import { demoDocument } from '../../tests/mock-engine/demoProject';
import { createHarness, flush } from '../../tests/mock-engine/harness';

import { createFrameScheduler, manualRaf } from './frameScheduler';
import { createStudioStore } from './store';
import { connectEngineSync, type EngineSync } from './sync';

const set = (path: string, value: unknown) => ({ kind: 'set', args: { path, value } }) as const;

const disposeAll: (() => void)[] = [];
afterEach(() => {
  for (const d of disposeAll.splice(0)) d();
});

/**
 * The demo project plus a top-level `/tracks` map and `/stage/props` the raw
 * patch tests write to (the client applies patches strictly, RFC 6902).
 */
function baseDoc(): Record<string, unknown> {
  const doc = demoDocument();
  return { ...doc, tracks: {}, stage: { ...(doc['stage'] as Record<string, unknown>), props: {} } };
}

function setup(engineOpts: Parameters<typeof createHarness>[0] = {}) {
  const store = createStudioStore();
  const h = createHarness({ doc: baseDoc(), ...engineOpts }, {}, () => store.getState().doc.rev);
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
    h.engine.notifyAll('ctl.slots', { epoch: 1, slots: [{ slot: 0, path: '/tracks/t1/mixer/opacity', len: 1 }] });
    await flush();
    expect(h.engine.allReceived('stream.open')).toHaveLength(0);
    let notified = 0;
    const unsub = sync.bus.subscribePath('/tracks/t1/mixer/opacity', () => notified++);
    await flush();
    expect(h.engine.allReceived('stream.open')).toHaveLength(1);
    h.engine.emitValues([{ slot: 0, value: 0.75 }]);
    await tick();
    expect(sync.bus.readPath('/tracks/t1/mixer/opacity')).toBe(0.75);
    expect(notified).toBe(1);
    unsub();
  });

  it('coalesces a drag into one live.set per frame and commits with gesture.end', async () => {
    const { h, sync, tick, raf } = setup();
    h.client.connect();
    await h.timers.advance(0);
    sync.gestures.begin('ptr', ['/tracks/t1/mixer/opacity'], [0.8]);
    for (let f = 1; f <= 3; f++) {
      for (let i = 0; i < 4; i++) sync.gestures.update('ptr', [(f * 10 + i) / 100]);
      raf.step();
    }
    sync.gestures.end('ptr', true);
    await tick();
    const liveSets = h.engine.allReceived('live.set');
    expect(liveSets).toHaveLength(3);
    expect(liveSets.map((m) => (m.params as { items: { value: number }[] }).items[0]?.value)).toEqual([
      0.13, 0.23, 0.33,
    ]);
    expect(h.engine.allReceived('gesture.end')[0]?.params).toMatchObject({
      commit: true,
      final: { '/tracks/t1/mixer/opacity': 0.33 },
    });
    // The live parameter commits to its document path, as one undo entry.
    expect(h.engine.getAt('/mixer/tracks/t1/mixer/opacity')).toBe(0.33);
    expect(h.engine.undoLabels()).toEqual(['Set opacity']);
  });

  it('follows a project open: doc.reset → fresh snapshot at rev 0, history cleared, edits continue', async () => {
    const other = demoDocument('Club Night');
    const { h, store, sync, tick, doc } = setup({
      projects: { '/shows/Club Night': { name: 'Club Night', doc: other } },
    });
    h.client.connect();
    await h.timers.advance(0);
    await sync.submit({ commands: [set('/mixer/tracks/t1/mixer/mute', true)], label: 'Mute Wash' });
    await tick();
    expect(doc().rev).toBe(1);
    expect(store.getState().history.canUndo).toBe(true);
    expect(store.getState().docGeneration).toBe(0);

    await h.client.request('project.open', { path: '/shows/Club Night', opts: {} });
    await tick();
    await tick();
    // Another document: per-document UI state (canvas selection) follows the generation.
    expect(store.getState().docGeneration).toBe(1);
    // Revs restart at 0 with the new document; the client re-snapshotted instead of seeing a gap.
    expect(h.engine.allReceived('doc.snapshot')).toHaveLength(2);
    expect(doc().rev).toBe(0);
    expect((doc().mirror['project'] as { name: string }).name).toBe('Club Night');
    expect(store.getState().history.canUndo).toBe(false);
    expect(store.getState().status.engine?.project).toBe('/shows/Club Night');

    expect((await sync.submit({ commands: [set('/mixer/tracks/t2/mixer/mute', true)], label: 'Mute Beams' })).rev).toBe(
      1,
    );
    await tick();
    expect(doc().rev).toBe(1);
    expect((doc().mirror['mixer'] as { tracks: { t2: { mixer: { mute: boolean } } } }).tracks.t2.mixer.mute).toBe(true);
  });
});
