/**
 * The shell's built-in actions (07 §6.4) with their default keys (07 §22.2).
 * Mode-specific editors register their own actions when they mount.
 */

import { getFxMode, getMotionSetting, setFxMode, setMotionSetting } from '@/design';
import { WORKSPACE_MODES } from '@/state';

import { hostRequest, reported } from '../engine/calls';
import { saveProject } from '../engine/projects';
import { engine } from '../engine/requests';
import { downloadSnapshot, snapshotReadiness } from '../engine/snapshot';
import { showLockNotices } from '../engine/showLockNotices';
import { showLockOf } from '../engine/useShowLockState';
import {
  AREA_IDS,
  showPanel,
  toggleArea,
  toggleSidePanels,
  resetModeLayout,
  type PanelId,
  type AreaId,
} from '../layout/layoutModel';
import { MODES } from '../modes/modes';
import { PREF_KEYS } from '../prefs/prefs';
import { type ShellServices } from '../services';
import { type ActionCtx, type UiAction } from './registry';

export interface BuiltinDeps {
  readonly services: ShellServices;
  readonly navigate: (path: string) => void;
}

const PANEL_LABELS: Readonly<Record<PanelId, string>> = {
  browser: 'Browser',
  inspector: 'Inspector',
  history: 'History',
  diagnostics: 'Diagnostics',
};

const PANEL_HOME: Readonly<Record<PanelId, AreaId>> = {
  browser: 'left',
  inspector: 'right',
  history: 'bottom',
  diagnostics: 'bottom',
};

const AREA_LABELS: Readonly<Record<AreaId, string>> = { left: 'left', right: 'right', bottom: 'bottom' };

const connected = (ctx: ActionCtx): boolean => ctx.connected;

