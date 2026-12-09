/**
 * Shell services: the objects the workspace views share (store, engine host,
 * command registry, prefs, toasts) plus the shell's local UI store (palette,
 * dialogs, selection, panel layout — 07 §4.3 `ui`, local only, never sent to
 * the engine). Created once per window by the app (or a test) and provided
 * through React context.
 */

import { createContext, type ReactNode, useContext, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';
import { createStore, type StoreApi } from 'zustand/vanilla';

import { createToastQueue, type ToastQueue } from '@/design';
import { type EngineSync, studioStore, type StudioStore, type WorkspaceMode } from '@/state';

import { CommandRegistry } from './commands/registry';
import { detectPlatform, type Platform } from './commands/keys';
import { type DesktopHost } from './desktop/desktopHost';
import { type ConnectionFactory, EngineHost, type EngineSnapshot } from './engine/EngineHost';
import { defaultLayout, type LayoutState } from './layout/layoutModel';
import { memoryPrefsBackend, Prefs } from './prefs/prefs';

/**
 * What the inspector shows (07 §6.3, the subset with M1 views). Kinds without
 * a built-in inspector are rendered by an inspector the mode views contribute
 * (`ShellContributions.inspectors`, docs/dev/M1c-frontend.md §2.3).
 */
export type SelRef =
  | { readonly k: 'track'; readonly id: string }
  | { readonly k: 'controller'; readonly id: string }
  | { readonly k: 'graph'; readonly id: string }
  /** A node of a graph (`graph` = the document graph; inline subgraph nodes carry the root graph). */
  | { readonly k: 'node'; readonly id: string; readonly graph: string }
  | { readonly k: 'prop'; readonly id: string }
  | { readonly k: 'group'; readonly id: string }
  | { readonly k: 'assembly'; readonly id: string }
  | { readonly k: 'subprop'; readonly id: string }
  | { readonly k: 'canvas'; readonly id: string }
  | { readonly k: 'scenery'; readonly id: string }
  | { readonly k: 'view'; readonly id: string }
  | { readonly k: 'selection'; readonly id: string }
  | { readonly k: 'bus'; readonly id: string }
  /** A physical port (`Port.index`, the number shown on the strip; 07 §11.3). */
  | { readonly k: 'port'; readonly id: string; readonly port: number };

export type SelKind = SelRef['k'];

export type DialogKind = 'project.new' | 'project.open' | 'project.saveAs' | 'project.recover' | 'shortcuts';

export interface ShellUiState {
  readonly paletteOpen: boolean;
  /** Text the palette opens with (e.g. a provider prefix). */
  readonly paletteSeed: string;
  readonly dialog: DialogKind | null;
  /** The connection screen was opened explicitly (it also shows by itself before the first connect). */
  readonly connectionOpen: boolean;
  readonly selection: SelRef | null;
  readonly layout: LayoutState;
  /**
   * A panel a mode should open when it shows (`output:power`: the top bar's power chip opens
   * Output mode's power panel); the mode takes it and clears it.
   */
  readonly panelRequest: string | null;
}

export interface ShellUiActions {
  readonly openPalette: (seed?: string) => void;
  readonly closePalette: () => void;
  readonly openDialog: (d: DialogKind) => void;
  readonly closeDialog: () => void;
  readonly setConnectionOpen: (open: boolean) => void;
  readonly select: (sel: SelRef | null) => void;
  readonly updateLayout: (fn: (s: LayoutState) => LayoutState) => void;
  readonly setLayout: (layout: LayoutState) => void;
  readonly requestPanel: (panel: string | null) => void;
}

export type ShellUi = ShellUiState & ShellUiActions;
export type ShellUiStore = StoreApi<ShellUi>;

export function createShellUiStore(initial: Partial<ShellUiState> = {}): ShellUiStore {
  return createStore<ShellUi>()((set) => ({
    paletteOpen: false,
    paletteSeed: '',
    dialog: null,
    connectionOpen: false,
    selection: null,
    layout: defaultLayout(),
    panelRequest: null,
    ...initial,
    openPalette: (seed = '') => {
      set({ paletteOpen: true, paletteSeed: seed });
    },
    closePalette: () => {
      set({ paletteOpen: false, paletteSeed: '' });
    },
    openDialog: (dialog) => {
      set({ dialog, paletteOpen: false });
    },
    closeDialog: () => {
      set({ dialog: null });
    },
    setConnectionOpen: (connectionOpen) => {
      set({ connectionOpen });
    },
    select: (selection) => {
      set({ selection });
    },
    updateLayout: (fn) => {
      set((s) => {
        const layout = fn(s.layout);
        return layout === s.layout ? s : { layout };
      });
    },
    setLayout: (layout) => {
      set({ layout });
    },
    requestPanel: (panelRequest) => {
      set({ panelRequest });
    },
  }));
}

export interface ShellServices {
  readonly store: StudioStore;
  readonly host: EngineHost;
  readonly registry: CommandRegistry;
  readonly prefs: Prefs;
  readonly toasts: ToastQueue;
  readonly ui: ShellUiStore;
  readonly platform: Platform;
  /** Same-origin engine probe result (web build served by the engine, 07 §2.3). */
  readonly defaultEngineUrl: string;
  /** The Tauri desktop shell (07 §2.2), or null in the web build. */
  readonly desktop: DesktopHost | null;
}

export interface ShellServicesOptions {
  readonly connectionFactory: ConnectionFactory;
  readonly store?: StudioStore;
  readonly prefs?: Prefs;
  readonly toasts?: ToastQueue;
  readonly platform?: Platform;
  readonly defaultEngineUrl?: string;
  readonly desktop?: DesktopHost | null;
}

export function createShellServices(opts: ShellServicesOptions): ShellServices {
  return {
    store: opts.store ?? studioStore,
    host: new EngineHost(opts.connectionFactory),
    registry: new CommandRegistry(),
    prefs: opts.prefs ?? new Prefs(memoryPrefsBackend()),
    toasts: opts.toasts ?? createToastQueue(),
    ui: createShellUiStore(),
    platform: opts.platform ?? detectPlatform(),
    defaultEngineUrl: opts.defaultEngineUrl ?? 'ws://127.0.0.1:7700/ws',
    desktop: opts.desktop ?? null,
  };
}

const ServicesContext = createContext<ShellServices | null>(null);

export function ShellProvider({ services, children }: { services: ShellServices; children: ReactNode }) {
  return <ServicesContext value={services}>{children}</ServicesContext>;
}

export function useServices(): ShellServices {
  const s = useContext(ServicesContext);
  if (s === null) throw new Error('Shell views must be rendered inside <ShellProvider>.');
  return s;
}

/** Shell-local UI state selector. */
export function useShellUi<T>(selector: (s: ShellUi) => T): T {
  return useStore(useServices().ui, selector);
}

/** The engine host snapshot (connection, endpoint, everLive). */
export function useEngine(): EngineSnapshot {
  const { host } = useServices();
  return useSyncExternalStore(host.subscribe, host.getSnapshot, host.getSnapshot);
}

/** The sync layer of the current connection, if any. */
export function useSync(): EngineSync | null {
  return useEngine().connection?.sync ?? null;
}

/** The current mode as the store knows it (synced from the route by the shell). */
export function useMode(): WorkspaceMode {
  return useStore(useServices().store, (s) => s.ui.mode);
}
