/**
 * Mixer overflow affordance (C1 polish; A2 verification §5.2): which edges of
 * the strip scroller have more strips past them, how many strips are hidden
 * there, and where to scroll to reveal the next one. Pure geometry, so the
 * hook and its tests share it.
 */

import { useCallback, useLayoutEffect, useRef, useState } from 'react';

/** A strip's extent along the scroller's content (px from the content start). */
export interface Extent {
  readonly start: number;
  readonly end: number;
}

export interface OverflowEdges {
  /** More content before the visible part / after it. */
  readonly start: boolean;
  readonly end: boolean;
  /** Strips not fully visible before / after the visible part. */
  readonly hiddenStart: number;
  readonly hiddenEnd: number;
}

export const NO_OVERFLOW: OverflowEdges = { start: false, end: false, hiddenStart: 0, hiddenEnd: 0 };

/** Sub-pixel scroll positions and rounding never count as overflow. */
const SLOP = 1;

export function overflowEdges(
  scroll: number,
  viewport: number,
  content: number,
  items: readonly Extent[],
): OverflowEdges {
  const viewEnd = scroll + viewport;
  return {
    start: scroll > SLOP,
    end: viewEnd < content - SLOP,
    hiddenStart: items.filter((i) => i.start < scroll - SLOP).length,
    hiddenEnd: items.filter((i) => i.end > viewEnd + SLOP).length,
  };
}

/**
 * Scroll position that fully reveals the next strip past the `dir` edge (the
 * first one not fully visible there), keeping `gap` px of room beyond it.
 * Null when nothing is hidden that way.
 */
export function revealNext(
  dir: 'start' | 'end',
  scroll: number,
  viewport: number,
  content: number,
  items: readonly Extent[],
  gap = 12,
): number | null {
  const viewEnd = scroll + viewport;
  const max = Math.max(0, content - viewport);
  if (dir === 'end') {
    const next = items.find((i) => i.end > viewEnd + SLOP);
    return next === undefined ? null : Math.min(max, Math.max(scroll, next.end - viewport + gap));
  }
  const prev = [...items].reverse().find((i) => i.start < scroll - SLOP);
  return prev === undefined ? null : Math.max(0, Math.min(scroll, prev.start - gap));
}

/** Strips of a scroller: its descendants marked `data-mixer-strip`, in content coordinates. */
function stripExtents(el: HTMLElement): Extent[] {
  const box = el.getBoundingClientRect();
  return [...el.querySelectorAll<HTMLElement>('[data-mixer-strip]')].map((s) => {
    const r = s.getBoundingClientRect();
    return { start: r.left - box.left + el.scrollLeft, end: r.right - box.left + el.scrollLeft };
  });
}

function prefersReducedMotion(): boolean {
  return (
    document.documentElement.dataset['motion'] === 'reduced' ||
    (typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches)
  );
}

export interface OverflowScroller {
  /** Ref callback for the scroller. */
  readonly attach: (el: HTMLElement | null) => void;
  readonly edges: OverflowEdges;
  /** Scrolls to reveal the next hidden strip that way. */
  readonly reveal: (dir: 'start' | 'end') => void;
}

/** Tracks a horizontal strip scroller's overflow on scroll, resize and content changes. */
export function useOverflowEdges(): OverflowScroller {
  const [el, setEl] = useState<HTMLElement | null>(null);
  const [edges, setEdges] = useState<OverflowEdges>(NO_OVERFLOW);
  const attach = useCallback((node: HTMLElement | null) => {
    setEl(node);
  }, []);
  const latest = useRef(edges);

  useLayoutEffect(() => {
    if (el === null) return undefined;
    const measure = (): void => {
      const next = overflowEdges(el.scrollLeft, el.clientWidth, el.scrollWidth, stripExtents(el));
      const prev = latest.current;
      if (
        prev.start === next.start &&
        prev.end === next.end &&
        prev.hiddenStart === next.hiddenStart &&
        prev.hiddenEnd === next.hiddenEnd
      )
        return;
      latest.current = next;
      setEdges(next);
    };
    measure();
    el.addEventListener('scroll', measure, { passive: true });
    window.addEventListener('resize', measure);
    const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(measure) : null;
    resize?.observe(el);
    for (const child of el.children) resize?.observe(child);
    const mutations = typeof MutationObserver === 'function' ? new MutationObserver(measure) : null;
    mutations?.observe(el, { childList: true, subtree: true });
    return () => {
      el.removeEventListener('scroll', measure);
      window.removeEventListener('resize', measure);
      resize?.disconnect();
      mutations?.disconnect();
    };
  }, [el]);

  const reveal = useCallback(
    (dir: 'start' | 'end') => {
      if (el === null) return;
      const to = revealNext(dir, el.scrollLeft, el.clientWidth, el.scrollWidth, stripExtents(el));
      if (to === null) return;
      el.scrollTo({ left: to, behavior: prefersReducedMotion() ? 'auto' : 'smooth' });
    },
    [el],
  );

  return { attach, edges, reveal };
}
