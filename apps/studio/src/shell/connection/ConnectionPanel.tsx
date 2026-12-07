/**
 * Connection screen (07 §2.3, §4.2): engine address, then — when the engine
 * asks for it — pairing (web: a 6-digit code shown by the engine) or an
 * access token. Tokens go to the encrypted token store, never to prefs.
 * Shown in place of the workspace until the first connect succeeds, and as a
 * dialog whenever the user opens it later.
 */

import { type SyntheticEvent, useId, useState } from 'react';

const submitWith =
  (fn: () => void) =>
  (e: SyntheticEvent): void => {
    e.preventDefault();
    fn();
  };
import { useStore } from 'zustand';

import { Button, StatusChip, type StateColor } from '@/design';
import { type ConnState, PairingError } from '@/net';

import { validateEngineUrl } from '../engine/EngineHost';
import { PREF_KEYS } from '../prefs/prefs';
import { useEngine, useServices } from '../services';
import * as ui from '../ui.css';
import * as css from './connection.css';

function describe(s: ConnState | null): { readonly state: StateColor; readonly text: string } {
  if (s === null) return { state: 'ghost', text: 'Not connected.' };
  switch (s.kind) {
    case 'idle':
      return { state: 'ghost', text: 'Not connected.' };
    case 'connecting':
      return { state: 'info', text: 'Connecting…' };
    case 'handshaking':
      return { state: 'info', text: 'Opening a session…' };
    case 'syncing':
      return { state: 'info', text: 'Loading the project…' };
    case 'live':
      return { state: 'ok', text: 'Connected.' };
    case 'resyncing':
      return { state: 'info', text: 'Resynchronizing…' };
    case 'reconnecting':
      return { state: 'warn', text: `Engine unreachable; retrying (attempt ${String(s.attempt)}).` };
    case 'auth_required':
      return {
        state: 'warn',
        text:
          s.method === 'pairing'
            ? 'This browser is not paired with the engine yet. Enter the pairing code the engine shows.'
            : 'The engine needs an access token.',
      };
    case 'incompatible':
      return {
        state: 'error',
        text: `The engine speaks protocol ${s.serverMajors.join(', ')}; update the Studio or the engine.`,
      };
  }
}

function deviceName(): string {
  const ua = typeof navigator === 'undefined' ? '' : navigator.userAgent;
  const browser = ua.includes('Firefox/')
    ? 'Firefox'
    : ua.includes('Edg/')
      ? 'Edge'
      : ua.includes('Chrome/')
        ? 'Chrome'
        : ua.includes('Safari/')
          ? 'Safari'
          : 'Browser';
  return `Studio (${browser})`;
}

