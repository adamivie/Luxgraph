import { describe, expect, it } from 'vitest';

import { createNetCore, type SocketLike } from './core';
import { LUXGRAPH_SUBPROTOCOL, type NetToMain, type StreamFrameMsg } from './messages';
import { encodeChunked, encodeMessage, FLAG, KIND } from '../../tests/mock-engine/lxb1Encoder';

class FakeSocket implements SocketLike {
  binaryType: BinaryType = 'blob';
  readyState = 0;
  protocol = '';
  sent: string[] = [];
  closedWith: [number | undefined, string | undefined] | null = null;
  onopen: ((ev: Event) => unknown) | null = null;
  onmessage: ((ev: MessageEvent<unknown>) => unknown) | null = null;
  onclose: ((ev: CloseEvent) => unknown) | null = null;
  onerror: ((ev: Event) => unknown) | null = null;

  readonly url: string;
  readonly protocols: string[];

  constructor(url: string, protocols: string[]) {
    this.url = url;
    this.protocols = protocols;
  }

  send(data: string): void {
    this.sent.push(data);
  }
  close(code?: number, reason?: string): void {
    this.closedWith = [code, reason];
  }
  open(protocol = LUXGRAPH_SUBPROTOCOL): void {
    this.readyState = 1;
    this.protocol = protocol;
    this.onopen?.(new Event('open'));
  }
  receive(data: unknown): void {
    this.onmessage?.(new MessageEvent('message', { data }));
  }
  serverClose(code: number, reason: string, wasClean: boolean): void {
    this.readyState = 3;
    this.onclose?.(new CloseEvent('close', { code, reason, wasClean }));
  }
}

function setup() {
  const posted: { msg: NetToMain; transfer: Transferable[] }[] = [];
  const sockets: FakeSocket[] = [];
  const core = createNetCore(
    (msg, transfer) => posted.push({ msg, transfer }),
    (url, protocols) => {
      const s = new FakeSocket(url, protocols);
      sockets.push(s);
      return s;
    },
  );
  return { core, posted, sockets, msgs: () => posted.map((p) => p.msg) };
}

