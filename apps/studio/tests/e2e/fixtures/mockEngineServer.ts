/**
 * A real WebSocket endpoint for e2e tests, backed by the in-process
 * MockEngine with the M1a emulation layer (tests/unit/support/m1aEngine.ts).
 * Each browser connection is bridged to one MockSocket; test controls (drop,
 * refuse, inspect received messages and the document) act on the engine.
 */

import { type AddressInfo } from 'node:net';

import { type WebSocket, WebSocketServer } from 'ws';

/** The parts of a MockSocket the bridge drives (structural; the engine module is loaded at run time). */
interface BridgedSocket {
  onopen: ((ev: unknown) => unknown) | null;
  onmessage: ((ev: { readonly data: unknown }) => unknown) | null;
  onclose: ((ev: { readonly code: number; readonly reason: string }) => unknown) | null;
  /** WebSocket ready state (0 connecting, 1 open, 2 closing, 3 closed). */
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export interface ReceivedMessage {
  readonly method: string;
  readonly params: unknown;
}

export interface EngineControls {
  socketFactory(url: string): BridgedSocket;
  refuseConnections: boolean;
  dropAll(code?: number): void;
  allReceived(method?: string): ReceivedMessage[];
  getAt(pointer: string): unknown;
  /** Publishes device health (the M1 engine publishes none; the Output table shows it when present). */
  setDevices(payload: unknown): void;
  /** Patches `engine.status` (Perform/Show goldens: show lock, armed, blackout). */
  setStatus(patch: Record<string, unknown>): void;
  /** Scripts a shader node's build state (`shader.status`; M1c B3 editor e2e). */
  setShaderState(node: string, state: string, diagnostics?: readonly unknown[]): void;
  /** Open `node_tap` streams across every session (node editor e2e, test 8). */
  openNodeTaps(): number;
  /** The engine's live override on a doc path (Show mode controls), else undefined. */
  liveValueOf(path: string): unknown;
  /** The document revision. */
  readonly rev: number;
  /** The slot holds a live override. */
  isLive(path: string): boolean;
  /** `engine.status` as the mock publishes it (show lock holder). */
  readonly status: { readonly show_lock?: unknown };
}

export interface M1aControls {
  readonly engine: EngineControls;
  undoLabels(): string[];
}

interface M1aModule {
  readonly createM1aEngine: (opts?: Record<string, unknown>) => M1aControls;
  readonly demoDocument: () => Record<string, unknown>;
}

function isM1aModule(v: unknown): v is M1aModule {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { createM1aEngine?: unknown }).createM1aEngine === 'function' &&
    typeof (v as { demoDocument?: unknown }).demoDocument === 'function'
  );
}

/** Node 22 has no global CloseEvent; the MockEngine constructs one when it closes a socket. */
function ensureCloseEvent(): void {
  if (typeof (globalThis as { CloseEvent?: unknown }).CloseEvent === 'function') return;
  class CloseEventPolyfill extends Event {
    readonly code: number;
    readonly reason: string;
    readonly wasClean: boolean;
    constructor(type: string, init: { code?: number; reason?: string; wasClean?: boolean } = {}) {
      super(type);
      this.code = init.code ?? 0;
      this.reason = init.reason ?? '';
      this.wasClean = init.wasClean ?? false;
    }
  }
  Object.defineProperty(globalThis, 'CloseEvent', { value: CloseEventPolyfill, configurable: true, writable: true });
}

export interface MockEngineServer {
  readonly url: string;
  readonly m1a: M1aControls;
  readonly close: () => Promise<void>;
}

export interface MockEngineServerOptions {
  /** Replaces the demo document's `stage` (Output goldens: conflicts, overflow). */
  readonly stage?: Record<string, unknown>;
  /** Graphs merged over the demo document's `graphs` (node editor e2e: a 12-node graph). */
  readonly graphs?: Record<string, unknown>;
  /** Adds clip slots (t1: Intro, Drop, empty; t2: Sweep) for the clip grid scenarios. */
  readonly clipSlots?: boolean;
  /** Gesture grace after a drop (01 §10.7; the engine's 2 s). Default 0 = finish at once. */
  readonly gestureGraceMs?: number;
  /** Session keep window for resume (01 §10.9; the engine's `--session-keep-s`). */
  readonly sessionRetentionMs?: number;
}

