/**
 * `@/shell` — the workspace shell (07 §6): top bar, modes, panels/docking,
 * status bar, banners/toasts, command registry and palette.
 * Owner: shell agent (docs/dev/M1b-frontend.md).
 */
export { StudioShell } from './StudioShell';
// Layout edits for view-owned layouts (M1c-C1: the shader editor's width and bottom dock).
export { AREA_LIMITS, defaultLayout, findPanel, type LayoutState, movePanel, resizeArea } from './layout/layoutModel';
export { MODES, modeFromPath, TAB_MODES } from './modes/modes';
export { createShellServices, ShellProvider, type ShellServices, type ShellServicesOptions } from './services';
export { type ConnectionFactory, EngineHost, validateEngineUrl } from './engine/EngineHost';
export {
  defaultDisplayName,
  defaultDisplayNameOf,
  displayNameOf,
  indexedDbPrefsBackend,
  localStoragePrefsJournal,
  memoryPrefsBackend,
  needsNamePrompt,
  parseBool,
  parseString,
  PREF_KEYS,
  Prefs,
  validateDisplayName,
} from './prefs/prefs';
export { CommandRegistry, type UiAction } from './commands/registry';
export {
  type InspectorContribution,
  inspectorFor,
  type InspectorProps,
  NO_CONTRIBUTIONS,
  type ShellContributions,
  ShellContributionsProvider,
  useShellContributions,
} from './contributions';
export {
  createShellUiStore,
  type SelKind,
  type SelRef,
  type ShellUi,
  type ShellUiStore,
  useEngine,
  useMode,
  useServices,
  useShellUi,
  useSync,
} from './services';
export { reportFailure, reported } from './engine/calls';
export { submitSet } from './engine/edits';
export { MenuButton, type MenuItem, useContextMenu } from './menus/Menu';
export { Dialog, type DialogProps } from './dialogs/Dialog';
export { EmptyState } from './modes/EmptyState';
// Additive for the M1c Perform/Show views (design agent).
export { hasPermission } from './commands/registry';
export { type GestureHolder, type LiveParamBinding, useLiveParam } from './engine/useLiveParam';
export { LiveControlBadges, type LiveControlBadgesProps } from './engine/LiveControlBadges';
export { showLockOf, type ShowLockState, useShowLockState } from './engine/useShowLockState';
export { useHasDocument } from './engine/useDoc';
export { getActionCtx, runAction, useActionCtx } from './commands/useActions';
export { type ShowLockNotices, showLockNotices, useShowLockNotices } from './engine/showLockNotices';
export { useOwnClientId, usePresence } from './engine/presence';
// Power meters and power health (04 §6.5, 07 §11.6): the top bar chip, Output mode and the preview.
export {
  parsePowerMeters,
  powerFeedFor,
  powerLimitingPsus,
  type PowerModelDoc,
  type PowerState,
  psuBudgetA,
  type PsuDoc,
  type PsuMeterView,
  type PsuReading,
  readPowerModel,
  usePower,
  type ZoneDoc,
} from './engine/power';

// Desktop shell seam (M1c-B3, docs/dev/M1c-B3.md §4.7): implemented by `@/platform` in the Tauri webview.
export * from './desktop';
