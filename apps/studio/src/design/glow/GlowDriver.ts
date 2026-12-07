import { type Rgb } from '../color';
import { GLOW_ATTRS, glowFromLinear, glowProperties, type GlowState } from './glow';

/**
 * `GlowDriver` (07 §7.4): maps live data to glow colour and intensity once per
 * animation frame by writing four CSS custom properties on each bound element
 * — no React re-render, no style re-parse, never a CSS transition.
 *
 * Each binding has a `GlowSource` that is sampled every frame. A property is
 * written only when its formatted value changes, so when the engine data
 * freezes the DOM stops changing (VD-4 freeze test); the per-frame cost of a
 * frozen glow is one sample and four string compares.
 */

export interface GlowSample {
  /** Linear-light RGB, may exceed 1 for HDR content (engine `color_avg`). */
  readonly color: Rgb;
  /** Intensity before the HDR boost, ∈ [0, 1]. */
  readonly intensity: number;
  /** True when the data is stale (disconnected, stream stalled): glow drops to idle and the element is hatched. */
  readonly stale?: boolean;
}

/** Called once per frame with the frame timestamp (ms, `performance.now()` clock). */
export type GlowSource = (nowMs: number) => GlowSample;

/** The subset of an element the driver touches (a real `HTMLElement` in the app). */
export interface GlowTarget {
  readonly style: Pick<CSSStyleDeclaration, 'setProperty'>;
  readonly toggleAttribute: (name: string, force?: boolean) => boolean;
}

export interface FrameScheduler {
  readonly request: (cb: (nowMs: number) => void) => number;
  readonly cancel: (handle: number) => void;
}

interface Binding {
  readonly source: GlowSource;
  /** Last written custom-property values, in `glowProperties` order. */
  written: string[];
  flags: { stale: boolean; hollow: boolean; hdr: boolean } | null;
}

export class GlowDriver {
  readonly #bindings = new Map<GlowTarget, Binding>();
  readonly #scheduler: FrameScheduler;
  #handle: number | null = null;

  constructor(scheduler: FrameScheduler) {
    this.#scheduler = scheduler;
  }

  /** Number of bound elements (diagnostics and tests). */
  get size(): number {
    return this.#bindings.size;
  }

  /** True while a frame is scheduled. */
  get running(): boolean {
    return this.#handle !== null;
  }

  /**
   * Binds `target` to `source` and starts the frame loop if needed. The target
   * is written immediately so it never shows a frame without glow values.
   * Returns the unbind function; the loop stops when nothing is bound.
   */
  attach(target: GlowTarget, source: GlowSource, nowMs = 0): () => void {
    const binding: Binding = { source, written: [], flags: null };
    this.#bindings.set(target, binding);
    this.#apply(target, binding, nowMs);
    this.#ensureRunning();
    return () => {
      if (this.#bindings.get(target) === binding) this.#bindings.delete(target);
      if (this.#bindings.size === 0) this.#stop();
    };
  }

  /** Samples every binding once and writes what changed. Normally called by the frame loop. */
  tick(nowMs: number): void {
    for (const [target, binding] of this.#bindings) this.#apply(target, binding, nowMs);
  }

  #apply(target: GlowTarget, binding: Binding, nowMs: number): void {
    const sample = binding.source(nowMs);
    const state: GlowState = glowFromLinear(sample.color, sample.intensity, sample.stale === true);
    const props = glowProperties(state);
    props.forEach(([name, value], index) => {
      if (binding.written[index] !== value) {
        target.style.setProperty(name, value);
        binding.written[index] = value;
      }
    });
    const flags = binding.flags;
    if (flags?.stale !== state.stale) target.toggleAttribute(GLOW_ATTRS.stale, state.stale);
    if (flags?.hollow !== state.hollow) target.toggleAttribute(GLOW_ATTRS.hollow, state.hollow);
    if (flags?.hdr !== state.hdr) target.toggleAttribute(GLOW_ATTRS.hdr, state.hdr);
    binding.flags = { stale: state.stale, hollow: state.hollow, hdr: state.hdr };
  }

  #ensureRunning(): void {
    if (this.#handle !== null) return;
    const loop = (now: number): void => {
      this.tick(now);
      this.#handle = this.#bindings.size > 0 ? this.#scheduler.request(loop) : null;
    };
    this.#handle = this.#scheduler.request(loop);
  }

  #stop(): void {
    if (this.#handle === null) return;
    this.#scheduler.cancel(this.#handle);
    this.#handle = null;
  }
}

let shared: GlowDriver | null = null;

/** The app-wide driver on `requestAnimationFrame` (one rAF callback for every glow on screen). */
export function sharedGlowDriver(): GlowDriver {
  shared ??= new GlowDriver({
    request: (cb) => requestAnimationFrame(cb),
    cancel: (handle) => {
      cancelAnimationFrame(handle);
    },
  });
  return shared;
}
