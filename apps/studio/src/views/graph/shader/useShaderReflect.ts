/**
 * React binding of `ReflectScheduler` (`@/model`): one scheduler per mounted
 * editor over `EngineClient.request('shader.reflect', {source})`; disposed on
 * unmount; requests fail fast while disconnected and the current text is
 * asked again when the connection is live again (the memo is cleared: it may
 * be another engine).
 */

import { useEffect, useRef, useState } from 'react';

import { ReflectScheduler, type ReflectState } from '@/model';
import { type ShellServices, useServices } from '@/shell';

import { OFFLINE_REASON } from '../panels/editAccess';

export interface ShaderReflect {
  readonly state: ReflectState;
  readonly update: (source: string) => void;
  readonly flush: () => Promise<ReflectState>;
  /** Asks again for the current text, memo cleared (after a rejected apply, R1). */
  readonly retry: () => void;
}

/** `shader.reflect` of one source over the window's connection (rejects while offline). */
export function reflectRequest(services: ShellServices, source: string): Promise<unknown> {
  const client = services.host.connection?.client;
  if (client === undefined || services.store.getState().conn.state.kind !== 'live')
    return Promise.reject(new Error(OFFLINE_REASON));
  return client.request('shader.reflect', { source });
}

export function useShaderReflect(initialSource: string): ShaderReflect {
  const services = useServices();
  const [state, setState] = useState<ReflectState>({ kind: 'idle' });
  const ref = useRef<ReflectScheduler | null>(null);
  const initial = useRef(initialSource);

  useEffect(() => {
    const scheduler = new ReflectScheduler({
      reflect: (source) => reflectRequest(services, source),
      onState: setState,
    });
    ref.current = scheduler;
    scheduler.update(initial.current);
    const unsub = services.store.subscribe((s, prev) => {
      if (s.conn.state.kind === 'live' && prev.conn.state.kind !== 'live') scheduler.retry(true);
    });
    return () => {
      unsub();
      scheduler.dispose();
      ref.current = null;
    };
  }, [services]);

  const [api] = useState(() => ({
    update: (source: string) => {
      initial.current = source;
      ref.current?.update(source);
    },
    flush: () => ref.current?.flush() ?? Promise.resolve<ReflectState>({ kind: 'idle' }),
    retry: () => {
      ref.current?.retry(true);
    },
  }));
  return { state, update: api.update, flush: api.flush, retry: api.retry };
}
