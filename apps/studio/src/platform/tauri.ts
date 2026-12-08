/**
 * `DesktopHost` over Tauri 2 IPC (`@tauri-apps/api/core` `invoke`,
 * `@tauri-apps/api/event` `listen`). Every payload is narrowed (untrusted
 * JSON, snake_case → camelCase); the endpoint token is kept only in the
 * returned object (never logged, stored or put in a URL, 01 §15.1).
 *
 * Owner: desktop agent.
 */

import { type DesktopHost } from '@/shell';

/** `true` inside the Tauri webview (`isTauri()` from `@tauri-apps/api/core`). */
export function inDesktopShell(): boolean {
  throw new Error('owner: desktop agent');
}

export function createTauriDesktopHost(): DesktopHost {
  throw new Error('owner: desktop agent');
}
