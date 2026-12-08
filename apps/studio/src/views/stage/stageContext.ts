/**
 * Per-window stage state shared by the Stage view and the inspectors the
 * shell renders outside it: the stage UI store, the live viewport bus (host,
 * emitter table, preview status) and the read model of `/stage`.
 *
 * Owner: stage agent.
 */

import { useMemo, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';

import { parseColor, tokens } from '@/design';
import { readStage, type StageDoc, type StageRead } from '@/model';
import { type ShellServices, useServices } from '@/shell';
import {
  type CameraState,
  type MainToViewport,
  type PixelGeometry,
  type ViewportHost,
  type ViewportTheme,
} from '@/viewport';

import { createStageStore, type StageUi, type StageUiStore } from './stageStore';

const stores = new WeakMap<ShellServices, StageUiStore>();

const BOOKMARKS_KEY = 'stage.bookmarks';

function parseBookmarks(raw: unknown): StageUi['bookmarks'] | undefined {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return undefined;
  const out: Partial<Record<1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9, CameraState>> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    const slot = Number(k);
    if (!Number.isInteger(slot) || slot < 1 || slot > 9 || typeof v !== 'object' || v === null) continue;
    const c = v as Partial<CameraState>;
    const vec = (x: unknown): x is readonly [number, number, number] =>
      Array.isArray(x) && x.length === 3 && x.every((n) => typeof n === 'number' && Number.isFinite(n));
    if (!vec(c.eye) || !vec(c.target) || !vec(c.up) || typeof c.fovDeg !== 'number') continue;
    if (c.kind !== 'perspective' && c.kind !== 'front' && c.kind !== 'top' && c.kind !== 'side') continue;
    out[slot as 1] = {
      kind: c.kind,
      eye: c.eye,
      target: c.target,
      up: c.up,
      fovDeg: c.fovDeg,
      orthoHalfHeightM: typeof c.orthoHalfHeightM === 'number' ? c.orthoHalfHeightM : 3,
    };
  }
  return out;
}

/** The stage UI store of this window (created on first use; bookmarks persist in prefs). */
export function stageStoreFor(services: ShellServices): StageUiStore {
  let s = stores.get(services);
  if (s === undefined) {
    const store = createStageStore({ bookmarks: services.prefs.get(BOOKMARKS_KEY, parseBookmarks, {}) });
    store.subscribe((next, prev) => {
      if (next.bookmarks !== prev.bookmarks) services.prefs.set(BOOKMARKS_KEY, next.bookmarks);
    });
    stores.set(services, store);
    s = store;
  }
  return s;
}

export function useStageStoreApi(): StageUiStore {
  return stageStoreFor(useServices());
}

export function useStageUi<T>(selector: (s: StageUi) => T): T {
  return useStore(useStageStoreApi(), selector);
}

/** The validated stage of the document view (predictions applied). */
export function useStageRead(): StageRead {
  const { store } = useServices();
  const raw = useStore(store, (s) => s.doc.view['stage']);
  return useMemo(() => readStage(raw), [raw]);
}

export function useStageDoc(): StageDoc {
  return useStageRead().doc;
}

// ------------------------------------------------------------------ viewport bus

export interface EmitterRange {
  readonly first: number;
  readonly len: number;
}

export interface ViewportBusState {
  readonly host: ViewportHost | null;
  /** LXPG emitter index → pixel range (from the loaded geometry). */
  readonly ranges: readonly EmitterRange[];
  /** Prop id → emitter index. */
  readonly emitterOfProp: ReadonlyMap<string, number>;
  readonly camera: CameraState | null;
  /** The loaded pixel geometry (positions in wire order; wiring overlay, canvas view). */
  readonly geometry: PixelGeometry | null;
}

export class ViewportBus {
  private state: ViewportBusState = { host: null, ranges: [], emitterOfProp: new Map(), camera: null, geometry: null };
  private readonly listeners = new Set<() => void>();

  readonly get = (): ViewportBusState => this.state;

  readonly subscribe = (l: () => void): (() => void) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };

  readonly update = (patch: Partial<ViewportBusState>): void => {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) l();
  };

  readonly send = (msg: MainToViewport, transfer?: Transferable[]): void => {
    this.state.host?.send(msg, transfer);
  };

  /** `[first, end)` pixel ranges of the given props (merged in emitter order). */
  readonly rangesOf = (props: readonly string[]): Uint32Array => {
    const out: number[] = [];
    const idx = props
      .map((p) => this.state.emitterOfProp.get(p))
      .filter((e): e is number => e !== undefined)
      .sort((a, b) => a - b);
    for (const e of idx) {
      const r = this.state.ranges[e];
      if (r === undefined || r.len === 0) continue;
      const last = out.length - 1;
      if (last > 0 && out[last] === r.first) out[last] = r.first + r.len;
      else out.push(r.first, r.first + r.len);
    }
    return Uint32Array.from(out);
  };
}

const buses = new WeakMap<ShellServices, ViewportBus>();

export function viewportBusFor(services: ShellServices): ViewportBus {
  let b = buses.get(services);
  if (b === undefined) {
    b = new ViewportBus();
    buses.set(services, b);
  }
  return b;
}

export function useViewportBus(): ViewportBus {
  return viewportBusFor(useServices());
}

export function useViewportBusState(): ViewportBusState {
  const bus = useViewportBus();
  return useSyncExternalStore(bus.subscribe, bus.get, bus.get);
}

// ------------------------------------------------------------------ theme

function rgb(css: string): readonly [number, number, number] {
  const c = parseColor(css).rgb;
  return [c[0], c[1], c[2]];
}

function rgba(css: string): readonly [number, number, number, number] {
  const c = parseColor(css);
  return [c.rgb[0], c.rgb[1], c.rgb[2], c.alpha];
}

/** Viewport colours from the design tokens (workers never import `@/design`). */
export function viewportTheme(): ViewportTheme {
  const c = tokens.color;
  return {
    background: rgb(c.base[1]),
    gridMinor: rgba(c.border.faint),
    gridMajor: rgba(c.border.normal),
    selection: rgb(c.accent.ui),
    hover: rgb(c.text.primary),
    unlitBulb: rgb(c.led.off),
    wireIn: rgb(c.state.ok),
    wireEnd: rgb(c.state.error),
    offline: rgb(c.text.muted),
    degraded: rgb(c.state.warn),
  };
}
