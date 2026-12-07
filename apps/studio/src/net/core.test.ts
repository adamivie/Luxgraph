import { describe, expect, it } from 'vitest';

import { createNetCore, type SocketLike } from './core';
import { LUXGRAPH_SUBPROTOCOL, type NetToMain } from './messages';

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

  it('passes text through as strings and transfers binary buffers', () => {
    const { core, sockets, posted } = setup();
    core.handle({ t: 'connect', url: 'ws://x/ws' });
    sockets[0]?.open();
    sockets[0]?.receive('{"jsonrpc":"2.0"}');
    const buf = new ArrayBuffer(32);
    sockets[0]?.receive(buf);
    expect(posted[1]).toEqual({ msg: { t: 'text', data: '{"jsonrpc":"2.0"}' }, transfer: [] });
    expect(posted[2]?.msg).toEqual({ t: 'binary', data: buf });
    expect(posted[2]?.transfer).toEqual([buf]);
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
