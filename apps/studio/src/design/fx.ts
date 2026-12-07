import { useSyncExternalStore } from 'react';

/**
 * Page-wide visual switches (07 §7.5, §7.6, §22.1), stored as data attributes
 * on the root element so every recipe reacts in CSS without re-rendering:
 *
 * | attribute        | values              | effect                                   |
 * | ---------------- | ------------------- | ---------------------------------------- |
 * | `data-fx`        | `low` / absent      | low-FX recipes (§7.6)                    |
 * | `data-motion`    | `reduced` / absent  | in-app reduced motion (§7.5)             |
 * | `data-palette`   | `cvd` / absent      | CVD-safe state colours (§22.1)           |
 *
 * Persisting the user's choice is the prefs layer's job (07 §4.9); this module
 * only applies and observes it.
 */

export type FxMode = 'normal' | 'low';
export type MotionSetting = 'system' | 'reduced';
export type Palette = 'default' | 'cvd';

const rootElement = (): HTMLElement => document.documentElement;

function setFlag(el: HTMLElement, name: string, value: string | null): void {
  if (value === null) el.removeAttribute(name);
  else el.setAttribute(name, value);
}

export function setFxMode(mode: FxMode, root: HTMLElement = rootElement()): void {
  setFlag(root, 'data-fx', mode === 'low' ? 'low' : null);
}

export function getFxMode(root: HTMLElement = rootElement()): FxMode {
  return root.getAttribute('data-fx') === 'low' ? 'low' : 'normal';
}

export function setMotionSetting(setting: MotionSetting, root: HTMLElement = rootElement()): void {
  setFlag(root, 'data-motion', setting === 'reduced' ? 'reduced' : null);
}

export function getMotionSetting(root: HTMLElement = rootElement()): MotionSetting {
  return root.getAttribute('data-motion') === 'reduced' ? 'reduced' : 'system';
}

export function setPalette(palette: Palette, root: HTMLElement = rootElement()): void {
  setFlag(root, 'data-palette', palette === 'cvd' ? 'cvd' : null);
}

export function getPalette(root: HTMLElement = rootElement()): Palette {
  return root.getAttribute('data-palette') === 'cvd' ? 'cvd' : 'default';
}

const REDUCED_QUERY = '(prefers-reduced-motion: reduce)';

function systemPrefersReducedMotion(): boolean {
  return typeof matchMedia === 'function' && matchMedia(REDUCED_QUERY).matches;
}

/** Reduced motion is in effect: the OS asks for it or the in-app setting is on (07 §7.5). */
export function isReducedMotion(root: HTMLElement = rootElement()): boolean {
  return getMotionSetting(root) === 'reduced' || systemPrefersReducedMotion();
}

/** Subscribes to changes of the root's data attributes and the reduced-motion media query. */
function subscribeVisualSettings(onChange: () => void): () => void {
  const observer = new MutationObserver(onChange);
  observer.observe(rootElement(), { attributes: true, attributeFilter: ['data-fx', 'data-motion', 'data-palette'] });
  const media = typeof matchMedia === 'function' ? matchMedia(REDUCED_QUERY) : null;
  media?.addEventListener('change', onChange);
  return () => {
    observer.disconnect();
    media?.removeEventListener('change', onChange);
  };
}

export function useReducedMotion(): boolean {
  return useSyncExternalStore(
    subscribeVisualSettings,
    () => isReducedMotion(),
    () => false,
  );
}

export function useFxMode(): FxMode {
  return useSyncExternalStore(
    subscribeVisualSettings,
    () => getFxMode(),
    () => 'normal',
  );
}

export function usePalette(): Palette {
  return useSyncExternalStore(
    subscribeVisualSettings,
    () => getPalette(),
    () => 'default',
  );
}

/**
 * Whether the platform can blur behind elements at all. Low-FX is forced when
 * it cannot (07 §7.6; the software-rendering check belongs to the §2.4 probe).
 */
export function supportsBackdropFilter(): boolean {
  return (
    typeof CSS !== 'undefined' &&
    (CSS.supports('backdrop-filter', 'none') || CSS.supports('-webkit-backdrop-filter', 'none'))
  );
}

export interface FrameTimeMonitorOptions {
  /** Frame-time p95 threshold in ms (07 §7.6: 20 ms). */
  readonly p95ThresholdMs?: number;
  /** How long the p95 must stay above the threshold (07 §7.6: 5 s). */
  readonly sustainMs?: number;
  /** Sliding window for the p95 (ms of frames). */
  readonly windowMs?: number;
}

/**
 * Automatic low-FX trigger (07 §7.6): fires once the UI frame time p95 has
 * stayed above 20 ms for 5 s. Feed it frame timestamps; pure and clock-agnostic.
 */
export class FrameTimeMonitor {
  readonly #threshold: number;
  readonly #sustain: number;
  readonly #window: number;
  readonly #frames: { readonly at: number; readonly dt: number }[] = [];
  #last: number | null = null;
  #overSince: number | null = null;
  #fired = false;

  constructor(options: FrameTimeMonitorOptions = {}) {
    this.#threshold = options.p95ThresholdMs ?? 20;
    this.#sustain = options.sustainMs ?? 5000;
    this.#window = options.windowMs ?? 1000;
  }

  /** Records a frame at `nowMs`; returns true exactly once, when low-FX should switch on. */
  frame(nowMs: number): boolean {
    const last = this.#last;
    this.#last = nowMs;
    if (last === null || this.#fired) return false;
    // A long gap (tab in background) is not jank: restart the measurement.
    const dt = nowMs - last;
    if (dt > 1000) {
      this.#frames.length = 0;
      this.#overSince = null;
      return false;
    }
    this.#frames.push({ at: nowMs, dt });
    while (this.#frames.length > 0 && (this.#frames[0]?.at ?? nowMs) < nowMs - this.#window) this.#frames.shift();
    const p95 = this.p95();
    if (p95 > this.#threshold) {
      this.#overSince ??= nowMs;
      if (nowMs - this.#overSince >= this.#sustain) {
        this.#fired = true;
        return true;
      }
    } else {
      this.#overSince = null;
    }
    return false;
  }

  /** p95 of the frame durations in the current window (0 when empty). */
  p95(): number {
    if (this.#frames.length === 0) return 0;
    const sorted = this.#frames.map((f) => f.dt).sort((a, b) => a - b);
    return sorted[Math.min(sorted.length - 1, Math.ceil(sorted.length * 0.95) - 1)] ?? 0;
  }
}

/**
 * Watches UI frame times and switches to low-FX automatically (07 §7.6). The
 * shell passes `onSwitched` to show the "Switched to low-FX" toast. Returns a
 * stop function. Does nothing if low-FX is already on.
 */
export function startAutoLowFx(onSwitched: () => void, options?: FrameTimeMonitorOptions): () => void {
  const monitor = new FrameTimeMonitor(options);
  let handle = 0;
  let stopped = false;
  const loop = (now: number): void => {
    if (stopped) return;
    if (getFxMode() === 'low') {
      handle = requestAnimationFrame(loop);
      return;
    }
    if (monitor.frame(now)) {
      setFxMode('low');
      onSwitched();
      return;
    }
    handle = requestAnimationFrame(loop);
  };
  handle = requestAnimationFrame(loop);
  return () => {
    stopped = true;
    cancelAnimationFrame(handle);
  };
}
