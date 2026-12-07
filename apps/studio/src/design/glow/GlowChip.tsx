import { useMemo, useRef } from 'react';

import { tokens } from '../tokens';
import { glowFromCss } from './glow';
import * as css from './glow.css';
import { type GlowSource } from './GlowDriver';
import { glowDataAttributes, glowInlineStyle, useGlow } from './useGlow';

export type ChipShape = 'square' | 'dot' | 'bar';

export interface GlowChipProps {
  /** Content colour from the Document (sRGB `#RRGGBB` / `rgb()`); used until/unless `source` is given. */
  readonly color: string;
  /** Static intensity g ∈ [0, 1] (a `tokens.glow.level`). Ignored when `source` is given. */
  readonly intensity?: number;
  /** Live engine data (LiveBus `values`/`meters`): colour and intensity per frame (07 §7.4). */
  readonly source?: GlowSource | null | undefined;
  /** `square` 12–16 px, `dot` LED, or a full-height `bar`. Default `square`. */
  readonly shape?: ChipShape;
  /** Square/dot edge length in px (12–16 per 07 §7.3). Default 14. Ignored for `bar`. */
  readonly size?: number;
  /** Accessible name; without it the chip is decorative (`aria-hidden`), as state is always also given in text. */
  readonly label?: string;
  readonly className?: string;
}

/**
 * Glowing colour chip (07 §7.3 / §7.4). With a static `intensity` it renders the
 * Document colour once; with a live `source` the shared `GlowDriver` updates it
 * per frame without re-rendering React.
 */
export function GlowChip({
  color,
  intensity = tokens.glow.level.idle,
  source,
  shape = 'square',
  size = 14,
  label,
  className,
}: GlowChipProps) {
  const ref = useRef<HTMLSpanElement>(null);
  const live = source !== null && source !== undefined;
  useGlow(ref, source);
  const state = useMemo(() => glowFromCss(color, intensity), [color, intensity]);
  const dims = shape === 'bar' ? undefined : { width: `${String(size)}px`, height: `${String(size)}px` };
  return (
    <span
      ref={ref}
      className={[css.chip, css.shape[shape], className].filter(Boolean).join(' ')}
      style={live ? dims : glowInlineStyle(state, dims)}
      {...(live ? {} : glowDataAttributes(state))}
      data-shape={shape}
      {...(label === undefined ? { 'aria-hidden': true } : { role: 'img', 'aria-label': label })}
    />
  );
}

export interface ColorChipProps extends Omit<GlowChipProps, 'source' | 'intensity'> {
  /** Lit state: `glow.active` when true, `glow.idle` otherwise (07 §7.3 chip at idle on stopped clips). */
  readonly lit?: boolean;
}

/** A Document colour chip (track/clip/prop colour) at idle or active glow; no live data. */
export function ColorChip({ lit = false, ...rest }: ColorChipProps) {
  return <GlowChip {...rest} intensity={lit ? tokens.glow.level.active : tokens.glow.level.idle} />;
}
