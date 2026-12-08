/**
 * Shader editor layout (M1c-C1, B3 §6): while a shader node's inspector is
 * shown, the inspector opens at the remembered shader width (420 px by
 * default), or, when the user docked the editor, the inspector moves to the
 * bottom dock below the canvas (full width, resizable, 480 px tall by
 * default). Width, height and the dock choice are remembered;
 * the layout the user had for other nodes comes back when the shader node is
 * deselected.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import {
  AREA_LIMITS,
  findPanel,
  type LayoutState,
  movePanel,
  parseBool,
  resizeArea,
  type ShellServices,
  useServices,
} from '@/shell';

export const SHADER_WIDTH_PREF = 'graph.shader.inspectorWidth';
export const SHADER_DOCKED_PREF = 'graph.shader.docked';
export const SHADER_DEFAULT_WIDTH = 420;
export const SHADER_DOCK_HEIGHT_PREF = 'graph.shader.dockHeight';
/** Tall enough for the toolbar and ~15 lines of code above the fold. */
export const SHADER_DEFAULT_DOCK_HEIGHT = 480;

function parseWidth(raw: unknown): number | undefined {
  return typeof raw === 'number' && Number.isFinite(raw) ? raw : undefined;
}

type Area = 'left' | 'right' | 'bottom';

interface Before {
  readonly area: Area | null;
  readonly size: number | null;
  /** The bottom area's height before docking. */
  readonly bottom: number | null;
}

function modeOf(services: ShellServices) {
  return services.store.getState().ui.mode;
}

function layoutOf(services: ShellServices): LayoutState {
  return services.ui.getState().layout;
}

/** Puts the inspector where the shader editor wants it (pure; tests). */
export function shaderLayout(
  s: LayoutState,
  mode: Parameters<typeof resizeArea>[1],
  opts: { readonly docked: boolean; readonly width: number; readonly height: number; readonly home: Area },
): LayoutState {
  if (opts.docked) return resizeArea(movePanel(s, mode, 'inspector', 'bottom'), mode, 'bottom', opts.height);
  const placed = findPanel(s.modes[mode], 'inspector') === 'bottom' ? movePanel(s, mode, 'inspector', opts.home) : s;
  const area = findPanel(placed.modes[mode], 'inspector');
  return area === 'left' || area === 'right' ? resizeArea(placed, mode, area, opts.width) : placed;
}

/** The layout before the shader editor changed it (restored on leave). */
export function restoreLayout(s: LayoutState, mode: Parameters<typeof resizeArea>[1], before: Before): LayoutState {
  let next = s;
  const now = findPanel(next.modes[mode], 'inspector');
  if (before.area !== null && now !== before.area) next = movePanel(next, mode, 'inspector', before.area);
  if (before.size !== null && before.area !== null && before.area !== 'bottom')
    next = resizeArea(next, mode, before.area, before.size);
  if (before.bottom !== null) next = resizeArea(next, mode, 'bottom', before.bottom);
  return next;
}

/** Drives the layout while the shader editor is mounted; returns the dock state and its toggle. */
export function useShaderLayout(): { readonly docked: boolean; readonly setDocked: (docked: boolean) => void } {
  const services = useServices();
  const [docked, setDockedState] = useState(() => services.prefs.get(SHADER_DOCKED_PREF, parseBool, false));
  const before = useRef<Before | null>(null);
  const applying = useRef(false);

  const apply = useCallback(
    (dock: boolean): void => {
      const mode = modeOf(services);
      const width = Math.min(
        AREA_LIMITS.right.max,
        services.prefs.get(SHADER_WIDTH_PREF, parseWidth, SHADER_DEFAULT_WIDTH),
      );
      const height = Math.min(
        AREA_LIMITS.bottom.max,
        services.prefs.get(SHADER_DOCK_HEIGHT_PREF, parseWidth, SHADER_DEFAULT_DOCK_HEIGHT),
      );
      const home = before.current?.area === 'left' ? 'left' : 'right';
      applying.current = true;
      services.ui.getState().updateLayout((s) => shaderLayout(s, mode, { docked: dock, width, height, home }));
      applying.current = false;
    },
    [services],
  );

  useEffect(() => {
    const mode = modeOf(services);
    const m = layoutOf(services).modes[mode];
    const area = findPanel(m, 'inspector');
    before.current = { area, size: area === null ? null : m[area].size, bottom: m.bottom.size };
    apply(services.prefs.get(SHADER_DOCKED_PREF, parseBool, false));
    // The user's own resizes become the remembered shader width (side) or dock height (bottom).
    const unsub = services.ui.subscribe((s, prev) => {
      if (applying.current) return;
      const md = modeOf(services);
      const at = findPanel(s.layout.modes[md], 'inspector');
      if (at === null) return;
      const size = s.layout.modes[md][at].size;
      if (size === prev.layout.modes[md][at].size) return;
      services.prefs.set(at === 'bottom' ? SHADER_DOCK_HEIGHT_PREF : SHADER_WIDTH_PREF, size);
    });
    return () => {
      unsub();
      const b = before.current;
      if (b === null) return;
      services.ui.getState().updateLayout((s) => restoreLayout(s, modeOf(services), b));
    };
  }, [services, apply]);

  const setDocked = useCallback(
    (dock: boolean): void => {
      services.prefs.set(SHADER_DOCKED_PREF, dock);
      setDockedState(dock);
      apply(dock);
    },
    [services, apply],
  );
  return { docked, setDocked };
}
