/**
 * The perf overlay pill of a node card (07 §8.8 R9): `0.42 ms · 3 %` with a
 * heat LED, "≈" for fused kernels and `GPU —` when the adapter cannot time.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { type ReactElement } from 'react';

import { GlowChip, tokens } from '@/design';

import { type PerfBadgeModel } from './perfModel';
import * as css from './perf.css';

const HEAT_WORD = { cool: 'low', warm: 'moderate', hot: 'high' } as const;
const HEAT_COLOR = {
  cool: tokens.color.state.ok,
  warm: tokens.color.state.warn,
  hot: tokens.color.state.error,
} as const;
const HEAT_GLOW = {
  cool: tokens.glow.level.idle,
  warm: tokens.glow.level.active,
  hot: tokens.glow.level.alert,
} as const;

export function PerfBadge(props: { readonly model: PerfBadgeModel; readonly nodeLabel: string }): ReactElement {
  const { model } = props;
  const gpu = model.gpu;
  return (
    <span
      className={css.pill[model.heat]}
      role="img"
      data-perf-badge={model.heat}
      aria-label={`${props.nodeLabel} cost ${model.text} (${HEAT_WORD[model.heat]}): ${model.detail}`}
      title={model.detail}
    >
      <GlowChip color={HEAT_COLOR[model.heat]} intensity={HEAT_GLOW[model.heat]} size={8} />
      <span>{model.text}</span>
      {gpu.kind === 'unavailable' && (
        <span className={css.gpuNote} aria-hidden="true" title={gpu.reason}>
          GPU —
        </span>
      )}
    </span>
  );
}

/** Content equality of two badge models (node card memo). */
export function samePerfBadge(a: PerfBadgeModel | null, b: PerfBadgeModel | null): boolean {
  if (a === b) return true;
  if (a === null || b === null) return false;
  return (
    a.text === b.text &&
    a.heat === b.heat &&
    a.kernel === b.kernel &&
    a.gpu.kind === b.gpu.kind &&
    a.detail === b.detail
  );
}
