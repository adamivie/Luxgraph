/**
 * One callback per animation frame however many updates arrive: pan/zoom
 * input (wheel, trackpad, pointer) comes faster than frames, so consumers
 * request a frame on every update and draw once with the latest state. The
 * callback returns true to be called again next frame (an animation still
 * running). The frame source is injected (window or worker
 * `requestAnimationFrame`, or a fake in tests).
 *
 * Owner: canvas agent.
 */

export interface FrameSource {
  readonly request: (cb: (now: number) => void) => number;
  readonly cancel: (handle: number) => void;
}

export class FrameCoalescer {
  readonly #source: FrameSource;
  readonly #run: (now: number) => boolean;
  #handle: number | null = null;
  #disposed = false;

  constructor(source: FrameSource, run: (now: number) => boolean) {
    this.#source = source;
    this.#run = run;
  }

  /** True while a frame is requested and not yet run. */
  get pending(): boolean {
    return this.#handle !== null;
  }

  /** Requests a frame (no-op when one is already requested). */
  schedule(): void {
    if (this.#disposed || this.#handle !== null) return;
    this.#handle = this.#source.request(this.#tick);
  }

  readonly #tick = (now: number): void => {
    this.#handle = null;
    if (this.#disposed) return;
    if (this.#run(now)) this.schedule();
  };

  dispose(): void {
    this.#disposed = true;
    if (this.#handle !== null) this.#source.cancel(this.#handle);
    this.#handle = null;
  }
}

/** `requestAnimationFrame` of the current global (window or dedicated worker), else a 16 ms timer. */
export function globalFrameSource(): FrameSource {
  if (typeof requestAnimationFrame === 'function' && typeof cancelAnimationFrame === 'function') {
    return {
      request: (cb) => requestAnimationFrame(cb),
      cancel: (h) => {
        cancelAnimationFrame(h);
      },
    };
  }
  return {
    request: (cb) =>
      setTimeout(() => {
        cb(performance.now());
      }, 16),
    cancel: (h) => {
      clearTimeout(h);
    },
  };
}
