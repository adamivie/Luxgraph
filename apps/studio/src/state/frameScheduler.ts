/**
 * One `requestAnimationFrame` loop for the whole app (07 §4.1 principle 2,
 * §4.4 patch batching, §4.6 rAF-batched LiveBus notifications).
 *
 * Each frame runs two phases in order:
 * 1. `sync` — one-shot tasks that mutate state: flush queued `doc.patch`es
 *    (one store commit), flush the coalesced `live.set` (one notification).
 * 2. `draw` — one-shot tasks and persistent draw callbacks that read state:
 *    LiveBus subscriber notifications, imperative meter/ring drawing.
 *
 * The loop only runs while there is work, so an idle Studio schedules no frames.
 */

export type FramePhase = 'sync' | 'draw';

export interface FrameScheduler {
  /** Runs `task` once in the next frame (deduplicated by identity). */
  readonly schedule: (phase: FramePhase, task: () => void) => void;
  /** Calls `draw(timeMs)` every frame until the returned function is called. */
  readonly addDraw: (draw: (timeMs: number) => void) => () => void;
  /** Stops the loop and drops all tasks. */
  readonly dispose: () => void;
}

export interface RafLike {
  readonly request: (cb: (timeMs: number) => void) => number;
  readonly cancel: (handle: number) => void;
}

export const browserRaf: RafLike = {
  request: (cb) => requestAnimationFrame(cb),
  cancel: (h) => {
    cancelAnimationFrame(h);
  },
};

export function createFrameScheduler(raf: RafLike = browserRaf): FrameScheduler {
  let sync = new Set<() => void>();
  let drawOnce = new Set<() => void>();
  const draws = new Set<(timeMs: number) => void>();
  let handle: number | null = null;
  let disposed = false;

  const run = (fn: () => void): void => {
    try {
      fn();
    } catch (err) {
      console.error('frame task failed', err);
    }
  };

  const frame = (timeMs: number): void => {
    handle = null;
    const s = sync;
    const d = drawOnce;
    sync = new Set();
    drawOnce = new Set();
    for (const t of s) run(t);
    for (const t of d) run(t);
    for (const t of [...draws]) {
      run(() => {
        t(timeMs);
      });
    }
    ensure();
  };

  const ensure = (): void => {
    if (disposed || handle !== null) return;
    if (sync.size === 0 && drawOnce.size === 0 && draws.size === 0) return;
    handle = raf.request(frame);
  };

  return {
    schedule(phase, task) {
      (phase === 'sync' ? sync : drawOnce).add(task);
      ensure();
    },
    addDraw(draw) {
      draws.add(draw);
      ensure();
      return () => {
        draws.delete(draw);
      };
    },
    dispose() {
      disposed = true;
      if (handle !== null) raf.cancel(handle);
      handle = null;
      sync.clear();
      drawOnce.clear();
      draws.clear();
    },
  };
}

/** A manually stepped RAF for tests. */
export function manualRaf(): RafLike & { readonly step: (timeMs?: number) => void; readonly pending: () => boolean } {
  let next = 1;
  const cbs = new Map<number, (t: number) => void>();
  let now = 0;
  return {
    request(cb) {
      const h = next++;
      cbs.set(h, cb);
      return h;
    },
    cancel(h) {
      cbs.delete(h);
    },
    step(timeMs) {
      now = timeMs ?? now + 16.7;
      const all = [...cbs.values()];
      cbs.clear();
      for (const cb of all) cb(now);
    },
    pending: () => cbs.size > 0,
  };
}
