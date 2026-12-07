/**
 * App wiring for the engine connection (07 §2.3, §3.3): spawns the net and
 * decode workers, links them with a `MessageChannel` (decodable frames go
 * net worker → decode worker without touching the main thread), creates the
 * {@link EngineClient} and connects the store through {@link connectEngineSync}.
 *
 * The shell/app calls {@link createEngineConnection} once at startup and
 * renders `conn.state` (banners, pairing screen on `auth_required`).
 */

import {
  type AuthMode,
  type ClientInfo,
  EngineClient,
  indexedDbTokenStore,
  memoryTokenStore,
  type NetWorkerPort,
  spawnNetWorker,
  type TokenStore,
} from '@/net';
import { type DecodeWorkerHandle, spawnDecodeWorker } from '@/preview';

import { browserRaf, createFrameScheduler, type FrameScheduler, type RafLike } from './frameScheduler';
import { studioStore, type StudioStore } from './store';
import { connectEngineSync, type EngineSync } from './sync';

export interface EngineConnectionOptions {
  /** `ws[s]://host:port/ws`; default: the page's own origin + `/ws` (the engine serves the web build, 01 §11). */
  readonly url?: string;
  readonly authMode?: AuthMode;
  /** Override the token store (desktop shell: in-memory token from `engine_endpoint`). */
  readonly tokens?: TokenStore;
  readonly client?: Partial<ClientInfo>;
  readonly store?: StudioStore;
  readonly raf?: RafLike;
  /** Defaults to spawning the module workers. */
  readonly spawnNet?: () => NetWorkerPort;
  readonly spawnDecoder?: (() => DecodeWorkerHandle) | null;
}

export interface EngineConnection {
  readonly client: EngineClient;
  readonly sync: EngineSync;
  readonly scheduler: FrameScheduler;
  readonly decoder: DecodeWorkerHandle | null;
  readonly dispose: () => void;
}

/** The engine endpoint for a page served by the engine: same host, `/ws`. */
export function defaultEngineUrl(loc: Pick<Location, 'protocol' | 'host'> = location): string {
  return `${loc.protocol === 'https:' ? 'wss:' : 'ws:'}//${loc.host}/ws`;
}

export function createEngineConnection(opts: EngineConnectionOptions = {}): EngineConnection {
  const url = opts.url ?? defaultEngineUrl();
  const authMode = opts.authMode ?? 'pairing';
  const tokens =
    opts.tokens ??
    (authMode === 'pairing' ? indexedDbTokenStore(new URL(url).host) : memoryTokenStore());
  const store = opts.store ?? studioStore;
  const scheduler = createFrameScheduler(opts.raf ?? browserRaf);
  const transport = (opts.spawnNet ?? spawnNetWorker)();
  const decoder = opts.spawnDecoder === null ? null : (opts.spawnDecoder ?? spawnDecodeWorker)();

  if (decoder !== null) {
    const channel = new MessageChannel();
    transport.post({ t: 'attach_decoder', port: channel.port1 }, [channel.port1]);
    decoder.attachInput(channel.port2);
  }

  const client = new EngineClient({
    url,
    transport,
    authMode,
    tokens,
    client: {
      name: 'lux-studio',
      version: opts.client?.version ?? '0.1.0',
      kind: opts.client?.kind ?? 'studio-web',
      ...(opts.client?.instance === undefined ? {} : { instance: opts.client.instance }),
    },
    docRev: () => store.getState().doc.rev,
  });
  const sync = connectEngineSync({ client, store, scheduler });

  const disposers: (() => void)[] = [];
  if (decoder !== null) {
    disposers.push(
      decoder.subscribe((msg) => {
        if (msg.t === 'keyframe_needed') client.streams.requestKeyframe(msg.streamId);
      }),
      client.onStreamId((change, _spec, streamId) => {
        decoder.post(change === 'opened' ? { t: 'reset_stream', streamId } : { t: 'close_stream', streamId });
      }),
    );
  }
  const onOnline = (): void => {
    client.retryNow();
  };
  addEventListener('online', onOnline);
  disposers.push(() => {
    removeEventListener('online', onOnline);
  });

  return {
    client,
    sync,
    scheduler,
    decoder,
    dispose() {
      for (const d of disposers.splice(0)) d();
      sync.dispose();
      client.dispose();
      scheduler.dispose();
      transport.terminate();
      decoder?.terminate();
    },
  };
}
