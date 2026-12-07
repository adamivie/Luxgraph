/**
 * Panel layout model (07 §6.1, §4.9): per workspace mode, three dock areas
 * (left, right, bottom), each holding an ordered set of panels with one
 * active, a size in px and an open flag. Pure functions; the shell persists
 * the state in prefs (per user, keyed by project, never in the Document).
 *
 * Invariants (kept by every transition and by {@link sanitizeLayout}):
 * - each panel appears in at most one area of a mode;
 * - `active` is null or one of the area's panels;
 * - sizes are clamped to the area's limits.
 */

import { WORKSPACE_MODES, type WorkspaceMode } from '@/state';

export const AREA_IDS = ['left', 'right', 'bottom'] as const;
export type AreaId = (typeof AREA_IDS)[number];

export const PANEL_IDS = ['browser', 'inspector', 'history', 'diagnostics'] as const;
export type PanelId = (typeof PANEL_IDS)[number];

export interface AreaState {
  readonly panels: readonly PanelId[];
  readonly active: PanelId | null;
  /** Width (left/right) or height (bottom) in CSS px. */
  readonly size: number;
  readonly open: boolean;
}

export type ModeLayout = Readonly<Record<AreaId, AreaState>>;

export interface LayoutState {
  readonly version: 1;
  readonly modes: Readonly<Record<WorkspaceMode, ModeLayout>>;
}

export const AREA_LIMITS: Readonly<Record<AreaId, { readonly min: number; readonly max: number; readonly initial: number }>> =
  {
    left: { min: 180, max: 480, initial: 248 },
    right: { min: 220, max: 520, initial: 288 },
    bottom: { min: 120, max: 520, initial: 220 },
  };

export function isPanelId(v: unknown): v is PanelId {
  return typeof v === 'string' && (PANEL_IDS as readonly string[]).includes(v);
}

export function isAreaId(v: unknown): v is AreaId {
  return typeof v === 'string' && (AREA_IDS as readonly string[]).includes(v);
}

export function clampSize(area: AreaId, size: number): number {
  const { min, max, initial } = AREA_LIMITS[area];
  if (!Number.isFinite(size)) return initial;
  return Math.round(Math.min(max, Math.max(min, size)));
}

function area(panels: readonly PanelId[], open: boolean, id: AreaId): AreaState {
  return { panels, active: panels[0] ?? null, size: AREA_LIMITS[id].initial, open };
}

/** Default dock layout per mode (07 §6.2 "Default dock tabs", restricted to the panels that exist in M1). */
export function defaultModeLayout(mode: WorkspaceMode): ModeLayout {
  switch (mode) {
    case 'show':
      // Show mode has no docks (07 §19.2).
      return {
        left: area([], false, 'left'),
        right: area([], false, 'right'),
        bottom: area([], false, 'bottom'),
      };
    case 'perform':
      return {
        left: area(['browser'], true, 'left'),
        right: area(['inspector'], true, 'right'),
        bottom: area(['history', 'diagnostics'], false, 'bottom'),
      };
    case 'stage':
      return {
        left: area(['browser'], true, 'left'),
        right: area(['inspector'], true, 'right'),
        bottom: area(['diagnostics', 'history'], true, 'bottom'),
      };
    case 'content':
    case 'arrange':
    case 'output':
      return {
        left: area(['browser'], true, 'left'),
        right: area(['inspector'], true, 'right'),
        bottom: area(['history', 'diagnostics'], true, 'bottom'),
      };
  }
}

export function defaultLayout(): LayoutState {
  const modes = {} as Record<WorkspaceMode, ModeLayout>;
  for (const m of WORKSPACE_MODES) modes[m] = defaultModeLayout(m);
  return { version: 1, modes };
}

// ------------------------------------------------------------------ transitions

function withMode(s: LayoutState, mode: WorkspaceMode, next: ModeLayout): LayoutState {
  if (s.modes[mode] === next) return s;
  return { ...s, modes: { ...s.modes, [mode]: next } };
}

function withArea(s: LayoutState, mode: WorkspaceMode, id: AreaId, next: AreaState): LayoutState {
  const m = s.modes[mode];
  if (m[id] === next) return s;
  return withMode(s, mode, { ...m, [id]: next });
}

export function resizeArea(s: LayoutState, mode: WorkspaceMode, id: AreaId, size: number): LayoutState {
  const a = s.modes[mode][id];
  const clamped = clampSize(id, size);
  return clamped === a.size ? s : withArea(s, mode, id, { ...a, size: clamped });
}

export function setAreaOpen(s: LayoutState, mode: WorkspaceMode, id: AreaId, open: boolean): LayoutState {
  const a = s.modes[mode][id];
  if (a.open === open || (open && a.panels.length === 0)) return s;
  return withArea(s, mode, id, { ...a, open });
}

