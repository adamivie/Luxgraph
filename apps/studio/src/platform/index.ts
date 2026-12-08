/**
 * `@/platform` — the desktop (Tauri) implementation of the shell's
 * `DesktopHost` (07 §3.1 `platform/`; docs/dev/M1c-B3.md §4.7). The web build
 * never calls into it (`inDesktopShell()` is false), and `@tauri-apps/api`
 * is imported only here.
 */
export { createTauriDesktopHost, inDesktopShell } from './tauri';
export { DESKTOP_COMMANDS, DESKTOP_EVENTS } from './events';
