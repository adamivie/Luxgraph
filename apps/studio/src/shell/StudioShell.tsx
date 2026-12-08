/**
 * Workspace frame (07 §6.1): top bar, condition banners, docking areas around
 * the mode's main view, status bar; plus the command palette, dialogs,
 * context menus and toasts. Modes are routes (`/stage`, `/perform`, …); the
 * store's `ui.mode` follows the route.
 */

import { useEffect } from 'react';
import { useStore } from 'zustand';

import { grain, ToastRegion, vignette, visuallyHidden } from '@/design';
import { useNavigate, usePathname } from '@/router';
import { type WorkspaceMode } from '@/state';

import { BannerStack } from './chrome/BannerStack';
import { StatusBar } from './chrome/StatusBar';
import { TopBar } from './chrome/TopBar';
import { createBuiltinActions } from './commands/builtins';
import { useGlobalShortcuts } from './commands/useActions';
import { ConnectionPanel, ConnectionScreen } from './connection/ConnectionPanel';
import { useShellContributions } from './contributions';
import { Dialog } from './dialogs/Dialog';
import { ShellDialogs } from './dialogs/ProjectDialogs';
import { errorMessage } from './engine/requests';
import { useDocSummary } from './engine/useDoc';
import { DockLayout } from './layout/DockLayout';
import { defaultLayout, sanitizeLayout } from './layout/layoutModel';
import { ContextMenuProvider } from './menus/Menu';
import { MODES, modeFromPath } from './modes/modes';
import { OutputMode } from './modes/OutputMode';
import { PerformMode } from './modes/PerformMode';
import { ArrangeMode, ContentMode, ShowMode, StageMode } from './modes/PlaceholderModes';
import { CommandPalette } from './palette/CommandPalette';
import { parseKeyOverrides, parseString, PREF_KEYS } from './prefs/prefs';
import { type ShellServices, useEngine, useServices, useShellUi } from './services';
import * as css from './shell.css';

function ModeView({ mode }: { mode: WorkspaceMode }) {
  const Contributed = useShellContributions().modes[mode];
  if (Contributed !== undefined) return <Contributed />;
  switch (mode) {
    case 'stage':
      return <StageMode />;
    case 'content':
      return <ContentMode />;
    case 'perform':
      return <PerformMode />;
    case 'arrange':
      return <ArrangeMode />;
    case 'output':
      return <OutputMode />;
    case 'show':
      return <ShowMode />;
  }
}

/** Registers the built-in actions and the user's key overrides for this window. */
function useBuiltins(services: ShellServices): void {
  const navigate = useNavigate();
  useEffect(() => {
    const { registry, prefs } = services;
    const offs = createBuiltinActions({ services, navigate }).map((a) => registry.register(a));
    const applyOverrides = (): void => {
      registry.setKeyOverrides(prefs.get(PREF_KEYS.keyOverrides, parseKeyOverrides, new Map<string, string[]>()));
    };
    applyOverrides();
    const offPrefs = prefs.subscribe((key) => {
      if (key === PREF_KEYS.keyOverrides) applyOverrides();
    });
    return () => {
      offPrefs();
      for (const off of offs) off();
    };
  }, [services, navigate]);
}

/** Store mode and session mode follow the route; the last mode is remembered. */
function useModeSync(services: ShellServices, mode: WorkspaceMode | null): void {
  const { connection } = useEngine();
  useEffect(() => {
    if (mode === null) return;
    services.store.getState().setMode(mode);
    services.prefs.set(PREF_KEYS.lastMode, mode);
  }, [services, mode]);
  const live = useStore(services.store, (s) => s.conn.state.kind === 'live');
  useEffect(() => {
    if (mode === null || connection === null || !live) return;
    const wanted = mode === 'show' ? 'show' : 'edit';
    if (connection.sync.mode() !== wanted) connection.sync.setMode(wanted).catch(() => undefined);
  }, [connection, live, mode]);
}

