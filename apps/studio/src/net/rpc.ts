/**
 * JSON-RPC 2.0 client (01 §10.1, 07 §3.1 `rpc.ts`): request ids, timeouts,
 * response matching, batches, notification dispatch and error mapping.
 * Transport-agnostic: it sends strings and is fed received text frames.
 */

import { LuxRpcError } from './errors';
import { isRecord } from './protocol';

export type TimerHandle = ReturnType<typeof setTimeout>;

/** Timer functions (injected so tests can use fake time). */
export interface Timers {
  readonly now: () => number;
  readonly setTimeout: (cb: () => void, ms: number) => TimerHandle;
  readonly clearTimeout: (h: TimerHandle) => void;
}

export const realTimers: Timers = {
  now: () => performance.now(),
  setTimeout: (cb, ms) => setTimeout(cb, ms),
  clearTimeout: (h) => {
    clearTimeout(h);
  },
};

export interface RequestOptions {
  /** Default: the client's `defaultTimeoutMs`. `0` disables the timeout. */
  readonly timeoutMs?: number;
}

export interface RpcClientOptions {
  /** Sends one text frame; returns false if nothing could be sent. */
  readonly send: (text: string) => boolean;
  readonly timers: Timers;
  readonly defaultTimeoutMs?: number;
  readonly onNotification: (method: string, params: unknown) => void;
  /** Malformed input from the engine (logged / surfaced; never throws). */
  readonly onProtocolError: (message: string) => void;
}

interface Pending {
  readonly method: string;
  readonly resolve: (v: unknown) => void;
  readonly reject: (e: LuxRpcError) => void;
  readonly timer: TimerHandle | null;
}

export class RpcClient {
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();
  private readonly opts: RpcClientOptions;
  private readonly defaultTimeoutMs: number;

  constructor(opts: RpcClientOptions) {
    this.opts = opts;
    this.defaultTimeoutMs = opts.defaultTimeoutMs ?? 10_000;
  }

  get pendingCount(): number {
    return this.pending.size;
  }

  /** Sends a request; resolves with `result` or rejects with a {@link LuxRpcError}. */
  request(method: string, params: unknown, options: RequestOptions = {}): Promise<unknown> {
    const id = this.nextId++;
    const text = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise<unknown>((resolve, reject) => {
      if (!this.opts.send(text)) {
        reject(LuxRpcError.client('NotConnected', `${method}: not connected`, method));
        return;
      }
      const timeoutMs = options.timeoutMs ?? this.defaultTimeoutMs;
      const timer =
        timeoutMs > 0
          ? this.opts.timers.setTimeout(() => {
              if (this.pending.delete(id)) {
                reject(LuxRpcError.client('Timeout', `${method}: no response within ${timeoutMs} ms`, method));
              }
            }, timeoutMs)
          : null;
      this.pending.set(id, { method, resolve, reject, timer });
    });
  }

  /** Sends a notification (no id, no response). Returns false if nothing was sent. */
  notify(method: string, params: unknown): boolean {
    return this.opts.send(JSON.stringify({ jsonrpc: '2.0', method, params }));
  }

  /** Rejects every outstanding request (connection lost). */
  failAll(reason: string): void {
    const all = [...this.pending.values()];
    this.pending.clear();
    for (const p of all) {
      if (p.timer !== null) this.opts.timers.clearTimeout(p.timer);
      p.reject(LuxRpcError.client('Disconnected', `${p.method}: ${reason}`, p.method));
    }
  }

  /** Feeds one received text frame (a message or a batch). */
  handleText(text: string): void {
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      this.opts.onProtocolError('received text frame is not JSON');
      return;
    }
    if (Array.isArray(msg)) {
      if (msg.length === 0) this.opts.onProtocolError('empty JSON-RPC batch');
      for (const m of msg) this.handleMessage(m);
    } else {
      this.handleMessage(msg);
    }
  }

  private handleMessage(m: unknown): void {
    if (!isRecord(m) || m['jsonrpc'] !== '2.0') {
      this.opts.onProtocolError('not a JSON-RPC 2.0 message');
      return;
    }
    const method = m['method'];
    if (typeof method === 'string') {
      if ('id' in m && m['id'] !== null && m['id'] !== undefined) {
        // The engine never calls the client; answer per JSON-RPC so it is not left waiting.
        this.opts.send(
          JSON.stringify({
            jsonrpc: '2.0',
            id: m['id'],
            error: { code: -32601, message: `client does not serve ${method}` },
          }),
        );
        return;
      }
      this.opts.onNotification(method, m['params']);
      return;
    }
    const id = m['id'];
    if (typeof id !== 'number') {
      if ('error' in m) this.opts.onProtocolError(`error without request id: ${JSON.stringify(m['error'])}`);
      else this.opts.onProtocolError('response without a numeric id');
      return;
    }
    const p = this.pending.get(id);
    if (p === undefined) return; // late response after timeout/disconnect
    this.pending.delete(id);
    if (p.timer !== null) this.opts.timers.clearTimeout(p.timer);
    if ('error' in m) p.reject(LuxRpcError.fromWire(m['error'], p.method));
    else if ('result' in m) p.resolve(m['result']);
    else p.reject(LuxRpcError.client('ProtocolViolation', `${p.method}: response without result or error`, p.method));
  }
}
