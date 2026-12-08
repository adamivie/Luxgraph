import { describe, expect, it } from 'vitest';

import { createHarness, flush, ManualTimers } from '../../tests/mock-engine/harness';

import { busyMessage, LuxRpcError } from './errors';
import { isStreamClosedMsg, type StreamEnd, StreamManager } from './streams';

function managerSetup() {
  const timers = new ManualTimers();
  const calls: [string, unknown][] = [];
  let next = 10;
  const closed: number[] = [];
  const sm = new StreamManager(
    (m, p) => {
      calls.push([m, p]);
      return Promise.resolve(m === 'stream.open' ? { stream_id: next++ } : {});
    },
    timers,
    { onOpened: () => undefined, onClosed: (_s, id) => closed.push(id), onError: () => undefined },
  );
  return { sm, timers, calls, closed };
}

const TRACK_TAP = { kind: 'pixels', rate_hz: 15, params: { tap: 'track', track_id: 'glow' } } as const;

describe('stream.closed routing (A2 deviation 12)', () => {
  it('parses only well-formed stream.closed params', () => {
    expect(
      isStreamClosedMsg({
        stream_id: 3,
        kind: 'pixels',
        reason: 'target_removed',
        message: 'Track "Glow" was removed',
      }),
    ).toBe(true);
    expect(isStreamClosedMsg({ stream_id: 3, kind: 'pixels', reason: 'gone', message: '' })).toBe(false);
    expect(isStreamClosedMsg({ stream_id: '3', kind: 'pixels', reason: 'failed', message: '' })).toBe(false);
    expect(isStreamClosedMsg(null)).toBe(false);
  });

  it('ends every lease of the stream with the reason, without stream.close, and never reopens it', async () => {
    const { sm, timers, calls, closed } = managerSetup();
    await sm.establishAll();
    const ends: StreamEnd[] = [];
    const a = sm.acquire(TRACK_TAP);
    const b = sm.acquire(TRACK_TAP);
    a.onEnded((e) => ends.push(e));
    await timers.advance(0);
    expect(a.streamId()).toBe(10);
    expect(
      sm.endedByEngine({
        stream_id: 10,
        kind: 'pixels',
        reason: 'target_removed',
        message: 'Track "Glow" was removed',
      }),
    ).toBe(true);
    expect(ends).toEqual([{ reason: 'target_removed', message: 'Track "Glow" was removed' }]);
    expect(a.ended()).toEqual(ends[0]);
    expect(b.ended()).toEqual(ends[0]);
    expect(a.streamId()).toBeNull();
    expect(closed).toEqual([10]);
    // Releasing the ended leases sends nothing; a new session does not reopen them.
    a.release({ immediate: true });
    b.release();
    await timers.advance(5000);
    await sm.establishAll();
    expect(calls.filter((c) => c[0] === 'stream.close')).toEqual([]);
    expect(calls.filter((c) => c[0] === 'stream.open')).toHaveLength(1);
    // An unknown id is ignored.
    expect(sm.endedByEngine({ stream_id: 99, kind: 'pixels', reason: 'failed', message: 'x' })).toBe(false);
  });

  it('a later acquire of the same spec opens a fresh stream that the old lease cannot close', async () => {
    const { sm, timers, calls } = managerSetup();
    await sm.establishAll();
    const old = sm.acquire(TRACK_TAP);
    await timers.advance(0);
    sm.endedByEngine({ stream_id: 10, kind: 'pixels', reason: 'project_closed', message: 'The project was closed' });
    const fresh = sm.acquire(TRACK_TAP);
    await timers.advance(0);
    expect(fresh.streamId()).toBe(11);
    expect(fresh.ended()).toBeNull();
    old.release({ immediate: true });
    expect(fresh.streamId()).toBe(11);
    expect(calls.filter((c) => c[0] === 'stream.close')).toEqual([]);
    fresh.release({ immediate: true });
    expect(calls.at(-1)).toEqual(['stream.close', { stream_id: 11 }]);
  });

  it('EngineClient routes the notification to the lease, then to notification listeners', async () => {
    const h = createHarness();
    const seen: string[] = [];
    const lease = h.client.openStream({ kind: 'values', rate_hz: 30 });
    lease.onEnded((e) => seen.push(`ended:${e.reason}`));
    h.client.onNotification((m) => {
      if (m === 'stream.closed') seen.push(`note:${String(lease.ended()?.reason)}`);
    });
    h.client.connect();
    await h.timers.advance(0);
    const id = lease.streamId();
    expect(id).not.toBeNull();
    h.engine.notifyAll('stream.closed', {
      stream_id: id,
      kind: 'values',
      reason: 'failed',
      message: 'The engine stopped it',
    });
    await flush();
    expect(seen).toEqual(['ended:failed', 'note:failed']);
    expect(lease.streamId()).toBeNull();
  });
});

describe('busyMessage (A2 deviation 11)', () => {
  const busy = (data: Record<string, unknown>) =>
    new LuxRpcError(-32011, 'busy', { code: 'Busy', ...data }, 'stream.open');

  it('returns the engine message of a Busy refusal', () => {
    expect(busyMessage(busy({ retry_after_ms: 0, message: 'all 8 track preview buffers are in use' }))).toBe(
      'all 8 track preview buffers are in use',
    );
  });

  it('is null for plain back-pressure, other errors and non-errors', () => {
    expect(busyMessage(busy({ retry_after_ms: 50 }))).toBeNull();
    expect(busyMessage(busy({ retry_after_ms: 50, message: null }))).toBeNull();
    expect(busyMessage(busy({ retry_after_ms: 50, message: '  ' }))).toBeNull();
    expect(busyMessage(new LuxRpcError(-32004, 'nope', { code: 'NotFound' }, null))).toBeNull();
    expect(busyMessage(new Error('x'))).toBeNull();
  });
});
