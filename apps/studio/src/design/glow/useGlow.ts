import { type CSSProperties, type RefObject, useLayoutEffect, useRef } from 'react';

import { type GlowState, glowStyle } from './glow';
import { type GlowDriver, type GlowSource, type GlowTarget, sharedGlowDriver } from './GlowDriver';

/**
 * Binds an element to a live glow source for as long as the component is
 * mounted (07 §7.4). The source may change identity on every render: the
 * driver always samples the latest one, and re-binding only happens when the
 * glow switches between live and static. Pass `null` for static glows
 * (render `glowInlineStyle` instead).
 */
export function useGlow(
  ref: RefObject<(Element & GlowTarget) | null>,
  source: GlowSource | null | undefined,
  driver?: GlowDriver,
): void {
  const latest = useRef(source);
  useLayoutEffect(() => {
    latest.current = source;
  });
  const live = source !== null && source !== undefined;
  useLayoutEffect(() => {
    const el = ref.current;
    if (!live || el === null) return undefined;
    const d = driver ?? sharedGlowDriver();
    return d.attach(
      el,
      (now) => {
        const current = latest.current;
        // The binding is dropped before `latest` can become null; idle black is a safe fallback.
        return current ? current(now) : { color: [0, 0, 0], intensity: 0 };
      },
      performance.now(),
    );
  }, [live, ref, driver]);
}

/** Inline style carrying a static glow's custom properties (Document colours, synthetic levels). */
export function glowInlineStyle(state: GlowState, extra?: CSSProperties): CSSProperties {
  return { ...(glowStyle(state) as CSSProperties), ...extra };
}

/** Data attributes mirroring a static glow state (the driver toggles the same ones for live glows). */
export function glowDataAttributes(state: GlowState): Record<string, string | undefined> {
  return {
    'data-glow-hollow': state.hollow ? '' : undefined,
    'data-glow-hdr': state.hdr ? '' : undefined,
    'data-glow-stale': state.stale ? '' : undefined,
  };
}
