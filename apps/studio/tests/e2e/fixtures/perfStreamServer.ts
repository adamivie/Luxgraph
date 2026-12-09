/**
 * W13 (docs/dev/M1c-A2.md §3.13): a minimal engine endpoint for the renderer
 * perf test. It answers the hello and the calls the Studio's sync makes, and
 * pushes 1 M-pixel LXB1 `pixels` frames (rgb565, delta + LZ4, a keyframe
 * every 60 frames and on request, ≤ 1 MiB chunks) at 60 Hz to every open
 * `pixels` stream. Encoding 1 M pixels per frame in Node at 60 Hz is too slow,
 * so a ring of frames is encoded once with the mock engine's spec-exact
 * encoder (`tests/mock-engine/lxb1Encoder.ts`) and replayed with fresh `seq`
 * numbers.
 */

import { type AddressInfo } from 'node:net';

import { type WebSocket, WebSocketServer } from 'ws';

/** Ring length: two keyframe groups. */
const RING = 120;
const KEYFRAME_EVERY = 60;
const HZ = 60;

interface EncoderModule {
  readonly FORMAT: { readonly rgb565: number };
  readonly PixelStreamEncoder: new (o: {
    streamId: number;
    encoding: 'delta_lz4';
    keyframeEvery: number;
    sub: { firstPixel: number; count: number; format: number; tap: number; decimate: number };
  }) => { encode(pixels: Uint8Array, frameTimeNs: bigint): Uint8Array[] };
}

function isEncoderModule(v: unknown): v is EncoderModule {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { PixelStreamEncoder?: unknown }).PixelStreamEncoder === 'function' &&
    typeof (v as { FORMAT?: unknown }).FORMAT === 'object'
  );
}

/** One rgb565 frame: colour blocks of 4 096 pixels drifting over time (compressible, like real content). */
function frameBytes(count: number, t: number): Uint8Array {
  const out = new Uint8Array(count * 2);
  const dv = new DataView(out.buffer);
  for (let i = 0; i < count; i += 1) {
    const block = i >>> 12;
    const r = (block * 7 + t) & 31;
    const g = (block * 13 + t * 2) & 63;
    const b = (block * 3 + 31 - t) & 31;
    dv.setUint16(i * 2, (r << 11) | (g << 5) | b, true);
  }
  return out;
}

interface RingFrame {
  readonly keyframe: boolean;
  /** The frame's chunk messages (header + payload each). */
  readonly chunks: readonly Uint8Array[];
}

export interface PerfStreamServer {
  readonly url: string;
  /** `stream.update {force_keyframe}` calls received. */
  keyframeRequests(): number;
  /** Frames pushed so far (all streams). */
  framesSent(): number;
  readonly close: () => Promise<void>;
}

