/**
 * Native menu ↔ command registry: `menu://command {id}` runs the registry
 * command `id` (unknown ids are reported once as a warning toast, never
 * thrown), and the menu state (undo/redo availability, connection, show
 * mode) is pushed with `syncMenu` whenever it changes (deduplicated).
 *
 * Owner: desktop agent.
 */

import { useEffect } from 'react';

import { getActionCtx, runAction } from '../commands/useActions';
import { type ShellServices } from '../services';
import { type DesktopHost, type DesktopMenuState, type Unsubscribe } from './desktopHost';

export function menuStateOf(services: ShellServices): DesktopMenuState {
  const ctx = getActionCtx(services);
  return { canUndo: ctx.canUndo, canRedo: ctx.canRedo, connected: ctx.connected, showMode: ctx.mode === 'show' };
}

const sameState = (a: DesktopMenuState, b: DesktopMenuState): boolean =>
  a.canUndo === b.canUndo && a.canRedo === b.canRedo && a.connected === b.connected && a.showMode === b.showMode;

export function bridgeMenus(host: DesktopHost, services: ShellServices): Unsubscribe {
  const warned = new Set<string>();
  const offMenu = host.onMenuCommand((id) => {
    void runAction(services, id).then((outcome) => {
      if (outcome !== 'unknown' || warned.has(id)) return;
      warned.add(id);
      services.toasts.push({
        severity: 'warn',
        message: `This menu item is not available in this version of the Studio (${id}).`,
        key: `menu.unknown.${id}`,
      });
    });
  });

  let last = menuStateOf(services);
  host.syncMenu(last);
  const offStore = services.store.subscribe(() => {
    const next = menuStateOf(services);
    if (sameState(next, last)) return;
    last = next;
    host.syncMenu(next);
  });

  return () => {
    offMenu();
    offStore();
  };
}

/** Bridges the native menus while the shell is mounted (desktop only; no-op in the web build). */
export function useDesktopMenus(services: ShellServices): void {
  useEffect(() => (services.desktop === null ? undefined : bridgeMenus(services.desktop, services)), [services]);
}
