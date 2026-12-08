import { type ReactNode } from 'react';

import { usePalette } from '../fx';
import { stateColor } from '../glyphs';
import { GlowChip } from '../glow/GlowChip';
import { tokens } from '../tokens';
import * as css from './statusBanner.css';
import { cx } from './types';

export type StatusBannerTone = 'error' | 'warn' | 'info' | 'ok';

export interface StatusBannerProps {
  readonly tone: StatusBannerTone;
  /** State glyph shown with the text (07 §7.8: never colour alone). */
  readonly glyph: string;
  readonly title: ReactNode;
  readonly children?: ReactNode;
  /** Buttons on the right. */
  readonly actions?: ReactNode | undefined;
  /** Errors interrupt (`alert`); other tones are announced politely (`status`). */
  readonly id?: string | undefined;
  readonly className?: string | undefined;
}

/**
 * Inline status banner (07 §7.3, §21.4): inset well, glowing state chip,
 * glyph + title + detail, actions. Errors use `role="alert"`, the rest
 * `role="status"`.
 */
export function StatusBanner({ tone, glyph, title, children, actions, id, className }: StatusBannerProps) {
  const palette = usePalette();
  return (
    <div
      id={id}
      className={cx(css.banner, css.tone[tone], className)}
      role={tone === 'error' ? 'alert' : 'status'}
      data-tone={tone}
    >
      <span className={css.chip}>
        <GlowChip
          color={stateColor(tone, palette)}
          shape="dot"
          size={8}
          intensity={tone === 'error' ? tokens.glow.level.alert : tokens.glow.level.active}
        />
        <span className={css.glyph} aria-hidden="true">
          {glyph}
        </span>
      </span>
      <span className={css.text}>
        <span className={css.title}>{title}</span>
        {children !== undefined && <span className={css.detail}>{children}</span>}
      </span>
      {actions !== undefined && <span className={css.actions}>{actions}</span>}
    </div>
  );
}
