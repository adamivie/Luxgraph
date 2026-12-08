/**
 * Main-thread budget for thumbnail blooms (B2 doc §4.3 / §6: "thumbnails
 * update at ≤ 15 Hz without dropped UI frames").
 *
 * Every bloom ends in a synchronous round trip to the GPU process
 * (`OffscreenCanvas.transferToImageBitmap`), which blocks the main thread
 * until the five passes have run. On a real GPU that is a fraction of a
 * millisecond; under software GL (SwiftShader: CI, VMs, remote desktops) it
 * is 5–15 ms. Eight taps at 15 Hz are 120 blooms a second, so without a
 * budget the thumbnails alone saturate the main thread there: timers run
 * seconds late, the tap scheduler's 250 ms decisions stall, input lags, and
 * a selected node waits seconds for its tap (07 §27.6 test 8 timed out on CI).
 *
 * The queue bounds the aggregate cost instead of the per-node rate:
 *
 * * one pending job per node, latest wins (an older frame is dropped);
 * * one job runs at a time, window-wide;
 * * nodes are served first-come-first-served by when their oldest unserved
 *   frame arrived, so every live thumbnail keeps updating (round robin);
 * * after a job, the next one waits `cost · (1 / duty − 1)`, where `cost`
 *   is a moving average of the jobs' synchronous main-thread time, so blooms
 *   use at most {@link BLOOM_DUTY} of the main thread whatever the GPU.
 *
 * With a hardware GPU the gap is well under a frame and nothing is dropped;
 * with software GL the thumbnails degrade to a few Hz each and the UI stays
 * responsive.
 *
 * Owner: panels agent.
 */

/** Largest share of main-thread time thumbnail blooms may take. */
export const BLOOM_DUTY = 0.25;
/** Weight of the newest job in the moving average of the job cost. */
export const BLOOM_COST_ALPHA = 0.3;

/** A bloom job: its synchronous part is what the budget measures; the promise settles when done. */
export type BloomJob = () => Promise<unknown>;

export interface BloomQueueTimers {
  readonly setTimeout: (fn: () => void, ms: number) => unknown;
  readonly clearTimeout: (handle: unknown) => void;
}

const defaultTimers: BloomQueueTimers = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (h) => {
    globalThis.clearTimeout(h as ReturnType<typeof globalThis.setTimeout>);
  },
};

export class BloomQueue<K = string> {
  /** Pending jobs in service order (a replaced job keeps its key's place). */
  private readonly pending = new Map<K, BloomJob>();
  private running = false;
  private timer: unknown = null;
  /** Earliest time the next job may start. */
  private readyAt = Number.NEGATIVE_INFINITY;
  private avgCost = 0;
  private readonly now: () => number;
  private readonly timers: BloomQueueTimers;
  private readonly duty: number;

  constructor(opts: { readonly now?: () => number; readonly timers?: BloomQueueTimers; readonly duty?: number } = {}) {
    this.now = opts.now ?? (() => performance.now());
    this.timers = opts.timers ?? defaultTimers;
    const duty = opts.duty ?? BLOOM_DUTY;
    this.duty = Number.isFinite(duty) && duty > 0 ? Math.min(1, duty) : BLOOM_DUTY;
  }

  /** Queues `job` for `key`, replacing a job of `key` that has not started yet. Runs now if the budget allows. */
  submit(key: K, job: BloomJob): void {
    this.pending.set(key, job);
    this.kick();
  }

  /** Drops the pending job of `key` (a job already running finishes). */
  cancel(key: K): void {
    this.pending.delete(key);
    if (this.pending.size === 0) this.stopTimer();
  }

  /** Drops every pending job. */
  clear(): void {
    this.pending.clear();
    this.stopTimer();
  }

  /** Jobs waiting (not running). */
  get size(): number {
    return this.pending.size;
  }

  /** Whether `key` has a job waiting. */
  has(key: K): boolean {
    return this.pending.has(key);
  }

  /** Moving average of the jobs' synchronous cost (ms). */
  get cost(): number {
    return this.avgCost;
  }

  private stopTimer(): void {
    if (this.timer === null) return;
    this.timers.clearTimeout(this.timer);
    this.timer = null;
  }

  private kick(): void {
    if (this.running || this.timer !== null || this.pending.size === 0) return;
    const wait = this.readyAt - this.now();
    if (wait <= 0) {
      this.runNext();
      return;
    }
    this.timer = this.timers.setTimeout(() => {
      this.timer = null;
      this.kick();
    }, wait);
  }

  private runNext(): void {
    const first = this.pending.entries().next();
    if (first.done === true) return;
    const [key, job] = first.value;
    this.pending.delete(key);
    this.running = true;
    const start = this.now();
    let done: Promise<unknown>;
    try {
      done = job();
    } catch (err) {
      done = Promise.reject(err instanceof Error ? err : new Error(String(err)));
    }
    const end = this.now();
    const cost = Math.max(0, end - start);
    this.avgCost = this.avgCost === 0 ? cost : this.avgCost + BLOOM_COST_ALPHA * (cost - this.avgCost);
    this.readyAt = end + this.avgCost * (1 / this.duty - 1);
    const settle = (): void => {
      this.running = false;
      this.kick();
    };
    done.then(settle, settle);
  }
}
