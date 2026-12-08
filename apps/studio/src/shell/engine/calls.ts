/**
 * Glue between views and the engine: a request function bound to the host's
 * current connection, and error reporting through toasts (07 §21.1: command
 * failures are toasts; identical failures are coalesced by key).
 */

import { type ToastQueue } from '@/design';
import { LuxRpcError } from '@/net';

import { type EngineHost } from './EngineHost';
import { errorMessage, type RequestFn } from './requests';
import { showLockNotices } from './showLockNotices';

export function hostRequest(host: EngineHost): RequestFn {
  return (method, params) => {
    const c = host.connection;
    if (c === null) {
      return Promise.reject(LuxRpcError.client('NotConnected', `${method}: not connected`, method));
    }
    return c.client.request(method, params);
  };
}

/** Shows a failure toast; returns the message (for inline display). */
export function reportFailure(toasts: ToastQueue, err: unknown, action: string): string {
  const message = errorMessage(err, action);
  const kind = err instanceof LuxRpcError ? err.kind : 'Error';
  // A refusal under the show lock is also said inline in the lock banner (07 §14.4).
  if (kind === 'ShowLocked') showLockNotices(toasts).getState().refuse(action);
  toasts.push({ severity: 'error', message, key: `${action}:${kind}` });
  return message;
}

/** Runs `fn`, reporting a failure as a toast. Resolves to the result, or undefined after a failure. */
export async function reported<T>(toasts: ToastQueue, action: string, fn: () => Promise<T>): Promise<T | undefined> {
  try {
    return await fn();
  } catch (err) {
    reportFailure(toasts, err, action);
    return undefined;
  }
}
