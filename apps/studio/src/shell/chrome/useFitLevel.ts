/**
 * Measured degradation for a single-row toolbar (C1 verification §6.4).
 *
 * A row that gives things up in priority order as it narrows cannot use fixed width
 * breakpoints: its natural width depends on the fonts the platform resolves, the project
 * name, the chip values ("9 ms" vs "120 ms"), how many other clients are connected and the
 * language. Instead the row is measured: `data-collapse` on the element lists the levels in
 * effect (`"values modeMenu"`), and the stylesheet keys each level's rules off that list
 * (`[data-collapse~="modeMenu"]`). The fewest levels that make the row fit win.
 *
 * - Too wide (`scrollWidth > clientWidth`, on the row or any child): add levels, one at a
 *   time, until it fits or every level is in effect.
 * - Fits: try one level fewer and keep it only if the row then fits with `slackPx` to spare
 *   (the width its flexible spacer takes), so a value that grows by a digit does not make the
 *   row flap between two levels.
 *
 * Every step is applied to the DOM and measured synchronously (a forced layout of the row),
 * so no intermediate level is ever painted. It runs before the first paint, before the paint
 * of a frame in which the row resized (window, panels), on the frame after one of its children
 * resized (content that changed width, a child added or removed) and when web fonts load. The level is written straight to the attribute rather than through React
 * state, so a re-fit never re-renders the row.
 */

import { type RefObject, useLayoutEffect } from 'react';

export interface FitLevelOptions {
  /**
   * Spare width a lower level must leave before it is taken (hysteresis). Default 24 px: a
   * level is added as soon as the row overflows, but given back only with this much to spare,
   * so a value hovering at the edge (an RTT gaining a digit) cannot make the row flap.
   */
  readonly slackPx?: number;
  /** Overflow tolerated (focus rings drawn outside a button). Default 2 px. */
  readonly tolerancePx?: number;
}

/** The levels in effect for `count` of `levels`, as the `data-collapse` value. */
export function collapseValue(levels: readonly string[], count: number): string {
  return levels.slice(0, Math.max(0, Math.min(count, levels.length))).join(' ');
}

/** True when `el` or one of its displayed children is wider than its box. */
export function overflows(el: HTMLElement, tolerancePx: number): boolean {
  if (el.scrollWidth > el.clientWidth + tolerancePx) return true;
  for (const child of el.children) {
    if (!(child instanceof HTMLElement)) continue;
    if (child.scrollWidth > child.clientWidth + tolerancePx && getComputedStyle(child).display !== 'none') return true;
  }
  return false;
}

/**
 * The row's spare width: what its growing children (`flex-grow > 0`, such as a spacer with a
 * zero basis) take beyond their content. `scrollWidth` cannot show room to spare (it is never
 * less than the box), the growers' widths can. `null` when the row has no grower.
 */
export function spareWidth(el: HTMLElement): number | null {
  let spare: number | null = null;
  for (const child of el.children) {
    if (!(child instanceof HTMLElement)) continue;
    const style = getComputedStyle(child);
    if (style.display === 'none' || !(Number.parseFloat(style.getPropertyValue('flex-grow')) > 0)) continue;
    spare = (spare ?? 0) + child.getBoundingClientRect().width;
  }
  return spare;
}

/**
 * Picks the fewest levels (from `current`) that make `el` fit, applying each candidate to
 * `target`'s `data-collapse` (default `el`) and measuring `el`. Returns the level count it
 * settled on.
 */
export function fitLevel(
  el: HTMLElement,
  levels: readonly string[],
  current: number,
  { slackPx = 24, tolerancePx = 2 }: FitLevelOptions = {},
  target: HTMLElement = el,
): number {
  const apply = (n: number): void => {
    target.setAttribute('data-collapse', collapseValue(levels, n));
  };
  let n = Math.max(0, Math.min(current, levels.length));
  apply(n);
  if (overflows(el, tolerancePx)) {
    while (n < levels.length && overflows(el, tolerancePx)) apply(++n);
    return n;
  }
  // It fits: give levels back while the row still fits, with `slackPx` to spare when the
  // row can show its spare width (otherwise fitting is enough).
  while (n > 0) {
    apply(n - 1);
    const spare = spareWidth(el);
    if (overflows(el, tolerancePx) || (spare !== null && spare < slackPx)) {
      apply(n);
      break;
    }
    n -= 1;
  }
  return n;
}

/**
 * Keeps `ref`'s `data-collapse` at the fewest of `levels` that make `row` fit (see the module
 * doc). `row` is the flexible part of the bar (default: `ref` itself); a part kept outside it
 * (the top bar's safety cluster) is never moved by what the row holds.
 */
export function useFitLevel(
  ref: RefObject<HTMLElement | null>,
  levels: readonly string[],
  options: FitLevelOptions = {},
  row?: RefObject<HTMLElement | null>,
): void {
  const { slackPx = 24, tolerancePx = 2 } = options;
  const key = levels.join(' ');
  useLayoutEffect(() => {
    const target = ref.current;
    const el = row === undefined ? target : row.current;
    if (el === null || target === null) return undefined;
    const list = key === '' ? [] : key.split(' ');
    let level = 0;
    let fitting = false;
    const refit = (): void => {
      // A level change resizes children, which is delivered back to us: never re-enter.
      if (fitting) return;
      fitting = true;
      try {
        level = fitLevel(el, list, level, { slackPx, tolerancePx }, target);
      } finally {
        fitting = false;
      }
    };
    let disposed = false;
    refit();
    // Without ResizeObserver (jsdom, very old engines) the row is fitted once, at mount.
    if (typeof ResizeObserver === 'undefined') return undefined;
    // The row itself resized (window, docked panels): re-fit within the same delivery, before
    // the frame paints. A level change resizes only the row's children, which are deeper than
    // the row, so the observer delivers them next without a "ResizeObserver loop" error.
    const rowResized = new ResizeObserver(() => {
      if (!disposed) refit();
    });
    rowResized.observe(el);
    // The bar too: the row's own box changes with the parts outside it.
    if (target !== el) rowResized.observe(target);
    // A child resized: its content changed width (a chip value, the project name, presence
    // avatars), or a child appeared or went (the flexible spacer takes up the difference).
    // Re-fitting here would resize observed children within their own delivery (a
    // "ResizeObserver loop" error), so it runs on the next frame. Text that changes without
    // changing any box (the fixed-width beat readout) costs nothing.
    let frame = 0;
    const observed = new Set<Element>();
    const childResized = new ResizeObserver(() => {
      if (frame !== 0) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (disposed) return;
        observeChildren();
        refit();
      });
    });
    const observeChildren = (): void => {
      for (const child of el.children) {
        if (observed.has(child)) continue;
        observed.add(child);
        childResized.observe(child);
      }
      for (const child of observed) {
        if (child.parentElement === el) continue;
        observed.delete(child);
        childResized.unobserve(child);
      }
    };
    observeChildren();
    const fonts = typeof document === 'undefined' ? undefined : document.fonts;
    const fontsLoaded = (): void => {
      if (!disposed) refit();
    };
    fonts?.addEventListener('loadingdone', fontsLoaded);
    void fonts?.ready.then(fontsLoaded);
    return () => {
      disposed = true;
      cancelAnimationFrame(frame);
      rowResized.disconnect();
      childResized.disconnect();
      fonts?.removeEventListener('loadingdone', fontsLoaded);
    };
  }, [ref, row, key, slackPx, tolerancePx]);
}
