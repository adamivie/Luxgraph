import { createHeader, freshAllocator, type Lxb1Header, parseHeader, Reassembler } from '@/preview';

import {
  DECODE_ROUTED_KINDS,
  LUXGRAPH_SUBPROTOCOL,
  type MainToNet,
  type NetToMain,
  type StreamFrameMsg,
} from './messages';

/** WebSocket `readyState` value for an open socket. */
const OPEN = 1;
/** Normal closure (RFC 6455 §7.4.1). */
const NORMAL_CLOSURE = 1000;

/** The subset of `WebSocket` the net core uses (lets tests inject a fake). */
export interface SocketLike {
  binaryType: BinaryType;
  readonly readyState: number;
  readonly protocol: string;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((ev: Event) => unknown) | null;
  onmessage: ((ev: MessageEvent<unknown>) => unknown) | null;
  onclose: ((ev: CloseEvent) => unknown) | null;
  onerror: ((ev: Event) => unknown) | null;
}

export type SocketFactory = (url: string, protocols: string[]) => SocketLike;
export type PostToMain = (msg: NetToMain, transfer: Transferable[]) => void;

/** Where decodable frames go (the decode worker's input port). */
export interface FramePort {
  postMessage(msg: StreamFrameMsg, transfer: Transferable[]): void;
  close(): void;
}

export interface NetCore {
  handle(msg: MainToNet): void;
  /** Attach the decode port directly (tests; the worker entry uses the `attach_decoder` message). */
  attachDecoder(port: FramePort | null): void;
}

/**
 * Worker-side socket owner, independent of the worker global so it is
 * unit-testable. At most one socket is live; events from a replaced socket are
 * ignored.
 *
 * Binary messages are LXB1 (01 §10.8): the header is parsed and chunks are
 * reassembled here (07 §5.2), then the frame is transferred — `pixels`,
 * `surface` and `node_tap` to the decode port when attached, everything else to
 * main. Single-chunk frames are forwarded zero-copy (the socket's buffer is
 * transferred with `offset = 32`).
 *
 * Handshake, RPC, reconnect policy and JSON parsing live on the main thread in
 * `EngineClient` (07 §3.3: the net worker never parses JSON-RPC bodies).
 */
export function createNetCore(post: PostToMain, openSocket: SocketFactory): NetCore {
  let socket: SocketLike | null = null;
  let decoder: FramePort | null = null;
  const header: Lxb1Header = createHeader();
  const reassemblers = new Map<number, Reassembler>();

  const detach = (s: SocketLike): void => {
    s.onopen = null;
    s.onmessage = null;
    s.onclose = null;
    s.onerror = null;
  };

  const onBinary = (data: ArrayBuffer): void => {
    const msg = new Uint8Array(data);
    const err = parseHeader(msg, header);
    if (err !== null) {
      post({ t: 'binary_error', error: err }, []);
      return;
    }
    let r = reassemblers.get(header.streamId);
    if (r === undefined) {
      // Multi-chunk frames are transferred away, so each needs its own buffer.
      r = new Reassembler(freshAllocator);
      reassemblers.set(header.streamId, r);
    }
    const f = r.push(header, msg);
    if (f === null) return;
    const out: StreamFrameMsg = {
      t: 'frame',
      kind: f.kind,
      flags: f.flags,
      streamId: f.streamId,
      seq: f.seq,
      epochLo: f.epochLo,
      frameTimeLo: f.frameTimeLo,
      frameTimeHi: f.frameTimeHi,
      buffer: f.bytes.buffer as ArrayBuffer,
      offset: f.bytes.byteOffset + f.offset,
      length: f.length,
    };
    if (decoder !== null && DECODE_ROUTED_KINDS.has(f.kind)) decoder.postMessage(out, [out.buffer]);
    else post(out, [out.buffer]);
  };

  const connect = (url: string): void => {
    if (socket !== null) {
      const old = socket;
      detach(old);
      old.close(NORMAL_CLOSURE, 'replaced');
      socket = null;
    }
    // Stream ids are per connection.
    reassemblers.clear();
    let s: SocketLike;
    try {
      s = openSocket(url, [LUXGRAPH_SUBPROTOCOL]);
    } catch (err) {
      post({ t: 'error', message: err instanceof Error ? err.message : String(err) }, []);
      post({ t: 'close', code: 1006, reason: 'connect failed', wasClean: false }, []);
      return;
    }
    s.binaryType = 'arraybuffer';
    socket = s;
    s.onopen = () => {
      post({ t: 'open', protocol: s.protocol }, []);
    };
    s.onmessage = (ev) => {
      const { data } = ev;
      if (typeof data === 'string') post({ t: 'text', data }, []);
      else if (data instanceof ArrayBuffer) onBinary(data);
      else post({ t: 'error', message: 'unexpected WebSocket message type' }, []);
    };
    s.onerror = () => {
      post({ t: 'error', message: 'WebSocket error' }, []);
    };
    s.onclose = (ev) => {
      if (socket === s) socket = null;
      detach(s);
      post({ t: 'close', code: ev.code, reason: ev.reason, wasClean: ev.wasClean }, []);
    };
  };

  const attachDecoder = (port: FramePort | null): void => {
    if (decoder !== null && decoder !== port) decoder.close();
    decoder = port;
  };

  return {
    attachDecoder,
    handle(msg) {
      switch (msg.t) {
        case 'connect':
          connect(msg.url);
          return;
        case 'send':
          if (socket !== null && socket.readyState === OPEN) socket.send(msg.text);
          else post({ t: 'send_failed', text: msg.text }, []);
          return;
        case 'close':
          socket?.close(msg.code ?? NORMAL_CLOSURE, msg.reason ?? '');
          return;
        case 'attach_decoder':
          attachDecoder(msg.port);
          return;
        case 'reset_stream':
          reassemblers.get(msg.streamId)?.reset();
          return;
        case 'get_stats':
          post(
            {
              t: 'stats',
              streams: [...reassemblers].map(([streamId, r]) => ({ streamId, ...r.stats })),
            },
            [],
          );
          return;
      }
    },
  };
}
