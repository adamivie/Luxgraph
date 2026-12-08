/**
 * Quick-fix menu (02 §19): the fixes of one diagnostic as menu items; choosing
 * one sends its `commands` (ready `cmd.apply` items from the engine) as one
 * envelope labelled with the fix label. Arrow keys move, Enter applies,
 * Escape closes (focus returns to the badge).
 *
 * Owner: panels agent.
 */

import { type KeyboardEvent, type ReactElement, useMemo, useRef } from 'react';

import { GlassPopover } from '@/design';
import { type GraphQuickFix } from '@/model';
import { useServices } from '@/shell';

import { fixCommands } from './diagnosticLook';
import { sendCommands } from './editAccess';
import * as css from './graphPanels.css';

/** A menu item that is not an engine fix (e.g. "Open shader editor at error line"). */
export interface QuickFixExtra {
  readonly label: string;
  readonly run: () => void;
}

export interface QuickFixMenuProps {
  readonly fixes: readonly GraphQuickFix[];
  /** Items listed before the fixes. */
  readonly extra?: readonly QuickFixExtra[];
  readonly anchor: HTMLElement;
  readonly onClose: () => void;
}

/** Applies one quick-fix as one envelope (resolves false when it was malformed or refused). */
export function applyQuickFix(services: ReturnType<typeof useServices>, fix: GraphQuickFix): Promise<boolean> {
  const commands = fixCommands(fix);
  if (commands === null) {
    services.toasts.push({ severity: 'warn', message: `${fix.label}: the engine sent no usable commands.` });
    return Promise.resolve(false);
  }
  return sendCommands(services, commands, fix.label);
}

export function QuickFixMenu({ fixes, extra = [], anchor, onClose }: QuickFixMenuProps): ReactElement {
  const services = useServices();
  const anchorRef = useMemo(() => ({ current: anchor }), [anchor]);
  const list = useRef<HTMLDivElement | null>(null);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    const items = [...(list.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [])];
    const i = items.findIndex((b) => b === document.activeElement);
    let next = -1;
    if (e.key === 'ArrowDown') next = (i + 1) % items.length;
    else if (e.key === 'ArrowUp') next = (i - 1 + items.length) % items.length;
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = items.length - 1;
    if (next < 0) return;
    e.preventDefault();
    items[next]?.focus();
  };

  return (
    <GlassPopover open anchorRef={anchorRef} label="Quick fixes" role="menu" onClose={onClose}>
      <div ref={list} className={css.gutterList} onKeyDown={onKeyDown}>
        {extra.map((item) => (
          <button
            key={`extra:${item.label}`}
            type="button"
            role="menuitem"
            className={css.crumb}
            onClick={() => {
              onClose();
              item.run();
            }}
          >
            {item.label}
          </button>
        ))}
        {fixes.map((fix) => (
          <button
            key={fix.label}
            type="button"
            role="menuitem"
            className={css.crumb}
            onClick={() => {
              onClose();
              void applyQuickFix(services, fix);
            }}
          >
            {fix.label}
          </button>
        ))}
      </div>
    </GlassPopover>
  );
}
