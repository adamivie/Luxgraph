/**
 * Presence (07 §6.3, M1c-A2 W10): this Studio publishes what it is looking at
 * (`presence.set {mode, selection}`, debounced 200 ms, again after every
 * reconnect) and reads everyone's latest presence from the `presence` topic.
 * The shell shows the other clients as an avatar stack in the top bar and
 * "clients N" in the status bar, and names clients in notices that carry only
 * an id (`gesture.preempted` from an older engine).
 */

import { useEffect, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';

import { type EngineClient, isPresenceMsg, type PresenceEntry, type PresenceSetParams } from '@/net';
import { type WorkspaceMode } from '@/state';

import { type ShellServices, useEngine, useServices, useShellUi } from '../services';

export const PRESENCE_DEBOUNCE_MS = 200;

type Listener = () => void;

/** The latest `presence` snapshot of one connection. */
export interface PresenceFeed {
  readonly clients: () => readonly PresenceEntry[];
  readonly subscribe: (l: Listener) => () => void;
  readonly dispose: () => void;
}

const EMPTY: readonly PresenceEntry[] = [];

export function createPresenceFeed(client: EngineClient): PresenceFeed {
  let clients: readonly PresenceEntry[] = EMPTY;
  const listeners = new Set<Listener>();
  const unsubTopic = client.subscribe({ topic: 'presence' });
  const unsubNote = client.onNotification((method, params) => {
    if (method !== 'presence' || !isPresenceMsg(params)) return;
    clients = params.clients;
    for (const l of listeners) l();
  });
  return {
    clients: () => clients,
    subscribe: (l) => {
      listeners.add(l);
      return () => {
        listeners.delete(l);
      };
    },
    dispose: () => {
      unsubTopic();
      unsubNote();
      listeners.clear();
    },
  };
}

const feeds = new WeakMap<EngineClient, PresenceFeed>();

function feedOf(client: EngineClient): PresenceFeed {
  let f = feeds.get(client);
  if (f === undefined) {
    f = createPresenceFeed(client);
    feeds.set(client, f);
  }
  return f;
}

const noSubscribe = (): (() => void) => () => undefined;
const noClients = (): readonly PresenceEntry[] => EMPTY;

/** Every connected client's presence (this one included), in client-id order. */
export function usePresence(): readonly PresenceEntry[] {
  const client = useEngine().connection?.client ?? null;
  const feed = client === null ? null : feedOf(client);
  return useSyncExternalStore(feed?.subscribe ?? noSubscribe, feed?.clients ?? noClients, feed?.clients ?? noClients);
}

/** This session's client id, or null before the hello. */
export function useOwnClientId(): number | null {
  const { store } = useServices();
  return useStore(store, (s) => s.conn.session?.client_id ?? null);
}

/**
 * Publishes this Studio's presence and wires client names into the sync layer.
 * Mounted once by the shell.
 */
export function usePresencePublisher(services: ShellServices, mode: WorkspaceMode | null): void {
  const connection = useEngine().connection;
  const selection = useShellUi((s) => s.selection);
  const live = useStore(services.store, (s) => s.conn.state.kind === 'live');
  useEffect(() => {
    if (connection === null || !live || mode === null) return;
    const params: PresenceSetParams = { mode, selection: selection === null ? [] : [selection] };
    const t = setTimeout(() => {
      connection.client.notify('presence.set', params);
    }, PRESENCE_DEBOUNCE_MS);
    return () => {
      clearTimeout(t);
    };
  }, [connection, live, mode, selection]);
  useEffect(() => {
    if (connection === null) return;
    const feed = feedOf(connection.client);
    connection.sync.setClientNames((id) => feed.clients().find((c) => c.client === id)?.name ?? null);
  }, [connection]);
}
