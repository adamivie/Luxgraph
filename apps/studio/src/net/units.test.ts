import { IDBFactory } from 'fake-indexeddb';
import { describe, expect, it } from 'vitest';

import { ManualTimers } from '../../tests/mock-engine/harness';

import { backoffDelay, DEFAULT_BACKOFF } from './backoff';
import { EngineClock } from './clock';
import { LuxRpcError } from './errors';
import { httpOriginForWs, indexedDbTokenStore, pairDevice, PairingError } from './pairing';
import { RpcClient } from './rpc';
import { STREAM_CLOSE_GRACE_MS, StreamManager } from './streams';
import { SubscriptionManager } from './subscriptions';

function rpcSetup(connected = true) {
  const timers = new ManualTimers();
  const sent: unknown[] = [];
  const notes: [string, unknown][] = [];
  const problems: string[] = [];
  const rpc = new RpcClient({
    send: (t) => {
      if (!connected) return false;
      sent.push(JSON.parse(t));
      return true;
    },
    timers,
    defaultTimeoutMs: 1000,
    onNotification: (m, p) => notes.push([m, p]),
    onProtocolError: (m) => problems.push(m),
  });
  return { rpc, timers, sent, notes, problems };
}

describe('RpcClient', () => {
  it('matches responses by id, including batches', async () => {
    const { rpc, sent } = rpcSetup();
    const a = rpc.request('a', { x: 1 });
    const b = rpc.request('b', null);
    expect(sent).toEqual([
      { jsonrpc: '2.0', id: 1, method: 'a', params: { x: 1 } },
      { jsonrpc: '2.0', id: 2, method: 'b', params: null },
    ]);
    rpc.handleText(
      JSON.stringify([
        { jsonrpc: '2.0', id: 2, result: 'B' },
        { jsonrpc: '2.0', id: 1, result: 'A' },
      ]),
    );
    expect(await a).toBe('A');
    expect(await b).toBe('B');
    expect(rpc.pendingCount).toBe(0);
  });

  it('maps errors, timeouts, disconnects and refuses when not connected', async () => {
    const { rpc, timers } = rpcSetup();
    const e = rpc.request('cmd.apply', {}).catch((x: unknown) => x);
    rpc.handleText(
      JSON.stringify({
        jsonrpc: '2.0',
        id: 1,
        error: { code: -32011, message: 'busy', data: { code: 'Busy', retry_after_ms: 50 } },
      }),
    );
    const err = (await e) as LuxRpcError;
    expect(err.kind).toBe('Busy');
    expect(err.retryAfterMs).toBe(50);
    expect(err.method).toBe('cmd.apply');

    const t = rpc.request('slow', {}).catch((x: unknown) => x);
    await timers.advance(1000);
    expect(await t).toMatchObject({ kind: 'Timeout' });
    // A late response is ignored.
    rpc.handleText(JSON.stringify({ jsonrpc: '2.0', id: 2, result: 1 }));

    const d = rpc.request('x', {}).catch((x: unknown) => x);
    rpc.failAll('gone');
    expect(await d).toMatchObject({ kind: 'Disconnected' });
    expect(timers.pending).toBe(0);

    const off = rpcSetup(false);
    await expect(off.rpc.request('x', {})).rejects.toMatchObject({ kind: 'NotConnected' });
    expect(off.rpc.notify('x', {})).toBe(false);
  });

  it('dispatches notifications, answers server requests, reports garbage', () => {
    const { rpc, sent, notes, problems } = rpcSetup();
    rpc.handleText(JSON.stringify({ jsonrpc: '2.0', method: 'doc.patch', params: { rev: 1 } }));
    rpc.handleText(JSON.stringify({ jsonrpc: '2.0', id: 'srv', method: 'client.thing', params: {} }));
    rpc.handleText('not json');
    rpc.handleText('[]');
    rpc.handleText(JSON.stringify({ jsonrpc: '1.0' }));
    rpc.handleText(JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse' } }));
    expect(notes).toEqual([['doc.patch', { rev: 1 }]]);
    expect(sent).toEqual([
      { jsonrpc: '2.0', id: 'srv', error: { code: -32601, message: 'client does not serve client.thing' } },
    ]);
    expect(problems).toHaveLength(4);
  });
});

describe('LuxRpcError', () => {
  it('prefers the LuxError variant tag over the numeric code', () => {
    expect(LuxRpcError.fromWire({ code: -32010, message: 'm', data: { code: 'ValidationFailed' } }, null).kind).toBe(
      'ValidationFailed',
    );
    expect(LuxRpcError.fromWire({ code: -32001, message: 'm' }, null).kind).toBe('Unauthorized');
    expect(LuxRpcError.fromWire({ code: -1, message: 'm' }, null).kind).toBe('Unknown');
    expect(LuxRpcError.fromWire('junk', null).kind).toBe('ProtocolViolation');
    const vm = LuxRpcError.fromWire(
      { code: -32013, message: 'v', data: { code: 'VersionMismatch', supported: [1, 2] } },
      null,
    );
    expect(vm.supportedMajors).toEqual([1, 2]);
    expect(
      LuxRpcError.fromWire({ code: -32010, message: 'm', data: { code: 'ValidationFailed' } }, null).isRejection,
    ).toBe(true);
    expect(LuxRpcError.client('Timeout', 't').isRejection).toBe(false);
  });
});

describe('backoff', () => {
  it('doubles from 250 ms to a 5 s cap with ±20 % jitter', () => {
    const mid = () => 0.5;
    expect([1, 2, 3, 4, 5, 6, 10].map((n) => backoffDelay(n, mid))).toEqual([250, 500, 1000, 2000, 4000, 5000, 5000]);
    expect(backoffDelay(1, () => 0)).toBe(200);
    expect(backoffDelay(1, () => 0.999999)).toBeCloseTo(300, 0);
    expect(DEFAULT_BACKOFF.maxMs).toBe(5000);
  });
});

describe('EngineClock', () => {
  it('uses the minimum-RTT sample of the window', () => {
    const c = new EngineClock();
    expect(c.isSynced).toBe(false);
    // Engine runs 1000 s ahead. A symmetric 10 ms RTT sample and a skewed 100 ms one.
    c.update({ t0: 0, t1: 10, serverNs: (5 + 1_000_000) * 1e6 });
    c.update({ t0: 100, t1: 200, serverNs: (190 + 1_000_000) * 1e6 }); // asymmetric
    expect(c.minRttMs).toBe(10);
    expect(c.rttMs).toBe(100);
    expect(c.engineNsAt(50)).toBeCloseTo((50 + 1_000_000) * 1e6, -3);
    expect(c.localMsAt(c.engineNsAt(1234))).toBeCloseTo(1234, 6);
  });

  it('estimates drift, clamped to ±500 ppm', () => {
    const c = new EngineClock();
    // Engine clock 100 ppm fast.
    for (let i = 0; i < 20; i++) {
      const t = i * 2000;
      c.update({ t0: t, t1: t, serverNs: t * 1e6 * (1 + 100e-6) });
    }
    expect(c.drift).toBeGreaterThan(90);
    expect(c.drift).toBeLessThan(101);
    const wild = new EngineClock();
    for (let i = 0; i < 20; i++) wild.update({ t0: i * 2000, t1: i * 2000, serverNs: i * 2000 * 1e6 * 1.01 });
    expect(wild.drift).toBeLessThanOrEqual(500);
    wild.reset();
    expect(wild.isSynced).toBe(false);
  });
});

describe('SubscriptionManager', () => {
  it('refcounts topics and re-establishes them on a new session', async () => {
    const calls: [string, unknown][] = [];
    let next = 1;
    const call = (m: string, p: unknown) => {
      calls.push([m, p]);
      return Promise.resolve(m === 'sub.add' ? { sub: next++ } : {});
    };
    const subs = new SubscriptionManager(call, () => undefined);
    const r1 = subs.acquire({ topic: 'doc.patch' });
    const r2 = subs.acquire({ topic: 'doc.patch' });
    expect(calls).toEqual([]); // not connected yet
    await subs.establishAll();
    expect(calls).toEqual([['sub.add', { topic: 'doc.patch' }]]);
    r1();
    r1();
    await Promise.resolve();
    expect(calls).toHaveLength(1);
    r2();
    await Promise.resolve();
    const removal: [string, unknown] = ['sub.remove', { sub: 1 }];
    expect(calls.at(-1)).toEqual(removal);
    subs.acquire({ topic: 'diag' });
    await Promise.resolve();
    expect(subs.established()).toBe(1);
    subs.disconnected();
    subs.sessionLost();
    expect(subs.established()).toBe(0);
    await subs.establishAll();
    expect(calls.filter((c) => c[0] === 'sub.add')).toHaveLength(3);
  });
});

describe('StreamManager', () => {
  it('shares streams by spec and closes them after a grace period', async () => {
    const timers = new ManualTimers();
    const calls: [string, unknown][] = [];
    let next = 10;
    const call = (m: string, p: unknown) => {
      calls.push([m, p]);
      return Promise.resolve(m === 'stream.open' ? { stream_id: next++ } : {});
    };
    const opened: number[] = [];
    const sm = new StreamManager(call, timers, {
      onOpened: (_s, id) => opened.push(id),
      onClosed: () => undefined,
      onError: () => undefined,
    });
    await sm.establishAll();
    const spec = { kind: 'values', rate_hz: 30 } as const;
    const a = sm.acquire(spec);
    const b = sm.acquire({ rate_hz: 30, kind: 'values' });
    await timers.advance(0);
    expect(calls.filter((c) => c[0] === 'stream.open')).toHaveLength(1);
    expect(a.streamId()).toBe(10);
    expect(b.streamId()).toBe(10);
    a.release();
    b.release();
    await timers.advance(STREAM_CLOSE_GRACE_MS - 1);
    // Re-acquired within the grace period: the stream is kept.
    const c = sm.acquire(spec);
    await timers.advance(STREAM_CLOSE_GRACE_MS);
    expect(calls.filter((x) => x[0] === 'stream.close')).toHaveLength(0);
    c.release();
    await timers.advance(STREAM_CLOSE_GRACE_MS);
    expect(calls.at(-1)).toEqual(['stream.close', { stream_id: 10 }]);
    expect(c.streamId()).toBeNull();
    sm.requestKeyframe(10);
    expect(opened).toEqual([10]);
  });
});

describe('pairing', () => {
  const ok =
    (body: unknown, status = 200) =>
    () =>
      Promise.resolve(new Response(JSON.stringify(body), { status }));

  it('derives the HTTP origin from the ws URL', () => {
    expect(httpOriginForWs('ws://10.0.0.2:7700/ws')).toBe('http://10.0.0.2:7700');
    expect(httpOriginForWs('wss://studio.local/ws')).toBe('https://studio.local');
  });

  it('maps pairing failures', async () => {
    const url = 'ws://h:1/ws';
    await expect(pairDevice(url, '12345', 'd', ok({}))).rejects.toMatchObject({ reason: 'invalid_code' });
    await expect(pairDevice(url, '123 456', 'd', ok({ token: 't' }))).resolves.toBe('t');
    await expect(pairDevice(url, '123456', 'd', ok({}, 403))).rejects.toMatchObject({
      reason: 'rejected',
      status: 403,
    });
    await expect(pairDevice(url, '123456', 'd', ok({}, 429))).rejects.toMatchObject({ reason: 'locked_out' });
    await expect(pairDevice(url, '123456', 'd', ok({ token: '' }))).rejects.toMatchObject({ reason: 'bad_response' });
    await expect(pairDevice(url, '123456', 'd', () => Promise.reject(new TypeError('x')))).rejects.toBeInstanceOf(
      PairingError,
    );
  });

  it('stores the token encrypted in IndexedDB', async () => {
    const factory = new IDBFactory();
    const store = indexedDbTokenStore('engine-a', factory);
    expect(await store.load()).toBeNull();
    await store.save('secret-token');
    expect(await store.load()).toBe('secret-token');
    // Another engine slot is separate; a new store instance reads the same DB.
    expect(await indexedDbTokenStore('engine-b', factory).load()).toBeNull();
    expect(await indexedDbTokenStore('engine-a', factory).load()).toBe('secret-token');
    // The stored record is ciphertext.
    const raw = await new Promise<unknown>((resolve, reject) => {
      const r = factory.open('luxgraph-auth', 1);
      r.onsuccess = () => {
        const g = r.result.transaction('kv', 'readonly').objectStore('kv').get('token:engine-a');
        g.onsuccess = () => {
          resolve(g.result);
          r.result.close();
        };
        g.onerror = () => {
          reject(new Error('get failed'));
        };
      };
    });
    expect(JSON.stringify(raw)).not.toContain('secret-token');
    await store.clear();
    expect(await store.load()).toBeNull();
  });
});
