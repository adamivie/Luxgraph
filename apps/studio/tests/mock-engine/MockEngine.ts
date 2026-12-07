/**
 * In-process fake engine (07 §27.4 `tests/mock-engine`) implementing the
 * protocol subset the Studio uses (01 §10): `session.hello` (token auth,
 * version check, resume with a patch-history ring and 60 s session retention),
 * `session.set/bye`, `sys.ping`, `doc.snapshot/get`, `cmd.apply` (`Set`
 * commands, per-session seq dedupe), `sub.add/remove`, `stream.open/close/
 * update`, `gesture.begin/end` (with preemption), `live.set/release`.
 *
 * It plugs into the real net core via {@link MockEngine.socketFactory}, so tests
 * exercise `createNetCore` + `EngineClient` + the state layer end to end.
 * Delivery is asynchronous (microtasks) in both directions, like a socket.
 * Test controls: drop connections, refuse connects, hold responses, inject
 * patches / resets / binary frames, override method handlers.
 */

import { type SocketFactory, type SocketLike } from '@/net';

import { encodeMessage, encodeValuesPayload, KIND, type ValuesEntry } from './lxb1Encoder';

type Json = unknown;

export interface MockPatch {
  readonly rev: number;
  readonly base_rev: number;
  readonly ops: readonly Json[];
  readonly origin: { readonly client: number; readonly kind: string; readonly label?: string; readonly seq?: number };
}

interface Session {
  readonly id: string;
  readonly clientId: number;
  readonly dedupe: Map<number, Json>;
  readonly subs: Map<number, { topic: string; filter?: unknown }>;
  readonly streams: Map<number, { kind: string; params: unknown; forceKeyframes: number }>;
  conn: Conn | null;
  disconnectedAt: number | null;
  mode: 'edit' | 'show';
}

export interface ReceivedMessage {
  readonly method: string;
  readonly params: unknown;
  readonly id: number | string | null;
}

class Conn {
  session: Session | null = null;
  helloDone = false;
  open = true;
  readonly received: ReceivedMessage[] = [];
  readonly socket: MockSocket;
  constructor(socket: MockSocket) {
    this.socket = socket;
  }
}

/** The client side of a mock connection. */
export class MockSocket implements SocketLike {
  binaryType: BinaryType = 'blob';
  readyState = 0;
  protocol = '';
  onopen: ((ev: Event) => unknown) | null = null;
  onmessage: ((ev: MessageEvent<unknown>) => unknown) | null = null;
  onclose: ((ev: CloseEvent) => unknown) | null = null;
  onerror: ((ev: Event) => unknown) | null = null;
  conn: Conn | null = null;
  private readonly engine: MockEngine;
  readonly url: string;

  constructor(engine: MockEngine, url: string) {
    this.engine = engine;
    this.url = url;
  }

  send(data: string): void {
    if (this.readyState !== 1) throw new Error('send on a socket that is not open');
    const c = this.conn;
    queueMicrotask(() => {
      if (c?.open === true) this.engine.receive(c, data);
    });
  }

  close(code = 1000, reason = ''): void {
    if (this.readyState >= 2) return;
    this.readyState = 2;
    const c = this.conn;
    queueMicrotask(() => {
      if (c !== null) this.engine.connClosed(c);
      this.deliverClose(code, reason, true);
    });
  }

  /** Server-initiated close / network drop. */
  deliverClose(code: number, reason: string, wasClean: boolean): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.(new CloseEvent('close', { code, reason, wasClean }));
  }

  deliverText(text: string): void {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent('message', { data: text }));
  }

  deliverBinary(buf: ArrayBuffer): void {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent('message', { data: buf }));
  }
}

export interface MockEngineOptions {
  /** Required token; null = `auth.mode = "none"`. */
  readonly token?: string | null;
  readonly doc?: Record<string, Json>;
  readonly now?: () => number;
  readonly sessionRetentionMs?: number;
  /** Patch history ring size in revs (01 §10.9: 2 000). */
  readonly ringSize?: number;
  readonly serverMinor?: number;
  readonly supportedMajors?: readonly number[];
}

export type MethodHandler = (params: unknown, conn: Conn) => Json;

/** `gesture` is a `u64` on the wire (`lux-api` `GestureBegin`); anything else is rejected like serde would. */
function gestureIdOf(p: Record<string, unknown>): number {
  const g = p['gesture'];
  if (typeof g !== 'number' || !Number.isSafeInteger(g) || g < 0) {
    throw new RpcFailure(-32602, 'invalid params: gesture must be a u64', { code: 'InvalidParams' });
  }
  return g;
}

