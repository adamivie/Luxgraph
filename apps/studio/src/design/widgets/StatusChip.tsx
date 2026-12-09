import { type ReactNode } from 'react';

import { usePalette } from '../fx';
import { stateColor, STATE_GLYPHS } from '../glyphs';
import { GlowChip } from '../glow/GlowChip';
import { type GlowSource } from '../glow/GlowDriver';
import { type StateColor, tokens } from '../tokens';
import * as css from './statusChip.css';
import { cx, type DemoState, flag } from './types';

export interface StatusChipProps {
  /** Semantic state: sets the LED colour and the glyph (07 §7.8). */
  readonly state: StateColor;
  readonly label: ReactNode;
  /** Mono value after the label ("2 ms", "41 ✓ 2 ▲"). */
  readonly value?: ReactNode;
  /** LED lit at `glow.active` (e.g. packets flowing) instead of idle. */
  readonly lit?: boolean;
  /** Live LED glow (e.g. pps-driven pulse, 07 §7.4). */
  readonly source?: GlowSource | null;
  /** Makes the chip a button (click → details panel). */
  readonly onClick?: () => void;
  readonly disabled?: boolean;
  /** Tooltip (e.g. the full "label value" where a narrow layout hides part of it). */
  readonly title?: string;
  readonly demoState?: DemoState;
  readonly className?: string;
}

/** Status chip for the top bar / status bar (07 §21.1): LED + glyph + label + value. */
export function StatusChip({
  state,
  label,
  value,
  lit = false,
  source,
  onClick,
  disabled = false,
  title,
  demoState,
  className,
}: StatusChipProps) {
  const palette = usePalette();
  const content = (
    <>
      <GlowChip
        color={stateColor(state, palette)}
        shape="dot"
        size={7}
        intensity={lit ? tokens.glow.level.active : tokens.glow.level.idle}
        source={source}
      />
      <span className={css.glyph} aria-hidden="true">
        {STATE_GLYPHS[state]}
      </span>
      <span data-part="label">{label}</span>
      {value !== undefined && (
        <span className={css.value} data-part="value">
          {value}
        </span>
      )}
    </>
  );
  const common = {
    className: cx(css.chip, className),
    'data-state': state,
    'data-demo-state': demoState,
    'data-disabled': flag(disabled),
    ...(title === undefined ? {} : { title }),
  };
  return onClick === undefined ? (
    <span {...common}>{content}</span>
  ) : (
    <button
      type="button"
      {...common}
      aria-disabled={disabled || undefined}
      onClick={() => {
        if (!disabled) onClick();
      }}
    >
      {content}
    </button>
  );
}