export function ConnectionPanel({ onConnected }: { onConnected?: () => void }) {
  const services = useServices();
  const { host, prefs } = services;
  const snapshot = useEngine();
  const conn = useStore(services.store, (s) => s.conn.state);
  const state = snapshot.connection === null ? null : conn;
  const [url, setUrl] = useState(
    () =>
      snapshot.url ??
      prefs.get(PREF_KEYS.engineUrl, (v) => (typeof v === 'string' ? v : undefined), services.defaultEngineUrl),
  );
  const [urlError, setUrlError] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [token, setToken] = useState('');
  const [authError, setAuthError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ids = { url: useId(), code: useId(), token: useId(), urlHint: useId() };
  const status = describe(state);
  const needsAuth = state?.kind === 'auth_required';

  const connect = (): void => {
    const v = validateEngineUrl(url);
    if ('error' in v) {
      setUrlError(v.error);
      return;
    }
    setUrlError(null);
    setUrl(v.url);
    prefs.set(PREF_KEYS.engineUrl, v.url);
    host.connect(v.url);
  };

  const authenticate = async (fn: () => Promise<void>): Promise<void> => {
    setBusy(true);
    setAuthError(null);
    try {
      await fn();
      onConnected?.();
    } catch (err) {
      setAuthError(
        err instanceof PairingError
          ? err.message
          : err instanceof Error
            ? `Could not sign in: ${err.message}`
            : 'Could not sign in.',
      );
    } finally {
      setBusy(false);
    }
  };

  const pair = (): void => {
    const client = host.connection?.client;
    if (client === undefined) return;
    void authenticate(() => client.pair(code.trim(), deviceName()));
  };

  const submitToken = (): void => {
    const client = host.connection?.client;
    if (client === undefined || token.trim() === '') return;
    void authenticate(async () => {
      await client.useToken(token.trim());
      setToken('');
    });
  };

  return (
    <div className={css.card}>
      <form className={css.form} onSubmit={submitWith(connect)}>
        <div className={css.inline}>
          <div className={`${ui.field} ${css.grow}`}>
            <label htmlFor={ids.url} className={ui.fieldLabel}>
              Engine address
            </label>
            <input
              id={ids.url}
              className={ui.monoField}
              value={url}
              spellCheck={false}
              autoComplete="url"
              aria-invalid={urlError !== null || undefined}
              aria-describedby={ids.urlHint}
              onChange={(e) => {
                setUrl(e.target.value);
              }}
            />
          </div>
          <Button onClick={connect}>{snapshot.connection === null ? 'Connect' : 'Reconnect'}</Button>
        </div>
        <span id={ids.urlHint} className={urlError === null ? ui.fieldHint : ui.fieldError}>
          {urlError ?? 'The engine prints its address when it starts, e.g. ws://192.168.1.20:7700/ws.'}
        </span>
      </form>

      <div className={css.statusLine} role="status" aria-live="polite">
        <StatusChip
          state={status.state}
          label={status.state === 'ok' ? 'Live' : 'Engine'}
          lit={status.state === 'ok'}
        />
        <span>{status.text}</span>
      </div>

      {needsAuth && (
        <>
          <div className={css.divider} />
          <form className={css.form} onSubmit={submitWith(pair)} aria-label="Pair this browser">
            <div className={css.inline}>
              <div className={`${ui.field} ${css.grow}`}>
                <label htmlFor={ids.code} className={ui.fieldLabel}>
                  Pairing code
                </label>
                <input
                  id={ids.code}
                  className={ui.monoField}
                  inputMode="numeric"
                  autoComplete="one-time-code"
                  maxLength={6}
                  placeholder="000000"
                  value={code}
                  onChange={(e) => {
                    setCode(e.target.value.replace(/\D/g, ''));
                  }}
                />
              </div>
              <Button disabled={busy || code.length !== 6} onClick={pair}>
                Pair
              </Button>
            </div>
          </form>
          <form className={css.form} onSubmit={submitWith(submitToken)} aria-label="Use an access token">
            <div className={css.inline}>
              <div className={`${ui.field} ${css.grow}`}>
                <label htmlFor={ids.token} className={ui.fieldLabel}>
                  Or an access token
                </label>
                <input
                  id={ids.token}
                  className={ui.monoField}
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  value={token}
                  onChange={(e) => {
                    setToken(e.target.value);
                  }}
                />
              </div>
              <Button disabled={busy || token.trim() === ''} onClick={submitToken}>
                Use token
              </Button>
            </div>
          </form>
          {authError !== null && (
            <p className={ui.fieldError} role="alert">
              {authError}
            </p>
          )}
        </>
      )}
    </div>
  );
}

/** Full-view connection screen shown before the first successful connect. */
export function ConnectionScreen() {
  return (
    <div className={css.screen}>
      <div className={ui.emptyCard}>
        <h2 className={ui.emptyTitle}>Connect to an engine</h2>
        <p className={ui.emptyText}>
          The Studio edits and plays the project running in a LuxGraph engine. Point it at the engine on this machine or
          on the show network.
        </p>
        <ConnectionPanel />
      </div>
    </div>
  );
}
