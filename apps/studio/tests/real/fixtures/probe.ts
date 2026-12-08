/**
 * A second, scripted client of the real engine (`kind: "script"`, owner token
 * from the runtime file, 01 §2.3). Tests use it to check what the engine
 * itself holds, independently of the page under test:
 *
 * - `doc.get` reads document values (did the fader gesture commit?);
 * - a `pixels` stream (master tap, rgb8, the engine's default encoding:
 *   keyframes + XOR deltas, LZ4) decoded with the Studio's own LXB1 code
 *   (`Reassembler` + `PixelStreamDecoder`), so assertions run on the exact
 *   pixel bytes the engine renders, through the same decoder the preview uses.
 */

import WebSocket from 'ws';

import { createHeader, Lxb1Kind, parseHeader, Reassembler } from '../../../src/preview/lxb1';
import { PixelStreamDecoder } from '../../../src/preview/pixelDecoder';
import { type EngineProcess } from './engine';

const CALL_TIMEOUT_MS = 10_000;

interface RpcReply {
  readonly id?: unknown;
  readonly result?: unknown;
  readonly error?: unknown;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Summary of one decoded master frame. */
export interface PixelFrame {
  /** rgb8 bytes, `count × 3`. */
  readonly rgb: Uint8Array;
  readonly count: number;
  /** Sum of every channel byte. */
  readonly sum: number;
  readonly frozen: boolean;
}

export class EngineProbe {
  private readonly ws: WebSocket;
  private nextId = 1;
  private seq = 0;
  private readonly pending = new Map<number, (reply: RpcReply) => void>();
  private readonly header = createHeader();
  private readonly reassembler = new Reassembler();
  private readonly decoder: PixelStreamDecoder;
  private latest: PixelFrame | null = null;
  private decoded = 0;
  private decodeErrors: string[] = [];
  private closed = false;
  /** Features the engine advertised in its `session.hello` reply (`meters.v1`, `clips.v1`, …). */
  serverFeatures: readonly string[] = [];
  /** Latest params per notification method (`live.state`, `ctl.slots`, …) once subscribed. */
  private readonly notes = new Map<string, unknown>();