export async function startPerfStreamServer(pixels = 1_000_000): Promise<PerfStreamServer> {
  const modulePath = new URL('../../mock-engine/lxb1Encoder.ts', import.meta.url).href;
  const mod: unknown = await import(modulePath);
  if (!isEncoderModule(mod)) throw new Error('lxb1Encoder has no PixelStreamEncoder');
  // Stream id 1 is baked into the ring; every client of this fixture gets stream 1.
  const enc = new mod.PixelStreamEncoder({
    streamId: 1,
    encoding: 'delta_lz4',
    keyframeEvery: KEYFRAME_EVERY,
    sub: { firstPixel: 0, count: pixels, format: mod.FORMAT.rgb565, tap: 0, decimate: 1 },
  });
  const ring: RingFrame[] = [];
  for (let k = 0; k < RING; k += 1) {
    ring.push({
      keyframe: k % KEYFRAME_EVERY === 0,
      chunks: enc.encode(frameBytes(pixels, k), BigInt(k) * 16_666_667n),
    });
  }

  const wss = new WebSocketServer({ host: '127.0.0.1', port: 0, path: '/ws' });
  await new Promise<void>((resolve) => {
    wss.once('listening', resolve);
  });
  const { port } = wss.address() as AddressInfo;
  let keyframeRequests = 0;
  let sent = 0;
  let nextClient = 1;

  wss.on('connection', (ws: WebSocket) => {
    const clientId = nextClient++;
    let streaming = false;
    let seq = 0;
    let at = 0;
    let nextSub = 1;
    const reply = (id: unknown, result: unknown): void => {
      ws.send(JSON.stringify({ jsonrpc: '2.0', id, result }));
    };
    const fail = (id: unknown, method: string): void => {
      ws.send(
        JSON.stringify({
          jsonrpc: '2.0',
          id,
          error: { code: -32601, message: `method not found: ${method}`, data: { code: 'MethodNotFound', method } },
        }),
      );
    };
    const push = (): void => {
      if (!streaming || ws.readyState !== ws.OPEN) return;
      // Skip the push while the socket is still draining (the engine drops frames for slow clients too).
      if (ws.bufferedAmount > 8 * 1024 * 1024) return;
      const frame = ring[at % RING];
      at += 1;
      if (frame === undefined) return;
      for (const chunk of frame.chunks) {
        const msg = Buffer.from(chunk);
        msg.writeUInt32LE(seq >>> 0, 8);
        ws.send(msg);
      }
      seq += 1;
      sent += 1;
    };
    // Paced on a fixed grid like the engine's stream (01 §4: frame k is due at start + k·P), not
    // with `setInterval`, whose period restarts after each late callback: under host load that
    // drifted to ~55 frames/s, so the page could not decode 60 frames it was never sent. A tick
    // that comes late sends one frame and skips the ticks it missed (no catch-up bursts).
    const period = 1000 / HZ;
    const start = performance.now();
    let tick = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (): void => {
      tick += 1;
      const now = performance.now();
      const behind = Math.floor((now - start) / period);
      if (behind >= tick) tick = behind + 1;
      timer = setTimeout(
        () => {
          push();
          schedule();
        },
        Math.max(0, start + tick * period - now),
      );
    };
    schedule();
    ws.on('close', () => {
      clearTimeout(timer);
    });
    ws.on('message', (data: Buffer, isBinary: boolean) => {
      if (isBinary) return;
      let m: { id?: unknown; method?: unknown; params?: unknown };
      try {
        m = JSON.parse(data.toString('utf8')) as typeof m;
      } catch {
        return;
      }
      const method = typeof m.method === 'string' ? m.method : '';
      const p = typeof m.params === 'object' && m.params !== null ? (m.params as Record<string, unknown>) : {};
      if (m.id === undefined) return; // notifications (presence.set, live.set): nothing to do
      switch (method) {
        case 'session.hello':
          reply(m.id, {
            session: `P${String(clientId)}`,
            client_id: clientId,
            server: { name: 'lux-engine', version: '0.1.0-perf', build: null, os: 'linux-x86_64' },
            protocol: { major: 1, minor: 0 },
            role: 'owner',
            permissions: ['doc.read'],
            features: ['binary.v1'],
            doc_rev: 0,
            show_epoch: 1,
            limits: { max_text: 16_777_216, max_subs: 64, max_streams: 16, rate: { cmd_per_s: 500, live_per_s: 2000 } },
          });
          return;
        case 'sys.ping':
          reply(m.id, { t: p['t'], server_ns: Date.now() * 1_000_000 });
          return;
        case 'doc.snapshot':
          reply(m.id, { rev: 0, doc: {} });
          return;
        case 'sub.add':
          reply(m.id, { sub: nextSub++ });
          return;
        case 'sub.remove':
        case 'session.set':
        case 'stream.close':
          if (method === 'stream.close') streaming = false;
          reply(m.id, {});
          return;
        case 'stream.open':
          if (p['kind'] !== 'pixels') {
            reply(m.id, { stream_id: 2 });
            return;
          }
          reply(m.id, { stream_id: 1 });
          // Start on a keyframe once the client knows the stream id.
          setTimeout(() => {
            at = 0;
            streaming = true;
          }, 0);
          return;
        case 'stream.update':
          if (p['force_keyframe'] === true) {
            keyframeRequests += 1;
            at = Math.ceil(at / KEYFRAME_EVERY) * KEYFRAME_EVERY;
          }
          reply(m.id, {});
          return;
        default:
          fail(m.id, method);
      }
    });
  });

  return {
    url: `ws://127.0.0.1:${String(port)}/ws`,
    keyframeRequests: () => keyframeRequests,
    framesSent: () => sent,
    close: () =>
      new Promise<void>((resolve) => {
        for (const c of wss.clients) c.terminate();
        wss.close(() => {
          resolve();
        });
      }),
  };
}
