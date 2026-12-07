/**
 * `@/shell` — the workspace shell (07 §6): top bar, modes, panels/docking,
 * status bar, banners/toasts, command registry and palette.
 * Owner: shell agent (docs/dev/M1b-frontend.md).
 */
export { StudioShell } from './StudioShell';
export { MODES, modeFromPath, TAB_MODES } from './modes/modes';
export { createShellServices, ShellProvider, type ShellServices, type ShellServicesOptions } from './services';
export { type ConnectionFactory, EngineHost, validateEngineUrl } from './engine/EngineHost';
export { indexedDbPrefsBackend, memoryPrefsBackend, parseString, PREF_KEYS, Prefs } from './prefs/prefs';
export { CommandRegistry, type UiAction } from './commands/registry';
