/**
 * Content swatch colours (07 §7.3: 24 luminous swatches) for run segments
 * and unpatched strings, as CSS variables.
 *
 * Owner: patch agent.
 */

import { vars } from '@/design';
import { SWATCH_COUNT } from '@/model';

/** Content swatch `i` as a CSS variable (wraps around the 24 swatches). */
export function swatchColor(i: number): string {
  const k = ((i % SWATCH_COUNT) + SWATCH_COUNT) % SWATCH_COUNT;
  return vars.color.content[String(k) as `${number}`] ?? vars.color.accent.ui;
}
