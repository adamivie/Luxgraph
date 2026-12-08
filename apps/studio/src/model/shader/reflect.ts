/**
 * Reflect-as-you-type (07 §8.11): `shader.reflect {source}` debounced after
 * typing pauses, at most one request in flight, stale answers dropped (a
 * response is applied only if its source is still the editor's text), and
 * results memoized by source so undo/redo in the editor answers at once.
 * Timers and the RPC are injected, so the scheduler is unit-tested with fake
 * time.
 */

import { type Diagnostic, type ShaderReflectResult, type SourceSpan } from '@/gen/proto';

/** Debounce before reflecting the current text. */
export const REFLECT_DEBOUNCE_MS = 150;
/** Memoized reflect results kept by default (LRU). */
export const REFLECT_MEMO = 32;

/** What the editor shows for one source. */
export type ReflectState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'pending'; readonly source: string }
  | {
      readonly kind: 'done';
      readonly source: string;
      readonly result: ShaderReflectResult;
      /** Error-severity diagnostics present (Apply is disabled). */
      readonly hasErrors: boolean;
    }
  | { readonly kind: 'failed'; readonly source: string; readonly message: string };

export interface ReflectSchedulerOptions {
  readonly reflect: (source: string) => Promise<unknown>;
  readonly onState: (state: ReflectState) => void;
  readonly debounceMs?: number;
  readonly setTimer?: (cb: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
  /** Memoized results kept (LRU). */
  readonly memo?: number;
}

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

const SEVERITIES: ReadonlySet<string> = new Set(['Error', 'Warning', 'Info']);

function count(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? Math.trunc(v) : null;
}

/** Narrows an untrusted `SourceSpan`, or null. */
export function parseSpan(v: unknown): SourceSpan | null {
  const r = rec(v);
  if (r === null) return null;
  const line = count(r['line']);
  const col = count(r['col']);
  const len = count(r['len']);
  if (line === null || col === null || line < 1 || col < 1) return null;
  return { line, col, len: len ?? 0 };
}

/** Narrows one untrusted engine diagnostic, keeping its span (unknown severities read as errors). */
export function parseShaderDiagnostic(v: unknown): Diagnostic | null {
  const r = rec(v);
  if (r === null || typeof r['code'] !== 'string' || typeof r['message'] !== 'string') return null;
  const sev = typeof r['severity'] === 'string' && SEVERITIES.has(r['severity']) ? r['severity'] : 'Error';
  const span = parseSpan(r['span']);
  return {
    severity: sev as Diagnostic['severity'],
    code: r['code'],
    message: r['message'],
    target: typeof r['target'] === 'string' ? r['target'] : null,
    ...(Array.isArray(r['related'])
      ? { related: (r['related'] as unknown[]).filter((x): x is string => typeof x === 'string') }
      : {}),
    ...(typeof r['epoch'] === 'number' ? { epoch: r['epoch'] } : {}),
    ...(span === null ? {} : { span }),
  };
}

/** Narrows a list of untrusted diagnostics (invalid entries dropped). */
export function parseShaderDiagnostics(v: unknown): Diagnostic[] {
  if (!Array.isArray(v)) return [];
  return (v as unknown[]).map(parseShaderDiagnostic).filter((d): d is Diagnostic => d !== null);
}

/** Narrows an untrusted `shader.reflect` result. */
export function parseReflectResult(res: unknown): ShaderReflectResult | null {
  const r = rec(res);
  if (r === null || !Array.isArray(r['diagnostics'])) return null;
  const ty = typeof r['ty'] === 'string' && r['ty'] !== '' ? r['ty'] : null;
  const descriptor = rec(r['descriptor']);
  return {
    ty,
    descriptor: ty === null ? null : descriptor,
    diagnostics: parseShaderDiagnostics(r['diagnostics']),
  };
}

/** `true` if any diagnostic is an error. */
export function hasErrorDiagnostics(diagnostics: readonly Diagnostic[]): boolean {
  return diagnostics.some((d) => d.severity === 'Error');
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  const r = rec(err);
  if (r !== null && typeof r['message'] === 'string') return r['message'];
  return String(err);
}

/**
 * Schedules `shader.reflect` for the editor's text. States reach `onState`
 * only for the current text: `pending` while waiting, then `done` (or
 * `failed` when the request failed, e.g. while disconnected; `retry` asks
 * again).
 */
export class ReflectScheduler {
  private readonly opts: ReflectSchedulerOptions;
  private readonly debounceMs: number;
  private readonly memoSize: number;
  private readonly setTimer: (cb: () => void, ms: number) => unknown;
  private readonly clearTimer: (handle: unknown) => void;
  private readonly memo = new Map<string, ShaderReflectResult>();
  private current: string | null = null;
  private timer: unknown = null;
  private inFlight: string | null = null;
  private disposed = false;
  private state: ReflectState = { kind: 'idle' };
  private waiters: { readonly source: string; readonly resolve: (s: ReflectState) => void }[] = [];