function rec(v: unknown): Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

/** The demo project's tracks get clip slots (the demo has none; Content editors are M1c-B). */
function withClipSlots(doc: Record<string, unknown>): void {
  const tracks = rec(rec(doc['mixer'])['tracks']);
  const slot = (name: string | null) => ({
    clip: name === null ? null : { clip: `c-${name}`, graph: 'g1', name },
    has_stop: true,
  });
  tracks['t1'] = { ...rec(tracks['t1']), clip_slots: [slot('Intro'), slot('Drop'), slot(null)] };
  tracks['t2'] = { ...rec(tracks['t2']), clip_slots: [slot('Sweep')] };
}

export async function startMockEngineServer(opts: MockEngineServerOptions = {}): Promise<MockEngineServer> {
  ensureCloseEvent();
  // Loaded at run time so the e2e TypeScript project does not compile the app's sources.
  const modulePath = new URL('../../unit/support/m1aEngine.ts', import.meta.url).href;
  const mod: unknown = await import(modulePath);
  if (!isM1aModule(mod)) throw new Error('m1aEngine module has no createM1aEngine');
  const doc = mod.demoDocument();
  if (opts.stage !== undefined) doc['stage'] = opts.stage;
  if (opts.graphs !== undefined)
    doc['graphs'] = { ...(doc['graphs'] as Record<string, unknown> | undefined), ...opts.graphs };
  if (opts.clipSlots === true) withClipSlots(doc);
  const custom = opts.stage !== undefined || opts.graphs !== undefined || opts.clipSlots === true;
  const m1a = mod.createM1aEngine({
    valuesOnOpen: true,
    ...(custom ? { doc } : {}),
    ...(opts.gestureGraceMs === undefined ? {} : { gestureGraceMs: opts.gestureGraceMs }),
    ...(opts.sessionRetentionMs === undefined ? {} : { sessionRetentionMs: opts.sessionRetentionMs }),
  });
  m1a.engine.setDevices({
    devices: [
      { device: 'c1', state: 'Online', reasons: [], fps: 44, rtt_ms: 2 },
      { device: 'c2', state: 'Disabled', reasons: [] },
    ],
  });

  const wss = new WebSocketServer({ host: '127.0.0.1', port: 0, path: '/ws' });
  await new Promise<void>((resolve) => {
    wss.once('listening', resolve);
  });
  const { port } = wss.address() as AddressInfo;
  const url = `ws://127.0.0.1:${String(port)}/ws`;

  wss.on('connection', (ws: WebSocket) => {
    const sock = m1a.engine.socketFactory(url);
    const early: string[] = [];
    let open = false;
    sock.onopen = () => {
      open = true;
      for (const m of early.splice(0)) sock.send(m);
    };
    sock.onmessage = (ev) => {
      if (ws.readyState !== ws.OPEN) return;
      const d = ev.data;
      if (typeof d === 'string') ws.send(d);
      else if (d instanceof ArrayBuffer) ws.send(Buffer.from(d));
    };
    sock.onclose = (ev) => {
      // Engine-side drops reach the browser as a clean "service restart" close (no console noise).
      if (ws.readyState === ws.OPEN || ws.readyState === ws.CONNECTING)
        ws.close(ev.code >= 3000 ? ev.code : 1012, ev.reason);
    };
    ws.on('message', (data: Buffer, isBinary: boolean) => {
      if (isBinary) return;
      const text = data.toString('utf8');
      // A frame still in flight when the engine dropped the socket is lost, as on a real network.
      if (sock.readyState === 1) sock.send(text);
      else if (!open) early.push(text);
    });
    ws.on('close', () => {
      sock.close();
    });
  });

  return {
    url,
    m1a,
    close: () =>
      new Promise<void>((resolve) => {
        for (const c of wss.clients) c.terminate();
        wss.close(() => {
          resolve();
        });
      }),
  };
}
