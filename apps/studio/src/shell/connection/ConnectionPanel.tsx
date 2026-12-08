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
import { browserDeviceName, knownBrowserDeviceName } from '@/state';

import { validateEngineUrl } from '../engine/EngineHost';
import { defaultDisplayNameOf, needsNamePrompt, parseString, PREF_KEYS, validateDisplayName } from '../prefs/prefs';
import { describeReconnect } from '../status/banners';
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

/** The device name an engine lists for this browser's pairing (`Firefox on Linux`). */
function deviceName(): string {
  return typeof navigator === 'undefined' ? 'Browser' : browserDeviceName(navigator.userAgent);
}

const clockTime = (ms: number): string =>
  new Date(ms).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });

/**
 * "Your name" (07 §14.5): shown to other clients (presence, show lock,
 * preemption). Saved on Enter or blur when valid; empty restores the default
 * ("<computer> Studio" on the desktop, "<Browser> on <OS>" on the web).
 *
 * On the web the first visit asks instead ("Name this Studio", pre-filled with
 * "<Browser> on <OS>"): saving or "Not now" ends the prompt for good; the
 * field stays editable afterwards.
 */
function DisplayNameField() {
  const { prefs, desktop } = useServices();
  const fallback = defaultDisplayNameOf(
    prefs,
    desktop === null && typeof navigator !== 'undefined' ? knownBrowserDeviceName(navigator.userAgent) : null,
  );
  const [prompting, setPrompting] = useState(() => needsNamePrompt(prefs, desktop !== null));
  const [value, setValue] = useState(() =>
    prompting ? deviceName() : prefs.get(PREF_KEYS.displayName, parseString, ''),
  );
  const [error, setError] = useState<string | null>(null);
  const ids = { input: useId(), hint: useId(), title: useId() };
  const endPrompt = (): void => {
    setPrompting(false);
    prefs.set(PREF_KEYS.namePrompted, true);
  };
  const save = (): void => {
    if (value.trim() === '') {
      if (prompting) {
        setError('Enter a name, or choose Not now.');
        return;
      }
      setError(null);
      setValue('');
      prefs.delete(PREF_KEYS.displayName);
      return;
    }
    const v = validateDisplayName(value);
    if ('error' in v) {
      setError(v.error);
      return;
    }
    setError(null);
    setValue(v.name);
    if (prefs.get(PREF_KEYS.displayName, parseString, '') !== v.name) prefs.set(PREF_KEYS.displayName, v.name);
    if (prompting) endPrompt();
  };
  const notNow = (): void => {
    setError(null);
    setValue('');
    endPrompt();
  };
  const hint = prompting
    ? 'Other Studios see this name next to your edits and when you take a control. You can change it here later.'
    : 'Other Studios see this name next to your edits and when you take a control.';
  return (
    <form
      className={prompting ? css.prompt : css.form}
      onSubmit={submitWith(save)}
      aria-label={prompting ? undefined : 'Your name'}
      aria-labelledby={prompting ? ids.title : undefined}
      data-testid="display-name"
      data-prompt={prompting || undefined}
    >
      {prompting && (
        <h3 id={ids.title} className={css.promptTitle}>
          Name this Studio
        </h3>
      )}
      <div className={ui.field}>
        <label htmlFor={ids.input} className={ui.fieldLabel}>
          Your name
        </label>
        <input
          id={ids.input}
          className={ui.textField}
          value={value}
          placeholder={fallback}
          maxLength={80}
          autoComplete="nickname"
          spellCheck={false}
          aria-invalid={error !== null || undefined}
          aria-describedby={ids.hint}
          onChange={(e) => {
            setValue(e.target.value);
          }}
          onBlur={prompting ? undefined : save}
        />
        <span id={ids.hint} className={error === null ? ui.fieldHint : ui.fieldError}>
          {error ?? hint}
        </span>
      </div>
      {prompting && (
        <div className={ui.actions}>
          <Button onClick={save}>Use this name</Button>
          <Button onClick={notNow}>Not now</Button>
        </div>
      )}
    </form>
  );
}

export function ConnectionPanel({ onConnected }: { onConnected?: () => void }) {
  const services = useServices();
  const { host, prefs } = services;
  const snapshot = useEngine();
  const conn = useStore(services.store, (s) => s.conn.state);
  const lastReconnect = useStore(services.store, (s) => s.conn.lastReconnect);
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
      {lastReconnect !== null && (
        <div className={css.statusLine}>
          <span className={css.rowLabel}>Last reconnect</span>
          <span data-testid="last-reconnect">{describeReconnect(lastReconnect, clockTime)}</span>
        </div>
      )}

      <div className={css.divider} />
      <DisplayNameField />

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