  constructor(opts: ReflectSchedulerOptions) {
    this.opts = opts;
    this.debounceMs = opts.debounceMs ?? REFLECT_DEBOUNCE_MS;
    this.memoSize = Math.max(1, opts.memo ?? REFLECT_MEMO);
    this.setTimer = opts.setTimer ?? ((cb, ms) => setTimeout(cb, ms));
    this.clearTimer =
      opts.clearTimer ??
      ((h) => {
        clearTimeout(h as ReturnType<typeof setTimeout>);
      });
  }

  /** The latest state published. */
  get latest(): ReflectState {
    return this.state;
  }

  /** The editor text changed. */
  update(source: string): void {
    if (this.disposed) return;
    if (source === this.current && this.state.kind !== 'failed') return;
    this.current = source;
    this.cancelTimer();
    const hit = this.memoGet(source);
    if (hit !== undefined) {
      this.publish(done(source, hit));
      return;
    }
    this.publish({ kind: 'pending', source });
    this.timer = this.setTimer(() => {
      this.timer = null;
      this.run();
    }, this.debounceMs);
  }

  /** Reflect now (Apply, Ctrl+Enter), bypassing the debounce; resolves with the state of the current text. */
  flush(): Promise<ReflectState> {
    const source = this.current;
    if (this.disposed || source === null) return Promise.resolve(this.state);
    const hit = this.memoGet(source);
    if (hit !== undefined) return Promise.resolve(done(source, hit));
    const p = new Promise<ReflectState>((resolve) => {
      this.waiters.push({ source, resolve });
    });
    this.cancelTimer();
    if (this.state.kind === 'failed') this.publish({ kind: 'pending', source });
    this.run();
    return p;
  }

  /** Asks again for the current text (after a reconnect); the memo is kept unless `clearMemo`. */
  retry(clearMemo = false): void {
    if (this.disposed || this.current === null) return;
    if (clearMemo) this.memo.clear();
    const source = this.current;
    this.current = null;
    this.update(source);
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.cancelTimer();
    const waiters = this.waiters;
    this.waiters = [];
    const s = this.state;
    for (const w of waiters) w.resolve(s.kind === 'idle' ? s : { kind: 'failed', source: w.source, message: 'closed' });
  }

  private cancelTimer(): void {
    if (this.timer !== null) this.clearTimer(this.timer);
    this.timer = null;
  }

  private memoGet(source: string): ShaderReflectResult | undefined {
    const hit = this.memo.get(source);
    if (hit !== undefined) {
      // LRU: most recent last.
      this.memo.delete(source);
      this.memo.set(source, hit);
    }
    return hit;
  }

  private memoSet(source: string, result: ShaderReflectResult): void {
    this.memo.delete(source);
    this.memo.set(source, result);
    while (this.memo.size > this.memoSize) {
      const oldest = this.memo.keys().next();
      if (oldest.done === true) break;
      this.memo.delete(oldest.value);
    }
  }

  private publish(state: ReflectState): void {
    this.state = state;
    this.resolveWaiters(state);
    this.opts.onState(state);
  }

  private resolveWaiters(state: ReflectState): void {
    if (state.kind !== 'done' && state.kind !== 'failed') return;
    const ready = this.waiters.filter((w) => w.source === state.source);
    if (ready.length === 0) return;
    this.waiters = this.waiters.filter((w) => w.source !== state.source);
    for (const w of ready) w.resolve(state);
  }

  /** Starts a request for the current text unless one is in flight (it then follows when that answers). */
  private run(): void {
    const source = this.current;
    if (this.disposed || source === null || this.inFlight !== null) return;
    const hit = this.memoGet(source);
    if (hit !== undefined) {
      this.publish(done(source, hit));
      return;
    }
    this.inFlight = source;
    let request: Promise<unknown>;
    try {
      request = this.opts.reflect(source);
    } catch (err) {
      request = Promise.reject(err instanceof Error ? err : new Error(errorMessage(err)));
    }
    request.then(
      (res) => {
        this.settle(source, parseReflectResult(res), null);
      },
      (err: unknown) => {
        this.settle(source, null, errorMessage(err));
      },
    );
  }

  private settle(source: string, result: ShaderReflectResult | null, failure: string | null): void {
    this.inFlight = null;
    if (this.disposed) return;
    if (result !== null) this.memoSet(source, result);
    const state: ReflectState =
      result !== null
        ? done(source, result)
        : { kind: 'failed', source, message: failure ?? 'the engine sent an invalid reflect result' };
    if (source === this.current) {
      this.publish(state);
      return;
    }
    // Stale answer: the text moved on. A flush of that text still gets its answer; the current
    // text is reflected now unless its debounce is still running.
    this.resolveWaiters(state);
    if (this.timer === null) this.run();
  }
}

function done(source: string, result: ShaderReflectResult): ReflectState {
  return { kind: 'done', source, result, hasErrors: hasErrorDiagnostics(result.diagnostics) };
}
