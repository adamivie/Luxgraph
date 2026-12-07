import { describe, expect, it } from 'vitest';

import { createHarness, flush } from '../../tests/mock-engine/harness';
import { RpcFailure } from '../../tests/mock-engine/MockEngine';

import { LuxRpcError } from './errors';
import { autoTokenStore, memoryTokenStore, takeLaunchCode } from './pairing';
import { type Command } from './protocol';

const setCmd = (path: string, value: unknown): { commands: Command[]; label: string } => ({
  commands: [{ kind: 'set', args: { path, value } }],
  label: 'Set',
});

async function live(h: ReturnType<typeof createHarness>): Promise<void> {
  h.client.connect();
  await h.timers.advance(0);
  expect(h.client.state.kind).toBe('live');
}

describe('EngineClient', () => {
  it('connects through handshake, subscriptions, snapshot and streams to live', async () => {
    const h = createHarness({ doc: { tracks: {}, stage: { props: { x: 1 } } } });
    const snaps: unknown[] = [];
    h.client.onSnapshot((e) => snaps.push(e));
    h.client.subscribe({ topic: 'doc.patch' });
    await live(h);
    expect(h.states).toEqual(['connecting', 'handshaking', 'syncing', 'syncing', 'syncing', 'live']);
    expect(snaps).toEqual([{ rev: 0, doc: { tracks: {}, stage: { props: { x: 1 } } }, reason: 'initial' }]);
    // Subscriptions were acquired before the snapshot (07 §4.2).
    const order = h.engine.allReceived().map((m) => m.method);
    expect(order.indexOf('sub.add')).toBeLessThan(order.indexOf('doc.snapshot'));
    const hello = h.engine.allReceived('session.hello')[0]?.params as Record<string, unknown>;
    expect(hello['auth']).toEqual({ token: 'test-token' });
    expect(hello['protocol']).toEqual({ major: 1, minor: 0 });
    expect(hello['resume']).toBeUndefined();
    expect(h.client.session?.session).toBe('S1');
  });

  it('goes to auth_required when there is no token, and connects after useToken', async () => {
    const h = createHarness({}, { tokens: memoryTokenStore(null) });
    h.client.connect();
    await h.timers.advance(0);
    expect(h.client.state).toEqual({ kind: 'auth_required', method: 'token' });
    await h.client.useToken('test-token');
    await h.timers.advance(0);
    expect(h.client.state.kind).toBe('live');
  });

  it('maps Unauthorized to auth_required and forgets a refused pairing token', async () => {
    const tokens = memoryTokenStore('stale');
    const h = createHarness({}, { tokens, authMode: 'pairing' });
    h.client.connect();
    await h.timers.advance(0);
    expect(h.client.state).toEqual({ kind: 'auth_required', method: 'pairing' });
    expect(await tokens.load()).toBeNull();
    // Terminal: no reconnect is scheduled.
    await h.timers.advance(60_000);
    expect(h.client.state.kind).toBe('auth_required');
  });

  it('pairs over REST, stores the token and connects', async () => {
    const tokens = memoryTokenStore(null);
    const calls: { url: string; body: unknown }[] = [];
    const fetch = (url: string, init: RequestInit): Promise<Response> => {
      calls.push({ url, body: typeof init.body === 'string' ? JSON.parse(init.body) : null });
      return Promise.resolve(new Response(JSON.stringify({ token: 'test-token' }), { status: 200 }));
    };
    const h = createHarness({}, { tokens, authMode: 'pairing', fetch });
    h.client.connect();
    await h.timers.advance(0);
    expect(h.client.state.kind).toBe('auth_required');
    await h.client.pair('123456', 'Test browser');
    await h.timers.advance(0);
    expect(calls[0]?.url).toBe('http://127.0.0.1:7700/api/v1/pair');
    expect(await tokens.load()).toBe('test-token');
    expect(h.client.state.kind).toBe('live');
  });

  describe('credentials without the user (07 §2.3)', () => {
    const PAGE = 'http://127.0.0.1:7700';
    interface Call {
      readonly url: string;
      readonly body: unknown;
    }
    /** A fake engine REST endpoint: `pair/local` grants `local` (or 403), `pair` grants `device`. */
    const restEngine = (grant: { local: () => string | null; device?: string }) => {
      const calls: Call[] = [];
      const fetch = (url: string, init: RequestInit): Promise<Response> => {
        calls.push({ url, body: typeof init.body === 'string' ? JSON.parse(init.body) : null });
        if (url.endsWith('/api/v1/pair/local')) {
          const token = grant.local();
          return Promise.resolve(
            token === null
              ? new Response('{}', { status: 403 })
              : new Response(JSON.stringify({ token, role: 'admin', session: true }), { status: 200 }),
          );
        }
        return Promise.resolve(
          grant.device === undefined
            ? new Response('{}', { status: 401 })
            : new Response(JSON.stringify({ token: grant.device, role: 'operator', session: false }), { status: 200 }),
        );
      };
      return { calls, fetch };
    };

    it('gets a local session from the engine that served the page and connects with no code', async () => {
      const stored = memoryTokenStore(null);
      const rest = restEngine({ local: () => 'test-token' });
      const tokens = autoTokenStore(stored, {
        wsUrl: 'ws://127.0.0.1:7700/ws',
        pageOrigin: PAGE,
        deviceName: 'Chrome on Linux',
        fetch: rest.fetch,
      });
      const h = createHarness({}, { tokens, authMode: 'pairing' });
      h.client.connect();
      await h.timers.advance(0);
      expect(h.client.state.kind).toBe('live');
      expect(rest.calls).toEqual([{ url: `${PAGE}/api/v1/pair/local`, body: { device_name: 'Chrome on Linux' } }]);
      // A session token dies with the engine: it is never persisted.
      expect(await stored.load()).toBeNull();
    });

    it('replaces a session token refused after an engine restart with a new local session', async () => {
      let next = 'test-token';
      const rest = restEngine({ local: () => next });
      const tokens = autoTokenStore(memoryTokenStore(null), {
        wsUrl: 'ws://127.0.0.1:7700/ws',
        pageOrigin: PAGE,
        deviceName: 'b',
        fetch: rest.fetch,
      });
      const h = createHarness({}, { tokens, authMode: 'pairing' });
      h.client.connect();
      await h.timers.advance(0);
      expect(h.client.state.kind).toBe('live');
      // The engine restarts: old session tokens are void, the new engine grants another one.
      h.engine.token = 'after-restart';
      next = 'after-restart';
      h.engine.dropAll();
      await h.timers.advance(10_000);
      expect(h.client.state.kind).toBe('live');
      expect(rest.calls.filter((c) => c.url.endsWith('/pair/local'))).toHaveLength(2);
    });

    it('shows the pairing screen when the engine declines a local session', async () => {
      const rest = restEngine({ local: () => null });
      const tokens = autoTokenStore(memoryTokenStore(null), {
        wsUrl: 'ws://127.0.0.1:7700/ws',
        pageOrigin: PAGE,
        deviceName: 'b',
        fetch: rest.fetch,
      });
      const h = createHarness({}, { tokens, authMode: 'pairing' });
      h.client.connect();
      await h.timers.advance(0);
      expect(h.client.state).toEqual({ kind: 'auth_required', method: 'pairing' });
    });

    it('asks only the engine that served the page for a local session', async () => {
      const rest = restEngine({ local: () => 'test-token' });
      const tokens = autoTokenStore(memoryTokenStore(null), {
        wsUrl: 'ws://127.0.0.1:7700/ws',
        pageOrigin: 'http://localhost:5173',
        deviceName: 'b',
        fetch: rest.fetch,
      });
      const h = createHarness({}, { tokens, authMode: 'pairing' });
      h.client.connect();
      await h.timers.advance(0);
      expect(h.client.state.kind).toBe('auth_required');
      expect(rest.calls).toEqual([]);
    });

    it('redeems a launch-link code once and keeps the device token', async () => {
      const stored = memoryTokenStore(null);
      const rest = restEngine({ local: () => null, device: 'test-token' });
      const errors: string[] = [];
      const tokens = autoTokenStore(stored, {
        wsUrl: 'ws://127.0.0.1:7700/ws',
        pageOrigin: PAGE,
        deviceName: 'b',
        launchCode: '123456',
        fetch: rest.fetch,
        onError: (m) => errors.push(m),
      });
      const h = createHarness({}, { tokens, authMode: 'pairing' });
      h.client.connect();
      await h.timers.advance(0);
      expect(h.client.state.kind).toBe('live');
      expect(rest.calls).toEqual([{ url: `${PAGE}/api/v1/pair`, body: { code: '123456', device_name: 'b' } }]);
      expect(await stored.load()).toBe('test-token');
      expect(errors).toEqual([]);
      // Single use: a later acquire does not send the code again.
      await tokens.clear();
      expect(await tokens.acquire?.()).toBeNull();
      expect(rest.calls.filter((c) => c.url.endsWith('/api/v1/pair'))).toHaveLength(1);
    });
  });

  it('reads and strips a launch-link code from the URL fragment', () => {
    expect(takeLaunchCode('#pair=123456')).toEqual({ code: '123456', rest: '' });
    expect(takeLaunchCode('#a=1&pair=654321')).toEqual({ code: '654321', rest: '#a=1' });
    expect(takeLaunchCode('#pair=12')).toEqual({ code: null, rest: '' });
    expect(takeLaunchCode('')).toEqual({ code: null, rest: '' });
  });

  it('becomes incompatible on VersionMismatch and stays there', async () => {
    const h = createHarness({ supportedMajors: [2] });
    h.client.connect();
    await h.timers.advance(0);
    expect(h.client.state).toEqual({ kind: 'incompatible', serverMajors: [2] });
    await h.timers.advance(30_000);
    expect(h.client.state.kind).toBe('incompatible');
  });

  it('reconnects with backoff and resumes the session, receiving missed patches', async () => {
    const h = createHarness();
    const patches: unknown[] = [];
    h.client.onNotification((m, p) => {
      if (m === 'doc.patch') patches.push(p);
    });
    h.client.subscribe({ topic: 'doc.patch' });
    await live(h);
    h.engine.injectPatch([{ op: 'add', path: '/tracks/a', value: 1 }]);
    await flush();
    expect(h.rev).toBe(1);

    h.engine.dropAll();
    await flush();
    expect(h.client.state).toMatchObject({ kind: 'reconnecting', attempt: 1, resumable: true });
    // Missed while disconnected.
    h.engine.injectPatch([{ op: 'add', path: '/tracks/b', value: 2 }]);
    // backoffDelay(1) with random 0.5 is exactly 250 ms.
    await h.timers.advance(249);
    expect(h.client.state.kind).toBe('reconnecting');
    await h.timers.advance(1);
    expect(h.client.state.kind).toBe('live');
    const hello = h.engine.allReceived('session.hello')[1]?.params as Record<string, unknown>;
    expect(hello['resume']).toEqual({ session: 'S1', last_seq: 0, doc_rev: 1 });
    expect(h.client.session?.session).toBe('S1');
    expect(patches.map((p) => (p as { rev: number }).rev)).toEqual([1, 2]);
    // No re-snapshot and no re-subscribe on a resumed session.
    expect(h.engine.allReceived('doc.snapshot')).toHaveLength(1);
    expect(h.engine.allReceived('sub.add')).toHaveLength(1);
  });

  it('re-syncs with a fresh session when the engine no longer has the old one', async () => {
    const h = createHarness({ sessionRetentionMs: 1000 });
    const reasons: string[] = [];
    h.client.onSnapshot((e) => reasons.push(e.reason));
    h.client.subscribe({ topic: 'doc.patch' });
    await live(h);
    h.engine.refuseConnections = true;
    h.engine.dropAll();
    await h.timers.advance(5_000); // engine retention elapsed; client retention (60 s) has not
    h.engine.refuseConnections = false;
    await h.timers.advance(5_000);
    expect(h.client.state.kind).toBe('live');
    expect(h.client.session?.session).toBe('S2');
    expect(reasons).toEqual(['initial', 'resume_failed']);
    expect(h.states).toContain('resyncing');
    expect(h.engine.allReceived('sub.add')).toHaveLength(2);
  });

  it('retransmits an unacknowledged cmd.apply with the same seq after resume, applied once', async () => {
    const h = createHarness();
    h.client.subscribe({ topic: 'doc.patch' });
    await live(h);
    h.engine.hold.add('cmd.apply');
    const { seq, result } = h.client.apply(setCmd('/tracks/x', 5));
    await flush();
    // The engine applied it, but the response is lost with the connection.
    h.engine.releaseHeld();
    h.engine.dropAll();
    h.engine.hold.clear();
    await h.timers.advance(250);
    await h.timers.advance(0);
    const res = await result;
    expect(res.rev).toBe(1);
    const applies = h.engine.allReceived('cmd.apply').map((m) => (m.params as { seq: number }).seq);
    expect(applies).toEqual([seq, seq]);
    expect(h.engine.rev).toBe(1);
    expect(h.engine.getAt('/tracks/x')).toBe(5);
  });

  it('rejects unacknowledged commands as Disconnected when the session is lost', async () => {
    const h = createHarness({ sessionRetentionMs: 0 });
    await live(h);
    h.engine.hold.add('cmd.apply');
    const { result } = h.client.apply(setCmd('/tracks/x', 5));
    const caught = result.catch((e: unknown) => e);
    await flush();
    h.engine.dropAll();
    h.engine.hold.clear();
    await h.timers.advance(10);
    await h.timers.advance(300);
    const err = await caught;
    expect(err).toBeInstanceOf(LuxRpcError);
    expect((err as LuxRpcError).kind).toBe('Disconnected');
  });

  it('refuses commands while disconnected and drops live notifications', async () => {
    const h = createHarness();
    const { result } = h.client.apply(setCmd('/tracks/x', 1));
    await expect(result).rejects.toMatchObject({ kind: 'NotConnected' });
    await expect(h.client.request('doc.get', { path: '' })).rejects.toMatchObject({ kind: 'NotConnected' });
    expect(h.client.notify('live.set', { items: [] })).toBe(false);
    await live(h);
    expect(h.client.notify('live.set', { items: [{ path: '/master/intensity', value: 0.5 }] })).toBe(true);
    await flush();
    expect(h.engine.live.get('/master/intensity')).toBe(0.5);
  });

  it('maps engine errors to LuxRpcError with the variant', async () => {
    const h = createHarness();
    await live(h);
    const { result } = h.client.apply(setCmd('/tracks/x', { __reject: true }));
    await expect(result).rejects.toMatchObject({ kind: 'ValidationFailed', code: -32010 });
    h.engine.overrides.set('doc.get', () => {
      throw new RpcFailure(-32004, 'nope', { code: 'NotFound', what: 'node', id: 'n1' });
    });
    await expect(h.client.request('doc.get', { path: '/n' })).rejects.toMatchObject({ kind: 'NotFound' });
  });

  it('times out requests', async () => {
    const h = createHarness({}, { requestTimeoutMs: 1000 });
    await live(h);
    h.engine.hold.add('doc.get');
    const p = h.client.request('doc.get', { path: '' }).catch((e: unknown) => e);
    await h.timers.advance(1000);
    expect(await p).toMatchObject({ kind: 'Timeout' });
  });

  it('closes and reconnects when hello is not answered in time', async () => {
    const h = createHarness({}, { helloTimeoutMs: 500 });
    h.engine.hold.add('session.hello');
    h.client.connect();
    await h.timers.advance(0);
    expect(h.client.state.kind).toBe('handshaking');
    await h.timers.advance(500);
    expect(h.errors).toContain('session.hello timed out');
    expect(h.client.state.kind).toBe('reconnecting');
    h.engine.hold.clear();
    // Attempt 1 never got a session, so the next delay is the second step (500 ms).
    await h.timers.advance(499);
    expect(h.client.state.kind).toBe('reconnecting');
    await h.timers.advance(1);
    expect(h.client.state.kind).toBe('live');
  });

  it('grows the reconnect delay while the engine is unreachable', async () => {
    const h = createHarness();
    await live(h);
    h.engine.refuseConnections = true;
    h.engine.dropAll();
    await flush();
    const delays: number[] = [];
    let last = h.timers.now();
    h.client.onState((s) => {
      if (s.kind === 'connecting') {
        delays.push(h.timers.now() - last);
        last = h.timers.now();
      }
    });
    await h.timers.advance(20_000);
    expect(delays.slice(0, 6)).toEqual([250, 500, 1000, 2000, 4000, 5000]);
    h.engine.refuseConnections = false;
    await h.timers.advance(5000);
    expect(h.client.state.kind).toBe('live');
  });

  it('re-syncs on doc.reset and buffers patches that arrive meanwhile', async () => {
    const h = createHarness();
    const seen: string[] = [];
    h.client.onSnapshot((e) => seen.push(`snap:${e.reason}:${e.rev}`));
    h.client.onNotification((m, p) => {
      if (m === 'doc.patch') seen.push(`patch:${(p as { rev: number }).rev}`);
    });
    h.client.subscribe({ topic: 'doc.patch' });
    await live(h);
    h.engine.hold.add('doc.snapshot');
    h.engine.notifyAll('doc.reset', { reason: 'lag', rev: 0 });
    await flush();
    expect(h.client.state).toEqual({ kind: 'resyncing', reason: 'lag' });
    h.engine.injectPatch([{ op: 'add', path: '/tracks/a', value: 1 }]);
    await flush();
    expect(seen).toEqual(['snap:initial:0']);
    h.engine.releaseHeld();
    h.engine.hold.clear();
    await flush();
    expect(seen).toEqual(['snap:initial:0', 'snap:lag:1', 'patch:1']);
    expect(h.client.state.kind).toBe('live');
  });

  it('reopens streams with new ids on a fresh session and routes frames by id', async () => {
    const h = createHarness({ sessionRetentionMs: 0 });
    const ids: string[] = [];
    h.client.onStreamId((change, spec, id) => ids.push(`${change}:${spec.kind}:${id}`));
    const frames: number[] = [];
    const lease = h.client.openStream({ kind: 'values', rate_hz: 60 }, (f) => frames.push(f.streamId));
    await live(h);
    expect(lease.streamId()).toBe(1);
    h.engine.emitValues([{ slot: 0, value: 1 }]);
    await flush();
    expect(frames).toEqual([1]);
    h.engine.dropAll();
    await h.timers.advance(10);
    await h.timers.advance(300);
    expect(h.client.state.kind).toBe('live');
    expect(lease.streamId()).toBe(2);
    h.engine.emitValues([{ slot: 0, value: 2 }]);
    await flush();
    expect(frames).toEqual([1, 2]);
    expect(ids).toEqual(['opened:values:1', 'closed:values:1', 'opened:values:2']);
  });

  it('measures RTT with sys.ping and feeds the engine clock', async () => {
    const h = createHarness({}, { pingIntervalMs: 2000 });
    await live(h);
    await h.timers.advance(2000);
    expect(h.engine.allReceived('sys.ping').length).toBeGreaterThanOrEqual(2);
    expect(h.client.clock.rttMs).toBe(0);
    expect(h.client.state).toMatchObject({ kind: 'live', rttMs: 0 });
  });

  it('disconnect() goes idle and sends session.bye', async () => {
    const h = createHarness();
    await live(h);
    h.client.disconnect();
    await flush();
    expect(h.client.state.kind).toBe('idle');
    expect(h.engine.allReceived('session.bye')).toHaveLength(1);
    await h.timers.advance(10_000);
    expect(h.client.state.kind).toBe('idle');
  });
});