describe('net core', () => {
  it('opens with the luxgraph.v1 subprotocol and arraybuffer binary type', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'connect', url: 'ws://127.0.0.1:7700/ws' });
    const [s] = sockets;
    expect(s?.url).toBe('ws://127.0.0.1:7700/ws');
    expect(s?.protocols).toEqual([LUXGRAPH_SUBPROTOCOL]);
    expect(s?.binaryType).toBe('arraybuffer');
    s?.open();
    expect(msgs()).toEqual([{ t: 'open', protocol: LUXGRAPH_SUBPROTOCOL }]);
  });

  it('passes text through as strings', () => {
    const { core, sockets, posted } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    sockets[0]?.receive('{"jsonrpc":"2.0"}');
    expect(posted[1]).toEqual({ msg: { t: 'text', data: '{"jsonrpc":"2.0"}' }, transfer: [] });
  });

  it('forwards a single-chunk LXB1 frame zero-copy (offset 32) to main', () => {
    const { core, sockets, posted } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    const payload = Uint8Array.from([1, 2, 3, 4, 5]);
    const msg = encodeMessage(
      {
        kind: KIND.values,
        flags: FLAG.lastChunk,
        streamId: 9,
        seq: 41,
        epochLo: 3,
        frameTimeNs: 5n,
        chunkIndex: 0,
        chunkCount: 1,
      },
      payload,
    );
    const buf = msg.buffer as ArrayBuffer;
    sockets[0]?.receive(buf);
    const last = posted.at(-1);
    expect(last?.msg).toMatchObject({
      t: 'frame',
      kind: KIND.values,
      streamId: 9,
      seq: 41,
      epochLo: 3,
      offset: 32,
      length: 5,
    });
    expect(last?.transfer).toEqual([buf]);
    if (last?.msg.t !== 'frame') throw new Error('expected frame');
    expect([...new Uint8Array(last.msg.buffer, last.msg.offset, last.msg.length)]).toEqual([1, 2, 3, 4, 5]);
  });

  it('reassembles chunked frames, routing pixels to the decoder port and others to main', () => {
    const { core, sockets, posted } = setup();
    const toDecoder: StreamFrameMsg[] = [];
    core.attachDecoder({ postMessage: (m) => toDecoder.push(m), close: () => undefined });
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    const payload = new Uint8Array(1000).map((_, i) => i & 0xff);
    const chunks = encodeChunked(
      { kind: KIND.pixels, flags: FLAG.keyframe, streamId: 2, seq: 7, epochLo: 1, frameTimeNs: 0n },
      payload,
      300,
    );
    expect(chunks).toHaveLength(4);
    // Out of order arrival is fine.
    for (const c of [chunks[1], chunks[0], chunks[3], chunks[2]]) if (c) sockets[0]?.receive(c.slice().buffer);
    expect(toDecoder).toHaveLength(1);
    const f = toDecoder[0];
    expect(f).toMatchObject({ kind: KIND.pixels, seq: 7, length: 1000 });
    if (f) expect(new Uint8Array(f.buffer, f.offset, f.length)).toEqual(payload);
    expect(posted.filter((p) => p.msg.t === 'frame')).toHaveLength(0);

    core.handle({ t: 'get_stats' });
    expect(posted.at(-1)?.msg).toEqual({
      t: 'stats',
      streams: [{ streamId: 2, completed: 1, discardedPartials: 0, rejectedChunks: 0, droppedFrames: 0 }],
    });
  });

  it('reports malformed binary messages', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    sockets[0]?.receive(new ArrayBuffer(32));
    sockets[0]?.receive(new ArrayBuffer(4));
    expect(msgs().slice(1)).toEqual([
      { t: 'binary_error', error: 'bad_magic' },
      { t: 'binary_error', error: 'short' },
    ]);
  });

  it('reset_stream drops a partial frame', () => {
    const { core, sockets, posted } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    const chunks = encodeChunked(
      { kind: KIND.values, flags: 0, streamId: 4, seq: 1, epochLo: 1, frameTimeNs: 0n },
      new Uint8Array(20),
      10,
    );
    if (chunks[0]) sockets[0]?.receive(chunks[0].slice().buffer);
    core.handle({ t: 'reset_stream', streamId: 4 });
    if (chunks[1]) sockets[0]?.receive(chunks[1].slice().buffer);
    expect(posted.filter((p) => p.msg.t === 'frame')).toHaveLength(0);
  });

  it('reports unexpected message payloads as errors', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.receive(new Blob(['x']));
    expect(msgs()).toEqual([{ t: 'error', message: 'unexpected WebSocket message type' }]);
  });

  it('sends only while open, otherwise reports send_failed', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'send', text: 'early' });
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    core.handle({ t: 'send', text: 'connecting' });
    sockets[0]?.open();
    core.handle({ t: 'send', text: 'ok' });
    expect(sockets[0]?.sent).toEqual(['ok']);
    expect(msgs().filter((m) => m.t === 'send_failed')).toEqual([
      { t: 'send_failed', text: 'early' },
      { t: 'send_failed', text: 'connecting' },
    ]);
  });

  it('forwards close events and forgets the socket', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    sockets[0]?.serverClose(1001, 'going away', true);
    expect(msgs().at(-1)).toEqual({ t: 'close', code: 1001, reason: 'going away', wasClean: true });
    core.handle({ t: 'send', text: 'after' });
    expect(msgs().at(-1)).toEqual({ t: 'send_failed', text: 'after' });
  });

  it('close() closes the live socket with the given code', () => {
    const { core, sockets } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    core.handle({ t: 'close', code: 4000, reason: 'bye' });
    expect(sockets[0]?.closedWith).toEqual([4000, 'bye']);
    core.handle({ t: 'close' });
    expect(sockets[0]?.closedWith).toEqual([1000, '']);
  });

  it('replacing a connection closes the old socket and ignores its late events', () => {
    const { core, sockets, msgs } = setup();
    core.handle({ t: 'connect', url: 'ws://a/ws' });
    const old = sockets[0];
    core.handle({ t: 'connect', url: 'ws://b/ws' });
    expect(old?.closedWith).toEqual([1000, 'replaced']);
    old?.receive('stale');
    old?.serverClose(1000, '', true);
    expect(msgs()).toEqual([]);
    sockets[1]?.open();
    expect(msgs()).toEqual([{ t: 'open', protocol: LUXGRAPH_SUBPROTOCOL }]);
  });

  it('reports a socket constructor failure as error + abnormal close', () => {
    const posted: NetToMain[] = [];
    const core = createNetCore(
      (msg) => posted.push(msg),
      () => {
        throw new SyntaxError('bad url');
      },
    );
    core.handle({ t: 'connect', url: 'nope' });
    expect(posted).toEqual([
      { t: 'error', message: 'bad url' },
      { t: 'close', code: 1006, reason: 'connect failed', wasClean: false },
    ]);
  });
});
