import { type Tokens } from './tokens';

/**
 * Pure conversion of `tokens` into the string tree that `tokens.css.ts` hands to
 * vanilla-extract's `createGlobalTheme` (one CSS custom property per leaf).
 *
 * Numbers get their CSS unit here (px / ms / deg / %), so every consumer reads
 * ready-to-use values (`vars.radius.lg` → `12px`). Data that only JavaScript
 * consumes (glow pulse shapes, elevation metadata) stays in `tokens` and is not
 * turned into custom properties.
 */

const px = (n: number): string => `${String(n)}px`;
const ms = (n: number): string => `${String(n)}ms`;
const num = (n: number): string => String(n);

function mapValues<T extends Record<string, unknown>, R>(
  obj: T,
  fn: (value: T[keyof T], key: keyof T) => R,
): { [K in keyof T]: R } {
  const out: Partial<Record<keyof T, R>> = {};
  for (const key of Object.keys(obj) as (keyof T)[]) {
    out[key] = fn(obj[key], key);
  }
  return out as { [K in keyof T]: R };
}

/** `['#a', '#b']` → `{ 0: '#a', 1: '#b' }` (custom properties need named leaves). */
function indexed(list: readonly string[]): Record<`${number}`, string> {
  const out: Record<`${number}`, string> = {};
  list.forEach((value, i) => {
    out[`${i}`] = value;
  });
  return out;
}

export function themeFromTokens(t: Tokens) {
  const { content, ...colorGroups } = t.color;
  return {
    color: { ...colorGroups, content: indexed(content) },
    shadow: { ...t.shadow },
    bevel: { ...t.bevel },
    texture: { ...t.texture },
    glow: {
      level: mapValues(t.glow.level, num),
      radius: mapValues(t.glow.radiusPx, px),
      layerAlpha: mapValues(t.glow.layerAlpha, num),
      lowFxRadius: px(t.glow.lowFx.radiusPx),
      lowFxAlpha: num(t.glow.lowFx.alpha),
      coreLift: num(t.glow.coreLift),
      minCoreL: num(t.glow.minCoreL),
    },
    radius: mapValues(t.radius, px),
    blur: {
      panel: px(t.blur.panel),
      popover: px(t.blur.popover),
      saturatePanel: `${String(t.blur.saturate.panel * 100)}%`,
      saturatePopover: `${String(t.blur.saturate.popover * 100)}%`,
    },
    press: {
      sink: mapValues(t.press.sinkPx, px),
      lift: px(t.press.liftPx),
      tiltMax: `${String(t.press.tiltMaxDeg)}deg`,
      perspective: px(t.press.perspectivePx),
      faderScale: num(t.press.faderScale),
    },
    motion: {
      duration: mapValues(t.motion.duration, ms),
      easing: { ...t.motion.easing },
      holdConfirm: ms(t.timing.holdConfirmMs),
    },
    type: {
      ui: {
        family: t.type.ui.family,
        size: mapValues(t.type.ui.size, px),
        weight: mapValues(t.type.ui.weight, num),
      },
      mono: {
        family: t.type.mono.family,
        size: mapValues(t.type.mono.size, px),
        features: t.type.mono.features,
      },
      show: { size: mapValues(t.type.show.size, px) },
    },
    focus: {
      ring: px(t.focus.ringPx),
      offset: px(t.focus.offsetPx),
      color: t.color.accent.focus,
    },
    touch: mapValues(t.touch, px),
    noise: {
      opacity: num(t.noise.opacity),
      pageOpacity: num(t.noise.pageOpacity),
      size: px(t.noise.size),
      blend: t.noise.blend,
    },
    z: {
      canvas: num(t.elevation.canvas.z),
      panel: num(t.elevation.panel.z),
      raised: num(t.elevation.raised.z),
      floating: num(t.elevation.floating.z),
      toast: num(t.elevation.toast.z),
      safety: num(t.elevation.safety.z),
    },
  };
}

export type Theme = ReturnType<typeof themeFromTokens>;