  private constructor(ws: WebSocket) {
    this.ws = ws;
    this.decoder = new PixelStreamDecoder({
      onKeyframeNeeded: (streamId) => {
        void this.call('stream.update', { stream_id: streamId, force_keyframe: true }).catch(() => undefined);
      },
    });
    ws.on('message', (data: Buffer, isBinary: boolean) => {
      if (isBinary) this.onBinary(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      else this.onText(data.toString('utf8'));
    });
    ws.on('close', () => {
      this.closed = true;
      for (const resolve of this.pending.values()) resolve({ error: { message: 'connection closed' } });
      this.pending.clear();
    });
  }

  /** Connects with the owner token and opens the master pixel stream. */
  static async connect(engine: EngineProcess): Promise<EngineProbe> {
    const origin = `http://127.0.0.1:${String(engine.port)}`;
    const ws = new WebSocket(`ws://127.0.0.1:${String(engine.port)}/ws`, 'luxgraph.v1', {
      headers: { Origin: origin },
    });
    await new Promise<void>((resolve, reject) => {
      ws.once('open', () => {
        resolve();
      });
      ws.once('error', reject);
    });
    const probe = new EngineProbe(ws);
    const hello = await probe.call('session.hello', {
      protocol: { major: 1, minor: 0 },
      client: { name: 'e2e-probe', version: '0', kind: 'script' },
      auth: { token: engine.ownerToken },
      // Everything the Studio negotiates (`CLIENT_FEATURES`), so `serverFeatures` reports what a
      // Studio gets from this engine.
      features: ['binary.v1', 'presence', 'meters.v1', 'clips.v1', 'resume.v1'],
    });
    if (isRecord(hello) && Array.isArray(hello['features'])) {
      probe.serverFeatures = hello['features'].filter((f): f is string => typeof f === 'string');
    }
    await probe.call('stream.open', { kind: 'pixels', rate_hz: 20, params: { tap: 'master', format: 'rgb8' } });
    return probe;
  }

  /** JSON-RPC call; rejects with the engine's error. */
  call(method: string, params: unknown): Promise<unknown> {
    if (this.closed) return Promise.reject(new Error(`${method}: probe connection closed`));
    return new Promise((resolve, reject) => {
      const id = this.nextId++;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method}: no reply within ${String(CALL_TIMEOUT_MS)} ms`));
      }, CALL_TIMEOUT_MS);
      this.pending.set(id, (reply) => {
        clearTimeout(timer);
        this.pending.delete(id);
        if (reply.error !== undefined) reject(new Error(`${method}: ${JSON.stringify(reply.error)}`));
        else resolve(reply.result);
      });
      this.ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
    });
  }

  /**
   * `cmd.apply` of `commands` as one envelope (01 §6.2). `seq` defaults to the next number of
   * this probe's own sequence; pass an earlier one to retransmit (the engine must not apply a
   * seq twice, 01 §10.9).
   */
  async apply(commands: readonly unknown[], seq?: number): Promise<{ readonly seq: number; readonly result: unknown }> {
    const s = seq ?? ++this.seq;
    const result = await this.call('cmd.apply', { seq: s, commands });
    return { seq: s, result };
  }

  /** The document value at `path` (01 §10.3 `doc.get`). */
  async docGet(path: string): Promise<unknown> {
    const r = await this.call('doc.get', { path });
    if (!isRecord(r) || !('value' in r)) throw new Error(`doc.get ${path}: unexpected reply ${JSON.stringify(r)}`);
    return r['value'];
  }

  /** Subscribes to `live.state` and `ctl.slots` (01 §10.6) so `isLive` / `session` can answer. */
  async watchLive(): Promise<void> {
    await this.call('sub.add', { topic: 'ctl.slots' });
    await this.call('sub.add', { topic: 'live.state' });
    // The slot table is pushed per epoch; ask for the current one too (`ctl.slots` request).
    if (!this.notes.has('ctl.slots')) {
      const slots = await this.call('ctl.slots', {});
      if (isRecord(slots) && Array.isArray(slots['slots']) && !this.notes.has('ctl.slots'))
        this.notes.set('ctl.slots', slots);
    }
  }

  /** The slot index of a live parameter path (`/master/intensity`), or null. */
  slotOf(path: string): number | null {
    const msg = this.notes.get('ctl.slots');
    if (!isRecord(msg) || !Array.isArray(msg['slots'])) return null;
    for (const s of msg['slots'] as unknown[])
      if (isRecord(s) && s['path'] === path && typeof s['slot'] === 'number') return s['slot'];
    return null;
  }

  /** The parameter holds a live override (its `live_slots` mask bit), per the latest `live.state`. */
  isLive(path: string): boolean {
    const slot = this.slotOf(path);
    const msg = this.notes.get('live.state');
    if (slot === null || !isRecord(msg) || !Array.isArray(msg['live_slots'])) return false;
    return (msg['live_slots'] as unknown[]).includes(slot);
  }

  /** The clip session grid of the latest `live.state` (01 §10.6, `TrackSessionMsg[]`). */
  session(): readonly Record<string, unknown>[] {
    const msg = this.notes.get('live.state');
    if (!isRecord(msg) || !Array.isArray(msg['session'])) return [];
    return (msg['session'] as unknown[]).filter(isRecord);
  }

  /** `history.list` entry count (01 §6.5). */
  async historyLength(): Promise<number> {
    const r = await this.call('history.list', {});
    if (isRecord(r) && Array.isArray(r['entries'])) return r['entries'].length;
    if (Array.isArray(r)) return r.length;
    throw new Error(`history.list: unexpected reply ${JSON.stringify(r)}`);
  }

  /** `doc.snapshot` (`{rev, doc}`). */
  async snapshot(): Promise<{ readonly rev: number; readonly doc: unknown }> {
    const r = await this.call('doc.snapshot', {});
    if (!isRecord(r) || typeof r['rev'] !== 'number') throw new Error(`doc.snapshot: unexpected reply`);
    return { rev: r['rev'], doc: r['doc'] };
  }

  /** `sys.status` (`EngineStatus`). */
  async status(): Promise<Record<string, unknown>> {
    const r = await this.call('sys.status', {});
    if (!isRecord(r)) throw new Error(`sys.status: unexpected reply ${JSON.stringify(r)}`);
    return r;
  }

  /** The latest decoded master frame, or null before the first one. */
  get frame(): PixelFrame | null {
    return this.latest;
  }

  /** Sum of every channel byte of the latest frame (null before the first one). */
  get brightness(): number | null {
    return this.latest?.sum ?? null;
  }

  /** Frames decoded so far. */
  get frames(): number {
    return this.decoded;
  }

  /** Decoder errors (an engine/decoder protocol mismatch); tests expect none. */
  get errors(): readonly string[] {
    return this.decodeErrors;
  }

  close(): void {
    this.closed = true;
    this.ws.close();
  }

  private onText(text: string): void {
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      this.decodeErrors.push(`non-JSON text frame: ${text.slice(0, 80)}`);
      return;
    }
    if (!isRecord(msg)) return;
    if (typeof msg['method'] === 'string' && msg['id'] === undefined) {
      this.notes.set(msg['method'], msg['params']);
      return;
    }
    if (typeof msg['id'] !== 'number') return;
    this.pending.get(msg['id'])?.(msg);
  }

  private onBinary(msg: Uint8Array): void {
    const err = parseHeader(msg, this.header);
    if (err !== null) {
      this.decodeErrors.push(`LXB1 header: ${err}`);
      return;
    }
    if (this.header.kind !== Lxb1Kind.pixels) return;
    const frame = this.reassembler.push(this.header, msg);
    if (frame === null) return;
    const r = this.decoder.decode(frame);
    if (r.status === 'error') {
      this.decodeErrors.push(`pixels seq ${String(r.seq)}: ${r.error ?? 'unknown'}`);
      return;
    }
    if (r.status !== 'ok') return;
    const rgb = r.pixels.slice();
    let sum = 0;
    for (const b of rgb) sum += b;
    this.latest = { rgb, count: r.count, sum, frozen: r.frozen };
    this.decoded++;
  }
}

/** Sum of the rgb8 bytes of pixels `[first, end)`. */
export function sumRange(frame: PixelFrame, first: number, end: number): number {
  let sum = 0;
  for (let i = first * 3; i < end * 3 && i < frame.rgb.length; i++) sum += frame.rgb[i] ?? 0;
  return sum;
}
