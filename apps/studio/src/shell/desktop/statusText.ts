/**
 * Words for the desktop engine status (chip label, popover sentence, start
 * screen). Plain language per 07 §21.2: what happened, not internal states.
 *
 * Owner: desktop agent.
 */

import { type SidecarStatus } from './desktopHost';

/** One sentence for a status (popover, start screen, errors). */
export function statusSentence(s: SidecarStatus): string {
  switch (s.state) {
    case 'probing':
      return 'Looking for the engine.';
    case 'spawning':
      return s.safeMode ? 'Starting the engine in safe mode.' : 'Starting the engine.';
    case 'attached':
      return s.spawnedByUs ? 'Connected to the engine.' : 'Connected to an engine that was already running.';
    case 'restarting':
      return `The engine stopped unexpectedly. Restart ${String(s.attempt)} of ${String(s.max)}.`;
    case 'stopped':
      return 'The engine is stopped.';
    case 'failed':
      return `The engine could not run: ${s.error.message}.`;
    case 'external':
      return 'Using a remote engine.';
  }
}

/** Short chip label. */
export function statusLabel(s: SidecarStatus, remainingMs?: number): string {
  switch (s.state) {
    case 'probing':
      return 'Engine: looking';
    case 'spawning':
      return s.safeMode ? 'Engine: starting (safe mode)' : 'Engine: starting';
    case 'attached':
      return s.safeMode ? 'Engine: safe mode' : s.spawnedByUs ? 'Engine: running' : 'Engine: attached';
    case 'restarting': {
      const secs = Math.max(0, Math.ceil((remainingMs ?? s.inMs) / 1000));
      return `Engine: restarting ${String(s.attempt)}/${String(s.max)} in ${String(secs)} s`;
    }
    case 'stopped':
      return 'Engine: stopped';
    case 'failed':
      return 'Engine: failed';
    case 'external':
      return 'Engine: remote';
  }
}

/** What the user can do about a failure. */
export function failureAdvice(kind: string): string {
  switch (kind) {
    case 'engine_missing':
      return 'The engine program is missing from this installation. Reinstall LuxGraph Studio.';
    case 'bind_failed':
      return 'Another program is using the engine port. Close it, then restart the engine.';
    case 'project_locked':
      return 'The project is open in another engine. Close that engine, or open a different project.';
    case 'project_unloadable':
      return 'The project could not be loaded. Restart in safe mode to open it without running its graphs.';
    case 'crash_loop':
      return 'The engine keeps stopping. Restart in safe mode, and check the engine log below.';
    default:
      return 'Check the engine log below, then restart the engine.';
  }
}
