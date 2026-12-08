/**
 * The desktop shell as the Studio sees it (07 §2.1–§2.2; docs/dev/M1c-B3.md
 * §4.7): the endpoint + owner token of the managed engine, its status for
 * the engine chip, restart / safe mode / logs, remote engines, native menu
 * commands and the quit-with-show-running handshake. Implemented by
 * `@/platform` (`TauriDesktopHost`) inside the Tauri webview; absent in the
 * web build (`ShellServices.desktop === null`). Shell code depends only on
 * this interface, never on Tauri.
 *
 * Owner: desktop agent.
 */

/** `engine_endpoint` (07 §2.2 `EndpointInfo`). The token never leaves memory. */
export interface DesktopEndpoint {
  readonly url: string;
  readonly token: string;
  readonly spawnedByUs: boolean;
}

/** Sidecar error kinds (`lux_sidecar::SidecarError`). */
export type SidecarErrorKind =
  | 'engine_missing'
  | 'spawn_failed'
  | 'start_timeout'
  | 'bind_failed'
  | 'project_locked'
  | 'project_unloadable'
  | 'crash_loop'
  | 'exited_early'
  | 'io';

export interface SidecarError {
  readonly kind: SidecarErrorKind;
  readonly message: string;
}

/** `engine_status` (`lux_sidecar::machine::StatusView`). */
export type SidecarStatus =
  | { readonly state: 'probing' }
  | { readonly state: 'spawning'; readonly attempt: number; readonly safeMode: boolean }
  | {
      readonly state: 'attached';
      readonly url: string;
      readonly pid: number;
      readonly spawnedByUs: boolean;
      readonly project: string | null;
      readonly safeMode: boolean;
    }
  | { readonly state: 'restarting'; readonly attempt: number; readonly max: number; readonly inMs: number }
  | { readonly state: 'stopped'; readonly code: number | null }
  | { readonly state: 'failed'; readonly error: SidecarError }
  | { readonly state: 'external'; readonly url: string };

/**
 * The webview's answer to a quit request. `asking` acknowledges at once that the
 * dialog is shown (the shell then waits for the user instead of asking natively).
 */
export type QuitChoice = 'asking' | 'cancel' | 'keep_engine' | 'stop_engine';

/** Native menu state pushed to the shell (`menu_sync`). */
export interface DesktopMenuState {
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly connected: boolean;
  readonly showMode: boolean;
}

export type Unsubscribe = () => void;

export interface DesktopHost {
  readonly endpoint: () => Promise<DesktopEndpoint>;
  readonly status: () => Promise<SidecarStatus>;
  readonly onStatus: (cb: (s: SidecarStatus) => void) => Unsubscribe;
  readonly restart: (safeMode: boolean) => Promise<void>;
  /** Terminate the spawned engine (after `sys.shutdown` did not end it in time). */
  readonly stopEngine: () => Promise<void>;
  readonly logsTail: (lines: number) => Promise<string>;
  /**
   * Tell the shell the Studio now uses the engine at `url` (the chip shows "Remote"; the
   * local engine is left alone). An empty `url` goes back to the local engine.
   */
  readonly connectRemote: (url: string) => Promise<void>;
  /** `POST /api/v1/pair` through the shell (the webview origin is not the engine's). */
  readonly pair: (url: string, code: string, deviceName: string) => Promise<string>;
  /** A native menu item chose a Studio command id. */
  readonly onMenuCommand: (cb: (id: string) => void) => Unsubscribe;
  readonly syncMenu: (state: DesktopMenuState) => void;
  /**
   * The user asked to quit; answer with `answerQuit` (`asking` or a decision within 5 s,
   * else the shell asks natively, assuming the page is hung).
   */
  readonly onQuitRequested: (cb: (spawnedByUs: boolean) => void) => Unsubscribe;
  readonly answerQuit: (choice: QuitChoice) => Promise<void>;
  /**
   * The computer's name (`device_name`: the OS hostname, cleaned for display), or null
   * when the shell cannot tell. The default display name becomes "<name> Studio".
   */
  readonly deviceName: () => Promise<string | null>;
  /** The shell runs the launch smoke test (`LUX_STUDIO_SMOKE=1`): report with `reportSmoke`. */
  readonly smokeMode: boolean;
  readonly reportSmoke: (ok: boolean, detail: string) => Promise<void>;
}

/** A failed shell command (`kind` from the shell, e.g. a `SidecarError` kind). */
export class DesktopError extends Error {
  readonly kind: string;
  constructor(kind: string, message: string) {
    super(message);
    this.name = 'DesktopError';
    this.kind = kind;
  }
}