/** The dock layout is persisted per project (07 §4.9). */
function useLayoutPersistence(services: ShellServices): void {
  const summary = useDocSummary();
  const project = useStore(services.store, (s) => s.status.engine?.project ?? null);
  const key = PREF_KEYS.layout(project ?? summary.projectName ?? 'default');
  useEffect(() => {
    const { prefs, ui } = services;
    ui.getState().setLayout(prefs.has(key) ? prefs.get(key, sanitizeLayout, defaultLayout()) : defaultLayout());
    return ui.subscribe((s, prev) => {
      if (s.layout !== prev.layout) prefs.set(key, s.layout);
    });
  }, [services, key]);
}

/** Rejected edits become toasts (07 §21.1); the inline list lives in Diagnostics. */
function useEditErrorToasts(services: ShellServices): void {
  useEffect(() => {
    let seen = new Set(services.store.getState().doc.errors.map((e) => e.seq));
    return services.store.subscribe((s, prev) => {
      if (s.doc.errors === prev.doc.errors) return;
      for (const e of s.doc.errors) {
        if (seen.has(e.seq)) continue;
        services.toasts.push({
          severity: 'error',
          message: errorMessage(e.error, e.label),
          key: `edit:${e.error.kind}`,
        });
      }
      seen = new Set(s.doc.errors.map((e) => e.seq));
    });
  }, [services]);
}

/** Polite announcement of the mode and connection (07 §22.1); changes are read out by the live region. */
function useAnnouncement(mode: WorkspaceMode | null): string {
  const services = useServices();
  const conn = useStore(services.store, (s) => s.conn.state.kind);
  const connText =
    conn === 'live' ? ' Connected to the engine.' : conn === 'reconnecting' ? ' Connection lost, reconnecting.' : '';
  return mode === null ? connText.trim() : `${MODES[mode].label} mode.${connText}`;
}

export function StudioShell() {
  const services = useServices();
  const pathname = usePathname();
  const navigate = useNavigate();
  const mode = modeFromPath(pathname);
  const { everLive } = useEngine();
  const connectionOpen = useShellUi((s) => s.connectionOpen);
  const setConnectionOpen = useShellUi((s) => s.setConnectionOpen);

  useBuiltins(services);
  useGlobalShortcuts(services);
  useModeSync(services, mode);
  useLayoutPersistence(services);
  useEditErrorToasts(services);
  const announcement = useAnnouncement(mode);

  // `/` (or any non-mode path served by the shell) opens the last used mode.
  useEffect(() => {
    if (mode !== null) return;
    const last = services.prefs.get(PREF_KEYS.lastMode, parseString, 'stage');
    const target = modeFromPath(`/${last}`) ?? 'stage';
    navigate(MODES[target].path, { replace: true });
  }, [mode, navigate, services]);

  const shown: WorkspaceMode = mode ?? services.store.getState().ui.mode;

  return (
    <ContextMenuProvider>
      <div className={css.root}>
        <div className={css.backdrop} aria-hidden="true" />
        <div className={`${vignette} ${css.backdropLayer}`} aria-hidden="true" />
        <div className={`${grain} ${css.backdropLayer}`} aria-hidden="true" />
        <TopBar mode={shown} />
        <BannerStack />
        <div className={css.workspace}>
          <DockLayout mode={shown}>
            {/* The main landmark holds the mode tabpanel (a landmark may not take role=tabpanel). */}
            <main className={css.modeView}>
              <div
                id="workspace-main"
                role="tabpanel"
                aria-labelledby={`mode-tab-${shown}`}
                className={css.modeView}
                tabIndex={-1}
              >
                {everLive ? <ModeView mode={shown} /> : <ConnectionScreen />}
              </div>
            </main>
          </DockLayout>
        </div>
        <StatusBar />
      </div>
      <CommandPalette />
      <ShellDialogs />
      {connectionOpen && (
        <Dialog
          title="Engine connection"
          onClose={() => {
            setConnectionOpen(false);
          }}
        >
          <ConnectionPanel
            onConnected={() => {
              setConnectionOpen(false);
            }}
          />
        </Dialog>
      )}
      <div className={css.toasts}>
        <ToastRegion queue={services.toasts} />
      </div>
      <div className={visuallyHidden} aria-live="polite" role="status">
        {announcement}
      </div>
    </ContextMenuProvider>
  );
}