export function createBuiltinActions({ services, navigate }: BuiltinDeps): UiAction[] {
  const { host, ui, toasts, store, prefs } = services;
  const req = hostRequest(host);
  const call = <T>(label: string, fn: () => Promise<T>): Promise<T | undefined> => reported(toasts, label, fn);
  const engineStatus = () => store.getState().status.engine;

  const modeActions: UiAction[] = WORKSPACE_MODES.map((m) => ({
    id: `mode.${m}`,
    label: `Go to ${MODES[m].label} mode`,
    group: 'view',
    keywords: [MODES[m].label, 'mode', 'workspace'],
    defaultKeys: MODES[m].keys,
    inTextInput: true,
    when: (ctx) => ctx.mode !== m,
    run: () => {
      // Locked out by the show lock: say why inline instead of switching (07 §14.4).
      if (m !== 'show' && showLockOf(store.getState()).lockedOut) {
        showLockNotices(toasts).getState().block(m);
        return;
      }
      navigate(MODES[m].path);
    },
  }));

  const panelActions: UiAction[] = (Object.keys(PANEL_LABELS) as PanelId[]).map((p) => ({
    id: `view.panel.${p}`,
    label: `Show ${PANEL_LABELS[p]} panel`,
    group: 'view',
    keywords: ['panel', 'dock', PANEL_LABELS[p]],
    when: (ctx) => ctx.mode !== 'show',
    run: (ctx) => {
      ui.getState().updateLayout((s) => showPanel(s, ctx.mode, p, PANEL_HOME[p]));
    },
  }));

  const areaActions: UiAction[] = AREA_IDS.map((a) => ({
    id: `view.area.${a}`,
    label: `Toggle ${AREA_LABELS[a]} dock`,
    group: 'view',
    keywords: ['panel', 'dock', 'collapse', 'expand'],
    when: (ctx) => ctx.mode !== 'show',
    run: (ctx) => {
      ui.getState().updateLayout((s) => toggleArea(s, ctx.mode, a));
    },
  }));

  return [
    {
      id: 'palette.open',
      label: 'Search commands, tracks and parameters',
      group: 'help',
      defaultKeys: ['Mod+K'],
      inTextInput: true,
      hidden: true,
      run: () => {
        ui.getState().openPalette();
      },
    },
    ...modeActions,

    // ---------------------------------------------------------------- edit
    {
      id: 'edit.undo',
      label: 'Undo',
      group: 'edit',
      defaultKeys: ['Mod+Z'],
      permission: 'doc.edit',
      when: (ctx) => ctx.connected && ctx.canUndo,
      run: async () => {
        await call('Undo', () => engine.undo(req));
      },
    },
    {
      id: 'edit.redo',
      label: 'Redo',
      group: 'edit',
      defaultKeys: ['Mod+Shift+Z', 'Mod+Y'],
      permission: 'doc.edit',
      when: (ctx) => ctx.connected && ctx.canRedo,
      run: async () => {
        await call('Redo', () => engine.redo(req));
      },
    },

    // ---------------------------------------------------------------- file
    {
      id: 'file.new',
      label: 'New project…',
      group: 'file',
      permission: 'project.open',
      when: connected,
      run: () => {
        ui.getState().openDialog('project.new');
      },
    },
    {
      id: 'file.open',
      label: 'Open project…',
      group: 'file',
      defaultKeys: ['Mod+O'],
      inTextInput: true,
      permission: 'project.open',
      when: connected,
      run: () => {
        ui.getState().openDialog('project.open');
      },
    },
    {
      id: 'file.save',
      label: 'Save project',
      group: 'file',
      defaultKeys: ['Mod+S'],
      inTextInput: true,
      permission: 'project.save',
      when: connected,
      run: async () => {
        await saveProject(services);
      },
    },
    {
      id: 'help.downloadSnapshot',
      label: 'Download document snapshot',
      group: 'help',
      keywords: ['support', 'diagnostics', 'json', 'export', 'mirror'],
      when: () => snapshotReadiness(store.getState()).ok,
      run: () => {
        const r = downloadSnapshot(store.getState());
        if ('reason' in r)
          toasts.push({ severity: 'warn', message: `Download document snapshot: ${r.reason}`, key: 'snapshot' });
        else toasts.push({ severity: 'info', message: `Saved ${r.file}.`, key: 'snapshot' });
      },
    },
    {
      id: 'file.saveAs',
      label: 'Save project as…',
      group: 'file',
      defaultKeys: ['Mod+Shift+S'],
      inTextInput: true,
      permission: 'project.save',
      when: connected,
      run: () => {
        ui.getState().openDialog('project.saveAs');
      },
    },
    {
      id: 'file.recover',
      label: 'Recover from autosave…',
      group: 'file',
      keywords: ['autosave', 'crash', 'restore'],
      permission: 'project.open',
      when: connected,
      run: () => {
        ui.getState().openDialog('project.recover');
      },
    },

    // ---------------------------------------------------------------- transport
    {
      id: 'transport.toggle',
      label: 'Play / stop transport',
      group: 'session',
      keywords: ['play', 'stop', 'transport'],
      defaultKeys: ['Space'],
      permission: 'live.transport',
      when: connected,
      run: async () => {
        const playing = host.connection?.sync.bus.transport.playing ?? false;
        await call(playing ? 'Stop' : 'Play', () => (playing ? engine.transportStop(req) : engine.transportPlay(req)));
      },
    },
    {
      id: 'transport.tap',
      label: 'Tap tempo',
      group: 'session',
      keywords: ['bpm', 'tempo'],
      defaultKeys: ['T'],
      scope: ['perform', 'arrange'],
      permission: 'live.transport',
      when: connected,
      run: async () => {
        await call('Tap tempo', () => engine.transportTap(req));
      },
    },

    // ---------------------------------------------------------------- safety (always reachable)
    {
      id: 'output.blackout',
      label: 'Toggle blackout',
      group: 'safety',
      keywords: ['blackout', 'black', 'dark'],
      defaultKeys: ['Mod+Shift+B'],
      inTextInput: true,
      permission: 'output.blackout',
      when: connected,
      run: async () => {
        const on = !(engineStatus()?.blackout ?? false);
        await call(on ? 'Blackout' : 'Release blackout', () => engine.blackout(req, on));
      },
    },
    {
      id: 'output.panic',
      label: 'Panic: stop all output',
      group: 'safety',
      keywords: ['panic', 'emergency', 'stop'],
      defaultKeys: ['Mod+Shift+Escape'],
      inTextInput: true,
      permission: 'live.output',
      when: connected,
      run: async () => {
        await call('Panic', () => engine.panic(req));
      },
    },
    {
      id: 'output.arm',
      label: 'Arm / disarm outputs',
      group: 'safety',
      keywords: ['arm', 'disarm', 'outputs'],
      defaultKeys: ['Mod+Shift+A'],
      inTextInput: true,
      permission: 'live.output',
      danger: 'confirm',
      when: connected,
      run: async () => {
        const armed = engineStatus()?.armed ?? false;
        await call(armed ? 'Disarm outputs' : 'Arm outputs', () => (armed ? engine.disarm(req) : engine.arm(req)));
      },
    },

    // ---------------------------------------------------------------- view
    {
      id: 'view.toggleSidePanels',
      label: 'Toggle side panels (focus view)',
      group: 'view',
      keywords: ['focus', 'panels', 'hide'],
      defaultKeys: ['Mod+`'],
      inTextInput: true,
      when: (ctx) => ctx.mode !== 'show',
      run: (ctx) => {
        ui.getState().updateLayout((s) => toggleSidePanels(s, ctx.mode));
      },
    },
    ...panelActions,
    ...areaActions,
    {
      id: 'view.resetLayout',
      label: 'Reset panel layout of this mode',
      group: 'view',
      keywords: ['layout', 'panels', 'default'],
      when: (ctx) => ctx.mode !== 'show',
      run: (ctx) => {
        ui.getState().updateLayout((s) => resetModeLayout(s, ctx.mode));
      },
    },
    {
      id: 'view.lowFx',
      label: 'Toggle low-FX mode (solid panels, no blur)',
      group: 'view',
      keywords: ['performance', 'blur', 'glass', 'fx'],
      run: () => {
        const next = getFxMode() === 'low' ? 'normal' : 'low';
        setFxMode(next);
        prefs.set(PREF_KEYS.fxMode, next);
      },
    },
    {
      id: 'view.reducedMotion',
      label: 'Toggle reduced motion',
      group: 'view',
      keywords: ['animation', 'motion', 'accessibility'],
      run: () => {
        setMotionSetting(getMotionSetting() === 'reduced' ? 'system' : 'reduced');
      },
    },

    // ---------------------------------------------------------------- engine
    {
      id: 'engine.connection',
      label: 'Engine connection…',
      group: 'file',
      keywords: ['connect', 'engine', 'server', 'pair', 'token'],
      run: () => {
        ui.getState().setConnectionOpen(true);
      },
    },
    {
      id: 'engine.retry',
      label: 'Reconnect to the engine now',
      group: 'file',
      keywords: ['reconnect', 'retry'],
      when: () => host.connection?.client.state.kind === 'reconnecting',
      run: () => {
        host.connection?.client.retryNow();
      },
    },

    // ---------------------------------------------------------------- help
    {
      id: 'help.shortcuts',
      label: 'Keyboard shortcuts',
      group: 'help',
      keywords: ['keys', 'shortcuts', 'help'],
      defaultKeys: ['?', 'F1'],
      run: () => {
        ui.getState().openDialog('shortcuts');
      },
    },
  ];
}