export class RpcFailure extends Error {
  readonly code: number;
  readonly data: Json;
  constructor(code: number, message: string, data: Json) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

function isRec(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

function pointerTokens(p: string): string[] {
  return p === ''
    ? []
    : p
        .slice(1)
        .split('/')
        .map((t) => t.replace(/~1/g, '/').replace(/~0/g, '~'));
}

export class MockEngine {
  doc: Record<string, Json>;
  rev = 0;
  epoch = 1;
  readonly ring: MockPatch[] = [];
  readonly sessions = new Map<string, Session>();
  readonly conns = new Set<Conn>();
  readonly sockets: MockSocket[] = [];
  /** Handlers that replace the built-in ones (tests). */
  readonly overrides = new Map<string, MethodHandler>();
  /** Methods whose responses are held until {@link releaseHeld}. */
  readonly hold = new Set<string>();
  refuseConnections = false;
  token: string | null;
  private readonly held: (() => void)[] = [];
  private nextClientId = 1;
  private nextSession = 1;
  private nextSub = 1;
  private nextStream = 1;
  private readonly gestures = new Map<string, { conn: Conn; gesture: number; clientId: number }>();
  readonly live = new Map<string, number>();
  private readonly o: MockEngineOptions;
  private readonly now: () => number;

  constructor(o: MockEngineOptions = {}) {
    this.o = o;
    this.token = o.token === undefined ? 'test-token' : o.token;
    this.doc = clone(o.doc ?? { tracks: {}, stage: { props: {} } });
    this.now = o.now ?? (() => Date.now());
  }

  readonly socketFactory: SocketFactory = (url) => {
    const s = new MockSocket(this, url);
    this.sockets.push(s);
    queueMicrotask(() => {
      if (this.refuseConnections) {
        s.deliverClose(1006, '', false);
        return;
      }
      const c = new Conn(s);
      s.conn = c;
      this.conns.add(c);
      s.readyState = 1;
      s.protocol = 'luxgraph.v1';
      s.onopen?.(new Event('open'));
    });
    return s;
  };

  // ------------------------------------------------------------ test controls

  /** Abruptly drops every connection (network loss). */
  dropAll(code = 1006): void {
    for (const c of [...this.conns]) {
      this.connClosed(c);
      c.socket.deliverClose(code, '', false);
    }
  }

  releaseHeld(): void {
    for (const f of this.held.splice(0)) f();
  }

  /** Applies ops as another client's edit and broadcasts the patch. */
  injectPatch(ops: readonly Json[], origin: MockPatch['origin'] = { client: 999, kind: 'script' }): MockPatch {
    for (const op of ops) this.applyOp(op);
    return this.commitPatch(ops, origin, null);
  }

  /** Sends a raw notification to all handshaken connections. */
  notifyAll(method: string, params: Json): void {
    for (const c of this.conns) if (c.helloDone) this.send(c, { jsonrpc: '2.0', method, params });
  }

  /** Sends a `doc.patch` without applying it (for gap / ordering tests). */
  sendRawPatch(p: MockPatch, to?: Conn): void {
    for (const c of to === undefined ? this.conns : [to])
      if (c.helloDone) this.send(c, { jsonrpc: '2.0', method: 'doc.patch', params: p });
  }

  sendBinary(msg: Uint8Array, to?: Conn): void {
    for (const c of to === undefined ? this.conns : [to]) {
      const copy = msg.slice().buffer;
      queueMicrotask(() => {
        c.socket.deliverBinary(copy);
      });
    }
  }

  /** Emits a `values` frame on every open values stream. */
  emitValues(entries: readonly ValuesEntry[], seq = 0): void {
    const payload = encodeValuesPayload(entries);
    for (const c of this.conns) {
      for (const [id, st] of c.session?.streams ?? []) {
        if (st.kind !== 'values') continue;
        this.sendBinary(
          encodeMessage(
            {
              kind: KIND.values,
              flags: 1,
              streamId: id,
              seq,
              epochLo: this.epoch,
              frameTimeNs: 0n,
              chunkIndex: 0,
              chunkCount: 1,
            },
            payload,
          ),
          c,
        );
      }
    }
  }

  connections(): Conn[] {
    return [...this.conns];
  }

  allReceived(method?: string): ReceivedMessage[] {
    const all = this.sockets.flatMap((s) => s.conn?.received ?? []);
    return method === undefined ? all : all.filter((m) => m.method === method);
  }

  // ------------------------------------------------------------ transport

  receive(c: Conn, text: string): void {
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      this.send(c, { jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
      return;
    }
    for (const m of Array.isArray(msg) ? msg : [msg]) this.dispatch(c, m);
  }

  connClosed(c: Conn): void {
    if (!c.open) return;
    c.open = false;
    this.conns.delete(c);
    if (c.session?.conn === c) {
      c.session.conn = null;
      c.session.disconnectedAt = this.now();
    }
    for (const [path, g] of [...this.gestures]) if (g.conn === c) this.gestures.delete(path);
  }

  private send(c: Conn, msg: Json): void {
    const text = JSON.stringify(msg);
    queueMicrotask(() => {
      if (c.open) c.socket.deliverText(text);
    });
  }

  private dispatch(c: Conn, m: unknown): void {
    if (!isRec(m) || typeof m['method'] !== 'string') return;
    const method = m['method'];
    const id = typeof m['id'] === 'number' || typeof m['id'] === 'string' ? m['id'] : null;
    c.received.push({ method, params: m['params'], id });
    if (!c.helloDone && method !== 'session.hello') {
      if (id !== null)
        this.reply(c, id, method, () => {
          throw new RpcFailure(-32600, 'hello first', { code: 'InvalidRequest', message: 'hello first' });
        });
      return;
    }
    const run = (): Json => {
      const o = this.overrides.get(method);
      if (o !== undefined) return o(m['params'], c);
      return this.handle(method, m['params'], c);
    };
    if (id === null) {
      try {
        run();
      } catch {
        /* notifications have no response */
      }
      return;
    }
    if (this.hold.has(method))
      this.held.push(() => {
        this.reply(c, id, method, run);
      });
    else this.reply(c, id, method, run);
  }

  private reply(c: Conn, id: number | string, _method: string, run: () => Json): void {
    try {
      const result = run();
      this.send(c, { jsonrpc: '2.0', id, result });
    } catch (err) {
      if (err instanceof RpcFailure)
        this.send(c, { jsonrpc: '2.0', id, error: { code: err.code, message: err.message, data: err.data } });
      else
        this.send(c, {
          jsonrpc: '2.0',
          id,
          error: {
            code: -32603,
            message: String(err),
            data: { code: 'Internal', message: String(err), incident: '0' },
          },
        });
    }
  }

  // ------------------------------------------------------------ methods

  private handle(method: string, params: unknown, c: Conn): Json {
    const p = isRec(params) ? params : {};
    switch (method) {
      case 'session.hello':
        return this.hello(p, c);
      case 'session.bye':
        return {};
      case 'session.set': {
        const s = this.sessionOf(c);
        if (p['mode'] === 'edit' || p['mode'] === 'show') s.mode = p['mode'];
        return {};
      }
      case 'sys.ping':
        return { t: p['t'], server_ns: this.now() * 1e6 + 5e9 };
      case 'doc.snapshot':
        return { rev: this.rev, doc: clone(this.doc) };
      case 'doc.get':
        return { rev: this.rev, value: this.getAt(typeof p['path'] === 'string' ? p['path'] : '') };
      case 'cmd.apply':
        return this.apply(p, c);
      case 'sub.add': {
        const s = this.sessionOf(c);
        const id = this.nextSub++;
        s.subs.set(id, { topic: String(p['topic']), filter: p['filter'] });
        return { sub: id };
      }
      case 'sub.remove': {
        this.sessionOf(c).subs.delete(Number(p['sub']));
        return {};
      }
      case 'stream.open': {
        const id = this.nextStream++;
        this.sessionOf(c).streams.set(id, { kind: String(p['kind']), params: p['params'], forceKeyframes: 0 });
        return { stream_id: id };
      }
      case 'stream.close': {
        const s = this.sessionOf(c);
        if (!s.streams.delete(Number(p['stream_id']))) {
          throw new RpcFailure(-32004, 'no such stream', {
            code: 'NotFound',
            what: 'stream',
            id: String(p['stream_id']),
          });
        }
        return {};
      }
      case 'stream.update': {
        const st = this.sessionOf(c).streams.get(Number(p['stream_id']));
        if (st === undefined)
          throw new RpcFailure(-32004, 'no such stream', {
            code: 'NotFound',
            what: 'stream',
            id: String(p['stream_id']),
          });
        if (p['force_keyframe'] === true) st.forceKeyframes++;
        return {};
      }
      case 'gesture.begin':
        return this.gestureBegin(p, c);
      case 'gesture.end':
        return this.gestureEnd(p, c);
      case 'live.set': {
        const items = Array.isArray(p['items']) ? p['items'] : [p];
        for (const it of items)
          if (isRec(it) && typeof it['path'] === 'string' && typeof it['value'] === 'number')
            this.live.set(it['path'], it['value']);
        return {};
      }
      case 'live.release':
        if (typeof p['path'] === 'string') this.live.delete(p['path']);
        return {};
      default:
        throw new RpcFailure(-32601, `method not found: ${method}`, { code: 'MethodNotFound', method });
    }
  }

  private sessionOf(c: Conn): Session {
    if (c.session === null)
      throw new RpcFailure(-32600, 'no session', { code: 'InvalidRequest', message: 'no session' });
    return c.session;
  }

  private hello(p: Record<string, unknown>, c: Conn): Json {
    const proto = isRec(p['protocol']) ? p['protocol'] : {};
    const supported = this.o.supportedMajors ?? [1];
    if (!supported.includes(Number(proto['major']))) {
      // The engine sends the error response, then closes (a later task than the reply).
      setTimeout(() => {
        c.socket.close(4426, 'version mismatch');
      }, 0);
      throw new RpcFailure(-32013, 'version mismatch', { code: 'VersionMismatch', supported });
    }
    if (this.token !== null) {
      const auth = isRec(p['auth']) ? p['auth'] : {};
      if (auth['token'] !== this.token) throw new RpcFailure(-32001, 'unauthorized', { code: 'Unauthorized' });
    }
    const minor = Math.min(Number(proto['minor'] ?? 0), this.o.serverMinor ?? 0);
    const resumeReq = isRec(p['resume']) ? p['resume'] : null;
    let resume: 'ok' | 'resync_required' | undefined;
    let session: Session | null = null;
    let replay: MockPatch[] = [];
    if (resumeReq !== null) {
      const s = this.sessions.get(String(resumeReq['session']));
      const docRev = Number(resumeReq['doc_rev']);
      const retained =
        s?.conn === null &&
        s.disconnectedAt !== null &&
        this.now() - s.disconnectedAt <= (this.o.sessionRetentionMs ?? 60_000);
      const oldest = this.ring[0]?.base_rev ?? this.rev;
      if (retained && docRev >= oldest && docRev <= this.rev) {
        session = s;
        resume = 'ok';
        replay = this.ring.filter((x) => x.rev > docRev);
      } else {
        resume = 'resync_required';
      }
    }
    if (session === null) {
      session = {
        id: `S${this.nextSession++}`,
        clientId: this.nextClientId++,
        dedupe: new Map(),
        subs: new Map(),
        streams: new Map(),
        conn: null,
        disconnectedAt: null,
        mode: 'edit',
      };
      this.sessions.set(session.id, session);
    }
    session.conn = c;
    session.disconnectedAt = null;
    c.session = session;
    c.helloDone = true;
    const s = session;
    for (const r of replay)
      queueMicrotask(() => {
        this.sendPatchTo(c, s, r);
      });
    return {
      session: session.id,
      client_id: session.clientId,
      server: { name: 'lux-engine', version: '0.0.0-mock', build: 'mock', os: 'test' },
      protocol: { major: 1, minor },
      role: 'editor',
      permissions: ['doc.edit', 'live.*'],
      features: ['patches.v1', 'binary.v1'],
      doc_rev: this.rev,
      show_epoch: this.epoch,
      ...(resume === undefined ? {} : { resume }),
      limits: { max_text: 16777216, max_subs: 64, rate: { cmd_per_s: 500, live_per_s: 2000 } },
    };
  }

  private apply(p: Record<string, unknown>, c: Conn): Json {
    const s = this.sessionOf(c);
    const seq = Number(p['seq']);
    const cached = s.dedupe.get(seq);
    if (cached !== undefined) return cached;
    const commands = Array.isArray(p['commands']) ? p['commands'] : [];
    const ops: Json[] = [];
    const before = clone(this.doc);
    try {
      commands.forEach((cmd, index) => {
        if (!isRec(cmd) || cmd['kind'] !== 'set' || !isRec(cmd['args'])) {
          throw new RpcFailure(-32602, 'unsupported command', {
            code: 'InvalidParams',
            message: 'unsupported command',
            path: null,
          });
        }
        const path = String(cmd['args']['path']);
        const value = cmd['args']['value'];
        if (isRec(value) && value['__reject'] === true) {
          throw new RpcFailure(-32010, 'validation failed', {
            code: 'ValidationFailed',
            index,
            reason: { Other: { message: 'rejected by test' } },
          });
        }
        const exists = this.getAt(path) !== undefined;
        const op = { op: exists ? 'replace' : 'add', path, value };
        this.applyOp(op);
        ops.push(op);
      });
    } catch (err) {
      this.doc = before;
      throw err;
    }
    const label = typeof p['label'] === 'string' ? p['label'] : 'Set';
    const patch = this.commitPatch(ops, { client: s.clientId, kind: 'studio-web', label, seq }, s);
    const result = { rev: patch.rev, created: [], undo_entry: patch.rev, diagnostics: [] };
    s.dedupe.set(seq, result);
    return result;
  }

  private gestureBegin(p: Record<string, unknown>, c: Conn): Json {
    const s = this.sessionOf(c);
    const gesture = gestureIdOf(p);
    const paths = Array.isArray(p['paths']) ? p['paths'].map(String) : [];
    const preempted: number[] = [];
    for (const path of paths) {
      const holder = this.gestures.get(path);
      if (holder !== undefined && holder.conn !== c) {
        preempted.push(holder.clientId);
        this.send(holder.conn, {
          jsonrpc: '2.0',
          method: 'gesture.preempted',
          params: { gesture: holder.gesture, path, by: s.clientId },
        });
      }
      this.gestures.set(path, { conn: c, gesture, clientId: s.clientId });
    }
    return { owned: paths.map(() => true), preempted };
  }

  private gestureEnd(p: Record<string, unknown>, c: Conn): Json {
    const s = this.sessionOf(c);
    const gesture = gestureIdOf(p);
    const mine = [...this.gestures].filter(([, g]) => g.conn === c && g.gesture === gesture).map(([path]) => path);
    for (const path of mine) this.gestures.delete(path);
    if (p['commit'] !== true || !isRec(p['final'])) {
      for (const path of mine) this.live.delete(path);
      return {};
    }
    const ops: Json[] = [];
    for (const [path, value] of Object.entries(p['final'])) {
      if (!mine.includes(path)) continue;
      const op = { op: this.getAt(path) === undefined ? 'add' : 'replace', path, value };
      this.applyOp(op);
      ops.push(op);
      this.live.delete(path);
    }
    if (ops.length === 0) return {};
    const patch = this.commitPatch(ops, { client: s.clientId, kind: 'studio-web', label: 'Gesture' }, null);
    return { undo_entry: patch.rev };
  }

  // ------------------------------------------------------------ document

  private commitPatch(ops: readonly Json[], origin: MockPatch['origin'], originSession: Session | null): MockPatch {
    const patch: MockPatch = { rev: this.rev + 1, base_rev: this.rev, ops: clone(ops), origin };
    this.rev = patch.rev;
    this.ring.push(patch);
    while (this.ring.length > (this.o.ringSize ?? 2000)) this.ring.shift();
    for (const s of this.sessions.values()) {
      if (s.conn === null) continue;
      const own = s === originSession;
      const { seq: _seq, ...rest } = patch.origin;
      this.sendPatchTo(s.conn, s, own ? patch : { ...patch, origin: rest });
    }
    return patch;
  }

  private sendPatchTo(c: Conn, s: Session, p: MockPatch): void {
    const subscribed = [...s.subs.values()].some((x) => x.topic === 'doc.patch');
    if (!subscribed || !c.open) return;
    this.send(c, { jsonrpc: '2.0', method: 'doc.patch', params: p });
  }

  getAt(pointer: string): Json {
    let cur: unknown = this.doc;
    for (const t of pointerTokens(pointer)) {
      if (Array.isArray(cur)) cur = cur[Number(t)];
      else if (isRec(cur) && Object.prototype.hasOwnProperty.call(cur, t)) cur = cur[t];
      else return undefined;
    }
    return cur;
  }

  private applyOp(op: unknown): void {
    if (!isRec(op)) throw new Error('bad op');
    const tokens = pointerTokens(String(op['path']));
    const last = tokens.pop();
    if (last === undefined) {
      if (isRec(op['value'])) this.doc = clone(op['value']);
      return;
    }
    let parent: unknown = this.doc;
    for (const t of tokens) {
      if (Array.isArray(parent)) parent = parent[Number(t)];
      else if (isRec(parent)) {
        if (!(t in parent)) parent[t] = {};
        parent = parent[t];
      }
    }
    if (Array.isArray(parent)) {
      const i = last === '-' ? parent.length : Number(last);
      if (op['op'] === 'remove') parent.splice(i, 1);
      else if (op['op'] === 'add') parent.splice(i, 0, clone(op['value']));
      else parent[i] = clone(op['value']);
    } else if (isRec(parent)) {
      if (op['op'] === 'remove') Reflect.deleteProperty(parent, last);
      else parent[last] = clone(op['value']);
    }
  }
}
