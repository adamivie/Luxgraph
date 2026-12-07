import {
  createContext,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useContext,
  useRef,
  useState,
} from 'react';

import { Button, type ButtonProps, GlassPopover } from '@/design';

import { displayChord } from '../commands/keys';
import { getActionCtx, runAction } from '../commands/useActions';
import { useServices } from '../services';
import * as css from './menu.css';

export interface MenuItem {
  readonly label: string;
  /** Runs a registered action (enablement and shortcut come from the registry). */
  readonly actionId?: string;
  readonly onSelect?: () => void;
  readonly disabled?: boolean;
  /** Radio/checkbox state (rendered as `menuitemradio` with `aria-checked`). */
  readonly checked?: boolean;
  readonly danger?: boolean;
  readonly separatorBefore?: boolean;
}

interface ResolvedItem {
  readonly label: string;
  readonly disabled: boolean;
  readonly checked: boolean | undefined;
  readonly danger: boolean;
  readonly separatorBefore: boolean;
  readonly shortcut: string | null;
  readonly select: () => void;
}

function useResolve(): (items: readonly MenuItem[]) => ResolvedItem[] {
  const services = useServices();
  return useCallback(
    (items) =>
      items.map((it) => {
        const actionId = it.actionId;
        const enabledByRegistry =
          actionId === undefined ? true : services.registry.isEnabled(actionId, getActionCtx(services));
        const chord = actionId === undefined ? undefined : services.registry.keysOf(actionId)[0];
        return {
          label: it.label,
          disabled: it.disabled === true || !enabledByRegistry,
          checked: it.checked,
          danger: it.danger === true,
          separatorBefore: it.separatorBefore === true,
          shortcut: chord === undefined ? null : displayChord(chord, services.platform),
          select: () => {
            if (it.onSelect !== undefined) it.onSelect();
            else if (actionId !== undefined) void runAction(services, actionId);
          },
        };
      }),
    [services],
  );
}

/**
 * Menu items with WAI-ARIA menu keyboard behaviour: Up/Down (wrapping),
 * Home/End, type-ahead by first letter, Enter/Space select. Escape and
 * outside presses are handled by the surrounding `GlassPopover`.
 */
function MenuItems({ items, onDone }: { items: readonly ResolvedItem[]; onDone: () => void }) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);

  const move = (from: number, step: number): void => {
    const n = items.length;
    for (let k = 1; k <= n; k++) {
      const i = (from + step * k + n * k) % n;
      const el = refs.current[i];
      if (el !== null && el !== undefined) {
        el.focus();
        return;
      }
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    const index = refs.current.findIndex((el) => el === document.activeElement);
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        move(index, 1);
        return;
      case 'ArrowUp':
        e.preventDefault();
        move(index < 0 ? 0 : index, -1);
        return;
      case 'Home':
        e.preventDefault();
        move(-1, 1);
        return;
      case 'End':
        e.preventDefault();
        move(0, -1);
        return;
      case 'Tab':
        e.preventDefault();
        onDone();
        return;
      default:
        if (e.key.length === 1 && /\S/.test(e.key) && !e.ctrlKey && !e.metaKey && !e.altKey) {
          const ch = e.key.toLowerCase();
          const n = items.length;
          for (let k = 1; k <= n; k++) {
            const i = (Math.max(index, 0) + k) % n;
            if (items[i]?.label.toLowerCase().startsWith(ch) === true) {
              refs.current[i]?.focus();
              e.preventDefault();
              return;
            }
          }
        }
    }
  };

  return (
    <div className={css.menu} onKeyDown={onKeyDown}>
      {items.map((it, i) => (
        <div key={`${it.label}-${String(i)}`} role="none" style={{ display: 'contents' }}>
          {it.separatorBefore && i > 0 && <div role="separator" className={css.separator} />}
          <button
            ref={(el) => {
              refs.current[i] = el;
            }}
            type="button"
            role={it.checked === undefined ? 'menuitem' : 'menuitemradio'}
            aria-checked={it.checked}
            aria-disabled={it.disabled || undefined}
            tabIndex={-1}
            className={css.item}
            data-danger={it.danger || undefined}
            onClick={() => {
              if (it.disabled) return;
              onDone();
              it.select();
            }}
          >
            <span className={css.check} aria-hidden="true">
              {it.checked === true ? '●' : ''}
            </span>
            <span>{it.label}</span>
            {it.shortcut !== null ? <span className={css.shortcut}>{it.shortcut}</span> : <span />}
          </button>
        </div>
      ))}
    </div>
  );
}

