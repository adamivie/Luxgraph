import { createElement, type HTMLAttributes, type ReactNode, useId } from 'react';

import {
  glassHeaderSheen,
  glassNested,
  glassOverViewport,
  glassPanel,
  raisedCard,
  raisedCardInteractive,
} from '../recipes.css';
import { cx } from '../widgets/types';
import * as css from './glass.css';
import { type ViewportCopySource } from './viewportCopy';
import { ViewportBackdrop } from './ViewportBackdrop';

type PanelElement = 'section' | 'div' | 'aside' | 'header' | 'footer' | 'nav' | 'article';

export interface GlassPanelProps extends Omit<HTMLAttributes<HTMLElement>, 'title'> {
  readonly as?: PanelElement;
  /** Header title; adds the header sheen (07 §7.2 layer 4) and labels the region. */
  readonly title?: ReactNode;
  /** Controls at the right of the header. */
  readonly actions?: ReactNode;
  /** Edges that touch the window/another panel are square (07 §7.2). */
  readonly docked?: readonly ('left' | 'right' | 'top' | 'bottom')[];
  readonly padding?: 'none' | 'sm' | 'md' | 'lg';
  /**
   * Panel floats over the 3D viewport: draw the pre-blurred viewport copy as
   * the backdrop instead of `backdrop-filter` (07 §7.2, SC-07-5).
   */
  readonly viewportCopy?: ViewportCopySource;
  /** Nested inside another glass panel: solid `fillStrong`, no own blur (blur budget, 07 §7.2). */
  readonly nested?: boolean;
}

/**
 * Black-glass panel, elevation 1 (07 §7.2): backdrop blur, translucent fill
 * with sheen, grain, gradient edge, inner top highlight, outer shadow.
 */
export function GlassPanel({
  as = 'section',
  title,
  actions,
  docked = [],
  padding = 'md',
  viewportCopy,
  nested = false,
  className,
  children,
  ...rest
}: GlassPanelProps) {
  const titleId = useId();
  const hasHeader = title !== undefined || actions !== undefined;
  return createElement(
    as,
    {
      ...rest,
      'aria-labelledby': title !== undefined && rest['aria-label'] === undefined ? titleId : rest['aria-labelledby'],
      className: cx(
        nested ? glassNested : glassPanel,
        !nested && hasHeader && glassHeaderSheen,
        !nested && viewportCopy !== undefined && glassOverViewport,
        css.padding[padding],
        ...docked.map((d) => css.docked[d]),
        className,
      ),
      'data-elevation': nested ? 'nested' : 'panel',
    },
    !nested && viewportCopy !== undefined && <ViewportBackdrop source={viewportCopy} />,
    hasHeader && (
      <div className={css.header}>
        {title !== undefined && (
          <h2 id={titleId} className={css.title}>
            {title}
          </h2>
        )}
        {actions !== undefined && <div className={css.actions}>{actions}</div>}
      </div>
    ),
    children,
  );
}

export interface RaisedCardProps extends HTMLAttributes<HTMLDivElement> {
  /** Hover lifts 1 px (cards that open/select something). */
  readonly interactive?: boolean;
}

/** Raised card, elevation 2 (07 §7.2): node cards, mixer strips, inspector groups. No own blur. */
export function RaisedCard({ interactive = false, className, ...rest }: RaisedCardProps) {
  return (
    <div
      {...rest}
      className={cx(raisedCard, interactive && raisedCardInteractive, className)}
      data-elevation="raised"
    />
  );
}
