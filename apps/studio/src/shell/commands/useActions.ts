/**
 * React bindings of the command registry: the action context, running actions
 * with failure reporting, and the window-level shortcut resolver (07 §22.2).
 */

import { useCallback, useEffect, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';
import { useShallow } from 'zustand/react/shallow';

import { type StudioState } from '@/state';

import { reportFailure } from '../engine/calls';
import { type ShellServices, useServices } from '../services';
import { chordFromEvent, isKeyOwnedByTarget, isTextEditingTarget } from './keys';
import { type ActionCtx, type RunOutcome, type UiAction } from './registry';

function isSessionUp(kind: StudioState['conn']['state']['kind']): boolean {
  return kind === 'live' || kind === 'syncing' || kind === 'resyncing';
}

const NO_PERMISSIONS: readonly string[] = [];

function ctxOf(s: StudioState): ActionCtx {
  return {
    mode: s.ui.mode,
    connected: isSessionUp(s.conn.state.kind),
    permissions: s.conn.session?.permissions ?? NO_PERMISSIONS,
    canUndo: s.history.canUndo,
    canRedo: s.history.canRedo,
  };
}

/** The current action context (non-reactive; for event handlers). */
export function getActionCtx(services: ShellServices): ActionCtx {
  return ctxOf(services.store.getState());
}

/** The action context as React state (re-renders when enablement inputs change). */
export function useActionCtx(): ActionCtx {
  const { store } = useServices();
  return useStore(
    store,
    useShallow((s: StudioState) => ctxOf(s)),
  );
}

/**
 * A key that changes whenever any action's enablement changes, for views that
 * list actions and must not show stale availability (the palette). `when`
 * predicates may read more than {@link ActionCtx} — the document mirror, say,
 * whose edits settle while the palette is open — so this re-evaluates every
 * action on each store change; the string compares by value, so the view only
 * re-renders when some action actually turns on or off.
 */
export function useEnablementKey(): string {
  const { store, registry } = useServices();
  const version = useRegistryVersion();
  const select = useCallback(
    // Keyed by `version` too, so actions registered or rebound later re-render the view.
    (s: StudioState): string => {
      const ctx = ctxOf(s);
      let key = `${String(version)}:`;
      for (const a of registry.list()) key += registry.isEnabled(a.id, ctx) ? '1' : '0';
      return key;
    },
    [registry, version],
  );
  return useStore(store, select);
}

/** Re-renders when actions or key bindings change. */
export function useRegistryVersion(): number {
  const { registry } = useServices();
  return useSyncExternalStore(registry.subscribe, registry.getVersion, registry.getVersion);
}

/** Runs an action by id; failures become toasts. */
export async function runAction(services: ShellServices, id: string, args?: unknown): Promise<RunOutcome> {
  const action = services.registry.get(id);
  try {
    return await services.registry.run(id, getActionCtx(services), args);
  } catch (err) {
    reportFailure(services.toasts, err, action?.label ?? id);
    return 'ran';
  }
}

export function useRunAction(): (id: string, args?: unknown) => void {
  const services = useServices();
  return useCallback(
    (id, args) => {
      void runAction(services, id, args);
    },
    [services],
  );
}

/** True while a modal dialog (palette, project dialogs, connection sheet) owns the keyboard. */
function modalOpen(): boolean {
  return document.querySelector('[aria-modal="true"]') !== null;
}

/**
 * Installs the global shortcut resolver on `window`. Widgets and panels that
 * handle a key call `preventDefault()` first (focused widget > panel > mode >
 * global precedence); while a modal is open only safety actions fire (Blackout
 * and Panic are always reachable, 07 §6.1).
 */
export function useGlobalShortcuts(services: ShellServices): void {
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.defaultPrevented || e.isComposing || e.repeat) return;
      const chord = chordFromEvent(e, services.platform);
      if (chord === null) return;
      const ctx = getActionCtx(services);
      const action: UiAction | null = services.registry.resolveKey(chord, ctx);
      if (action === null) return;
      if (isTextEditingTarget(e.target) && action.inTextInput !== true) return;
      if (isKeyOwnedByTarget(e.target, chord)) return;
      if (modalOpen() && action.group !== 'safety' && action.id !== 'palette.open') return;
      e.preventDefault();
      e.stopPropagation();
      void runAction(services, action.id);
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
    };
  }, [services]);
}
