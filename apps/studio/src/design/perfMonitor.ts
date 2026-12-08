import { type PerfSample } from './widgets/PerfHud';

/**
 * Perf sampling source for the perf HUD (07 §23.5) and the perf e2e: UI fps
 * and main-thread frame-time p95 from rAF deltas, long tasks from a
 * `PerformanceObserver`, heap where the browser exposes it, and the values
 * only other subsystems know (viewport fps / GPU ms from the viewport worker,
 * stream rate / drops, RTT) reported into it. Publishes one `PerfSample` per
 * window (default 500 ms) to its listeners; idle (no rAF loop) while nobody
 * listens.
 */
export interface PerfMonitor {
  readonly subscribe: (listener: (sample: PerfSample) => void) => () => void;
  /** Values measured elsewhere; `undefined` fields keep their previous value. */
  readonly report: (values: Partial<Pick<PerfSample, ExternalKey>>) => void;
  /** Counts dropped stream frames since the last sample. */
  readonly countDrops: (n: number) => void;
  readonly latest: () => PerfSample | null;
}

type ExternalKey = 'viewportFps' | 'viewportGpuMs' | 'streamHz' | 'rttMs';

export interface PerfMonitorOptions {
  readonly windowMs?: number;
  readonly now?: () => number;
  readonly requestFrame?: (cb: (t: number) => void) => number;
  readonly cancelFrame?: (handle: number) => void;
  /** Long-task observer factory; null disables it (tests, unsupported browsers). */
  readonly observeLongTasks?: ((onTask: () => void) => () => void) | null;
  readonly heapMb?: () => number | null;
}

/** p-quantile (0–1) of `values` (nearest rank); 0 for an empty list. */
export function quantile(values: readonly number[], p: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.min(sorted.length - 1, Math.max(0, Math.ceil(p * sorted.length) - 1));
  return sorted[rank] ?? 0;
}

function defaultLongTasks(onTask: () => void): () => void {
  if (typeof PerformanceObserver !== 'function') return () => undefined;
  const supported = PerformanceObserver.supportedEntryTypes;
  if (!Array.isArray(supported) || !supported.includes('longtask')) return () => undefined;
  const obs = new PerformanceObserver((list) => {
    for (const _entry of list.getEntries()) onTask();
  });
  obs.observe({ type: 'longtask', buffered: false });
  return () => {
    obs.disconnect();
  };
}

/** `performance.memory` (Chromium only, non-standard). */
function defaultHeapMb(): number | null {
  const perf: unknown = typeof performance === 'undefined' ? undefined : performance;
  if (typeof perf !== 'object' || perf === null || !('memory' in perf)) return null;
  const memory: unknown = perf.memory;
  if (typeof memory !== 'object' || memory === null || !('usedJSHeapSize' in memory)) return null;
  const used = memory.usedJSHeapSize;
  return typeof used === 'number' ? used / (1024 * 1024) : null;
}

export function createPerfMonitor(options: PerfMonitorOptions = {}): PerfMonitor {
  const windowMs = options.windowMs ?? 500;
  const now = options.now ?? (() => performance.now());
  const requestFrame = options.requestFrame ?? ((cb: (t: number) => void) => requestAnimationFrame(cb));
  const cancelFrame =
    options.cancelFrame ??
    ((h: number) => {
      cancelAnimationFrame(h);
    });
  const observeLongTasks = options.observeLongTasks === undefined ? defaultLongTasks : options.observeLongTasks;
  const heapMb = options.heapMb ?? defaultHeapMb;

  const listeners = new Set<(s: PerfSample) => void>();
  const external: Record<ExternalKey, number | null> = {
    viewportFps: null,
    viewportGpuMs: null,
    streamHz: null,
    rttMs: null,
  };
  let drops = 0;
  let longTasks = 0;
  let deltas: number[] = [];
  let lastFrame: number | null = null;
  let windowStart = 0;
  let frames = 0;
  let handle: number | null = null;
  let stopLongTasks: (() => void) | null = null;
  let last: PerfSample | null = null;

  const publish = (t: number): void => {
    const elapsed = Math.max(1, t - windowStart);
    const sample: PerfSample = {
      uiFps: (frames * 1000) / elapsed,
      mainP95Ms: quantile(deltas, 0.95),
      longTasks,
      viewportFps: external.viewportFps,
      viewportGpuMs: external.viewportGpuMs,
      streamHz: external.streamHz,
      streamDrops: drops,
      rttMs: external.rttMs,
      heapMb: heapMb(),
    };
    last = sample;
    deltas = [];
    frames = 0;
    longTasks = 0;
    drops = 0;
    windowStart = t;
    for (const l of listeners) l(sample);
  };

  const tick = (): void => {
    const t = now();
    if (lastFrame !== null) {
      deltas.push(t - lastFrame);
      frames++;
    }
    lastFrame = t;
    if (t - windowStart >= windowMs) publish(t);
    handle = requestFrame(tick);
  };

  const start = (): void => {
    windowStart = now();
    lastFrame = null;
    frames = 0;
    deltas = [];
    stopLongTasks =
      observeLongTasks?.(() => {
        longTasks++;
      }) ?? null;
    handle = requestFrame(tick);
  };

  const stop = (): void => {
    if (handle !== null) cancelFrame(handle);
    handle = null;
    stopLongTasks?.();
    stopLongTasks = null;
  };

  return {
    subscribe: (listener) => {
      listeners.add(listener);
      if (listeners.size === 1) start();
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) stop();
      };
    },
    report: (values) => {
      for (const key of Object.keys(values) as ExternalKey[]) {
        const v = values[key];
        if (v !== undefined) external[key] = v;
      }
    },
    countDrops: (n) => {
      drops += n;
    },
    latest: () => last,
  };
}
