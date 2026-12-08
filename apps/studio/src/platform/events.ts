/**
 * Event and command names shared with the Rust shell
 * (`apps/studio/src-tauri/src/events.rs`, `build.rs` `COMMANDS`); a unit test
 * pins them against the Rust sources.
 *
 * Owner: desktop agent.
 */

export const DESKTOP_EVENTS = {
  sidecar: 'sidecar://event',
  menuCommand: 'menu://command',
  quitRequested: 'app://quit-requested',
} as const;

export const DESKTOP_COMMANDS = [
  'engine_endpoint',
  'engine_status',
  'engine_restart',
  'engine_stop',
  'engine_logs_tail',
  'engine_connect_remote',
  'engine_pair',
  'quit_decision',
  'menu_sync',
  'device_name',
] as const;