export function toggleArea(s: LayoutState, mode: WorkspaceMode, id: AreaId): LayoutState {
  return setAreaOpen(s, mode, id, !s.modes[mode][id].open);
}

/** Where a panel lives in a mode, if anywhere. */
export function findPanel(m: ModeLayout, panel: PanelId): AreaId | null {
  return AREA_IDS.find((id) => m[id].panels.includes(panel)) ?? null;
}

/** Makes `panel` the active tab of its area and opens the area. */
export function activatePanel(s: LayoutState, mode: WorkspaceMode, panel: PanelId): LayoutState {
  const m = s.modes[mode];
  const id = findPanel(m, panel);
  if (id === null) return s;
  const a = m[id];
  if (a.active === panel && a.open) return s;
  return withArea(s, mode, id, { ...a, active: panel, open: true });
}

/**
 * Shows `panel` in this mode: activates it where it is docked, or docks it in
 * its preferred area when the mode does not have it yet.
 */
export function showPanel(s: LayoutState, mode: WorkspaceMode, panel: PanelId, preferred: AreaId): LayoutState {
  if (mode === 'show') return s;
  if (findPanel(s.modes[mode], panel) !== null) return activatePanel(s, mode, panel);
  return movePanel(s, mode, panel, preferred);
}

/** Docks `panel` into `to` (removing it from its current area), active and open. */
export function movePanel(s: LayoutState, mode: WorkspaceMode, panel: PanelId, to: AreaId): LayoutState {
  const m = s.modes[mode];
  const from = findPanel(m, panel);
  if (from === to) return activatePanel(s, mode, panel);
  const next: Record<AreaId, AreaState> = { ...m };
  if (from !== null) {
    const src = m[from];
    const panels = src.panels.filter((p) => p !== panel);
    next[from] = {
      ...src,
      panels,
      active: src.active === panel ? (panels[0] ?? null) : src.active,
      open: panels.length > 0 && src.open,
    };
  }
  const dst = m[to];
  next[to] = { ...dst, panels: [...dst.panels, panel], active: panel, open: true };
  return withMode(s, mode, next);
}

/**
 * Focus view (07 §6.1 Ctrl+`): when any side panel is open, close both side
 * areas; otherwise open those that have panels.
 */
export function toggleSidePanels(s: LayoutState, mode: WorkspaceMode): LayoutState {
  const m = s.modes[mode];
  const anyOpen = m.left.open || m.right.open;
  let next = setAreaOpen(s, mode, 'left', !anyOpen);
  next = setAreaOpen(next, mode, 'right', !anyOpen);
  return next;
}

export function resetModeLayout(s: LayoutState, mode: WorkspaceMode): LayoutState {
  return withMode(s, mode, defaultModeLayout(mode));
}

// ------------------------------------------------------------------ persistence

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function sanitizeMode(raw: unknown, mode: WorkspaceMode): ModeLayout {
  const fallback = defaultModeLayout(mode);
  if (!isRecord(raw)) return fallback;
  const seen = new Set<PanelId>();
  const out = {} as Record<AreaId, AreaState>;
  for (const id of AREA_IDS) {
    const a = raw[id];
    if (!isRecord(a)) {
      out[id] = { ...fallback[id], panels: [] , active: null, open: false };
      continue;
    }
    const panels = (Array.isArray(a['panels']) ? a['panels'] : []).filter((p): p is PanelId => {
      if (!isPanelId(p) || seen.has(p)) return false;
      seen.add(p);
      return true;
    });
    const active = isPanelId(a['active']) && panels.includes(a['active']) ? a['active'] : (panels[0] ?? null);
    const size = typeof a['size'] === 'number' ? clampSize(id, a['size']) : AREA_LIMITS[id].initial;
    const open = a['open'] === true && panels.length > 0;
    out[id] = { panels, active, size, open };
  }
  // A mode whose stored layout lost every panel (e.g. an older version) gets its defaults back.
  if (mode !== 'show' && seen.size === 0) return fallback;
  return out;
}

/** Validates persisted (untrusted) JSON into a layout; unknown or broken parts fall back to defaults. */
export function sanitizeLayout(raw: unknown): LayoutState {
  if (!isRecord(raw) || raw['version'] !== 1 || !isRecord(raw['modes'])) return defaultLayout();
  const modesRaw = raw['modes'];
  const modes = {} as Record<WorkspaceMode, ModeLayout>;
  for (const m of WORKSPACE_MODES) modes[m] = sanitizeMode(modesRaw[m], m);
  return { version: 1, modes };
}