export interface MenuButtonProps extends Omit<ButtonProps, 'onClick' | 'children'> {
  readonly label: string;
  readonly items: readonly MenuItem[] | (() => readonly MenuItem[]);
  readonly children: ReactNode;
}

/** A button that opens a menu (`aria-haspopup="menu"`); Down/Enter/Space open it with focus on the first item. */
export function MenuButton({ label, items, children, ...rest }: MenuButtonProps) {
  const ref = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const resolve = useResolve();
  const list = open ? resolve(typeof items === 'function' ? items() : items) : [];
  return (
    <>
      <Button
        {...rest}
        ref={ref}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => {
          setOpen((o) => !o);
        }}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            setOpen(true);
          }
        }}
      >
        {children}
      </Button>
      <GlassPopover
        open={open}
        role="menu"
        label={label}
        anchorRef={ref}
        onClose={() => {
          setOpen(false);
        }}
      >
        <MenuItems
          items={list}
          onDone={() => {
            setOpen(false);
          }}
        />
      </GlassPopover>
    </>
  );
}

// ------------------------------------------------------------------ context menus

interface OpenMenu {
  readonly label: string;
  readonly items: readonly MenuItem[];
  readonly x: number;
  readonly y: number;
  readonly returnFocus: HTMLElement | null;
}

const ContextMenuContext = createContext<((m: OpenMenu) => void) | null>(null);

/** Hosts the window's single context menu (07 §6.4 context menu infrastructure). */
export function ContextMenuProvider({ children }: { children: ReactNode }) {
  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const anchorRef = useRef<HTMLSpanElement>(null);
  const resolve = useResolve();
  const close = (): void => {
    const back = menu?.returnFocus ?? null;
    setMenu(null);
    if (back?.isConnected === true) back.focus({ preventScroll: true });
  };
  return (
    <ContextMenuContext value={setMenu}>
      {children}
      <span
        ref={anchorRef}
        className={css.anchor}
        style={{ left: `${String(menu?.x ?? 0)}px`, top: `${String(menu?.y ?? 0)}px` }}
        aria-hidden="true"
      />
      <GlassPopover
        open={menu !== null}
        role="menu"
        label={menu?.label ?? 'Menu'}
        anchorRef={anchorRef}
        onClose={close}
      >
        <MenuItems items={menu === null ? [] : resolve(menu.items)} onDone={close} />
      </GlassPopover>
    </ContextMenuContext>
  );
}

export interface ContextMenuHandlers {
  readonly onContextMenu: (e: MouseEvent<HTMLElement>) => void;
  readonly onKeyDown: (e: KeyboardEvent<HTMLElement>) => void;
}

/**
 * Context menu for an element: right-click opens at the pointer; Shift+F10
 * or the ContextMenu key opens at the element (keyboard access, 07 §22.1).
 */
export function useContextMenu(label: string, items: () => readonly MenuItem[]): ContextMenuHandlers {
  const open = useContext(ContextMenuContext);
  return {
    onContextMenu: (e) => {
      if (open === null) return;
      e.preventDefault();
      e.stopPropagation();
      open({ label, items: items(), x: e.clientX, y: e.clientY, returnFocus: e.currentTarget });
    },
    onKeyDown: (e) => {
      if (open === null) return;
      if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
        e.preventDefault();
        e.stopPropagation();
        const r = e.currentTarget.getBoundingClientRect();
        open({ label, items: items(), x: r.left + 8, y: r.bottom, returnFocus: e.currentTarget });
      }
    },
  };
}
