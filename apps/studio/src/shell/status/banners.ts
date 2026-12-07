/**
 * Condition banners (07 §21.1: "while condition holds") derived from the
 * connection state and the engine status. Pure; the shell renders them in a
 * stack at the top of the main view.
 */

import { type ConnState, type EngineStatus, type SafeModeReason } from '@/net';

export type BannerKind =
  'reconnecting' | 'connecting' | 'resyncing' | 'auth' | 'incompatible' | 'safe_mode' | 'render_stalled' | 'blackout';

export interface BannerModel {
  readonly kind: BannerKind;
  readonly severity: 'info' | 'warn' | 'error';
  readonly message: string;
  /** Which action button the banner offers. */
  readonly action?: 'retry' | 'connection';
}

export interface BannerInput {
  readonly conn: ConnState;
  /** The connection has been live at least once (initial connect is the connection screen's job). */
  readonly everLive: boolean;
  readonly status: EngineStatus | null;
}

/** `SafeModeReason` (01 §16.5; internally tagged `{kind, …}`). */
function safeModeReason(r: SafeModeReason): string {
  switch (r.kind) {
    case 'crash_loop':
      return `crash loop${r.signature === undefined || r.signature === null ? '' : ` (crash ${r.signature})`}`;
    case 'requested':
      return 'requested at start';
    case 'render_unstable':
      return 'the render thread kept failing';
  }
}

export function deriveBanners({ conn, everLive, status }: BannerInput): BannerModel[] {
  const out: BannerModel[] = [];
  switch (conn.kind) {
    case 'reconnecting':
      out.push({
        kind: 'reconnecting',
        severity: 'warn',
        message: `Reconnecting to the engine… the show is unaffected (attempt ${String(conn.attempt)}).`,
        action: 'retry',
      });
      break;
    case 'connecting':
      // One stable banner across retry cycles (reconnecting ⇄ connecting) so its action stays put.
      if (everLive)
        out.push({
          kind: 'reconnecting',
          severity: 'warn',
          message: `Reconnecting to the engine… the show is unaffected (attempt ${String(conn.attempt)}).`,
          action: 'retry',
        });
      break;
    case 'handshaking':
      if (everLive)
        out.push({
          kind: 'reconnecting',
          severity: 'warn',
          message: 'Reconnecting to the engine… the show is unaffected.',
          action: 'retry',
        });
      break;
    case 'resyncing':
      out.push({
        kind: 'resyncing',
        severity: 'info',
        message:
          conn.reason === 'resume_failed'
            ? 'Session expired: resynchronizing the document…'
            : 'Resynchronizing the document… the preview is unaffected.',
      });
      break;
    case 'auth_required':
      if (everLive)
        out.push({
          kind: 'auth',
          severity: 'error',
          message: 'The engine no longer accepts this device. Sign in again to continue.',
          action: 'connection',
        });
      break;
    case 'incompatible':
      if (everLive)
        out.push({
          kind: 'incompatible',
          severity: 'error',
          message: `The engine speaks protocol ${conn.serverMajors.join(', ')}; this Studio needs a matching version.`,
          action: 'connection',
        });
      break;
    case 'idle':
    case 'syncing':
    case 'live':
      break;
  }
  const engineReachable = conn.kind === 'live' || conn.kind === 'resyncing' || conn.kind === 'syncing';
  if (status !== null && engineReachable) {
    if (status.safe_mode !== undefined && status.safe_mode !== null) {
      out.push({
        kind: 'safe_mode',
        severity: 'error',
        message: `Engine in safe mode: ${safeModeReason(status.safe_mode)}. Outputs stay disarmed until you arm them.`,
      });
    }
    if (status.render_stalled) {
      out.push({ kind: 'render_stalled', severity: 'error', message: 'Render stalled: outputs hold the last frame.' });
    }
    if (status.blackout) {
      out.push({ kind: 'blackout', severity: 'warn', message: 'Blackout is on: outputs send black.' });
    }
  }
  return out;
}
