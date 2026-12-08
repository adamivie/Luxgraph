import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useCallback,
  useLayoutEffect,
  useMemo,
  useRef,
} from 'react';

import { type ViewportCopySource } from '../glass/viewportCopy';
import { ViewportBackdrop } from '../glass/ViewportBackdrop';
import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as css from './toolbar.css';
import { Tooltip } from './Tooltip';
import { cx, type DemoState } from './types';

export interface ToolbarProps {
  /** Accessible name of the toolbar. */
  readonly label: string;
  readonly orientation?: 'horizontal' | 'vertical';
  /** Draw over a 3D viewport (no `backdrop-filter`; glass uses the viewport copy, 07 §7.2). */
  readonly overViewport?: boolean;
  /** Pre-blurred viewport copy drawn behind the glass when `overViewport` (SC-07-5). */
  readonly viewportCopy?: ViewportCopySource;
  readonly className?: string;
  readonly children: ReactNode;
}

/** Marks a ToolButton for the toolbar's roving tabindex. */
const TOOL_ATTR = 'data-tool-button';

/**
 * Floating glass toolbar (07 §9.2 tools, §11 toolbar toggles): elevation 3,
 * `role="toolbar"` with a roving tabindex across its tool buttons (arrows
 * along the orientation, Home/End); the last focused tool is the tab stop,
 * else the active one. Over the viewport it never blurs the WebGL canvas: it
 * draws the pre-blurred viewport copy or a solid fill.
 */
export function Toolbar({
  label,
  orientation = 'horizontal',
  overViewport = false,
  viewportCopy,
  className,
  children,
}: ToolbarProps): ReactNode {
  const ref = useRef<HTMLDivElement>(null);
  const current = useRef<HTMLElement | null>(null);

  const tools = useCallback((): HTMLElement[] => {
    const root = ref.current;
    return root === null ? [] : [...root.querySelectorAll<HTMLElement>(`[${TOOL_ATTR}]`)];
  }, []);

  // Exactly one tab stop: the remembered tool if still present, else the active one, else the first.
  useLayoutEffect(() => {
    const all = tools();
    const remembered = current.current !== null && all.includes(current.current) ? current.current : null;
    const stop = remembered ?? all.find((el) => el.getAttribute('aria-pressed') === 'true') ?? all[0] ?? null;
    for (const el of all) el.tabIndex = el === stop ? 0 : -1;
  });

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    const all = tools();
    const index = all.findIndex((el) => el === document.activeElement);
    if (index < 0) return;
    const nextKey = orientation === 'horizontal' ? 'ArrowRight' : 'ArrowDown';
    const prevKey = orientation === 'horizontal' ? 'ArrowLeft' : 'ArrowUp';
    let next: HTMLElement | undefined;
    if (e.key === nextKey) next = all[(index + 1) % all.length];
    else if (e.key === prevKey) next = all[(index - 1 + all.length) % all.length];
    else if (e.key === 'Home') next = all[0];
    else if (e.key === 'End') next = all[all.length - 1];
    if (next === undefined) return;
    e.preventDefault();
    for (const el of all) el.tabIndex = el === next ? 0 : -1;
    current.current = next;
    next.focus();
  };

  return (
    <div
      ref={ref}
      role="toolbar"
      aria-label={label}
      aria-orientation={orientation}
      className={cx(css.toolbar, overViewport && css.overViewport, className)}
      data-elevation="floating"
      data-viewport-copy={overViewport && viewportCopy !== undefined ? '' : undefined}
      onKeyDown={onKeyDown}
      onFocus={(e) => {
        if (e.target instanceof HTMLElement && e.target.hasAttribute(TOOL_ATTR)) current.current = e.target;
      }}
    >
      {overViewport && viewportCopy !== undefined && <ViewportBackdrop source={viewportCopy} />}
      {children}
    </div>
  );
}

/** Divider between groups of tools. */
export function ToolSeparator(): ReactNode {
  return <span role="separator" className={css.separator} />;
}

export interface ToolButtonProps {
  readonly label: string;
  readonly glyph: string;
  readonly shortcut?: string;
  /** The active tool (toggle state, `aria-pressed`) carries the LED chip. */
  readonly active?: boolean;
  readonly disabled?: boolean;
  /** Reason shown in the tooltip when disabled ("Unlock to move", 07 §9.2). */
  readonly disabledReason?: string;
  /** LED colour of the active tool. Default `accent.ui`. */
  readonly color?: string;
  readonly onClick: () => void;
  readonly demoState?: DemoState;
}

/**
 * Square raised icon button for toolbars (07 §7.3 Button recipe): hover lifts,
 * press sinks 1 px, the active tool shows a glowing LED chip. The tooltip
 * shows label + shortcut, or why the tool is unavailable; a disabled tool
 * stays focusable (`aria-disabled`) so that reason can be read.
 */
export function ToolButton({
  label,
  glyph,
  shortcut,
  active,
  disabled = false,
  disabledReason,
  color = tokens.color.accent.ui,
  onClick,
  demoState,
}: ToolButtonProps): ReactNode {
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  const tip = disabled && disabledReason !== undefined ? `${label} — ${disabledReason}` : label;
  return (
    <Tooltip content={tip} {...(shortcut === undefined || disabled ? {} : { shortcut })}>
      <button
        type="button"
        className={css.tool}
        style={glowInlineStyle(glow)}
        aria-label={label}
        aria-pressed={active}
        aria-disabled={disabled || undefined}
        aria-keyshortcuts={shortcut}
        data-demo-state={demoState}
        {...{ [TOOL_ATTR]: '' }}
        onClick={() => {
          if (!disabled) onClick();
        }}
      >
        <span className={css.glyph} aria-hidden="true">
          {glyph}
        </span>
        {active === true && <span className={css.led} aria-hidden="true" />}
      </button>
    </Tooltip>
  );
}
