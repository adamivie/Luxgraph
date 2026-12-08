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
  autoTokenStore,
  type ClientInfo,
  EngineClient,
  type FetchLike,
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
  /**
   * Pairing mode without the user (07 §2.3): a local session from the engine that
   * served the page, or a launch-link code (`#pair=…`). Ignored with `tokens`.
   */
  readonly autoAuth?: {
    /** `location.origin`: local sessions are asked only from that engine. */
    readonly pageOrigin: string | null;
    readonly launchCode: string | null;
    readonly deviceName: string;
  };
  readonly client?: Partial<ClientInfo>;
  /** REST pairing transport (desktop shell: `engine_pair` over IPC, the webview origin is not the engine's). */
  readonly fetch?: FetchLike;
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

/** Browser name for the engine's token list (`Firefox on Linux`). */
export function browserDeviceName(ua: string = navigator.userAgent): string {
  const browser = ua.includes('Edg/')
    ? 'Edge'
    : ua.includes('Firefox/')
      ? 'Firefox'
      : ua.includes('Chrome/')
        ? 'Chrome'
        : ua.includes('Safari/')
          ? 'Safari'
          : 'Browser';
  const os = ua.includes('Windows')
    ? 'Windows'
    : /Mac OS X|Macintosh/.test(ua)
      ? 'macOS'
      : ua.includes('Android')
        ? 'Android'
        : /iPhone|iPad/.test(ua)
          ? 'iOS'
          : ua.includes('Linux')
            ? 'Linux'
            : null;
  return os === null ? browser : `${browser} on ${os}`;
}

/**
 * The browser's device name as a default display name (`Chrome on Linux`), or null when the user
 * agent names neither a known browser nor an OS (a bare "Browser" would name nobody).
 */
export function knownBrowserDeviceName(ua: string): string | null {
  const name = browserDeviceName(ua);
  return name === 'Browser' ? null : name;
}

function defaultTokens(
  url: string,
  authMode: AuthMode,
  auto: EngineConnectionOptions['autoAuth'],
  store: StudioStore,
): TokenStore {
  if (authMode !== 'pairing') return memoryTokenStore();
  const stored = indexedDbTokenStore(new URL(url).host);
  if (auto === undefined) return stored;
  return autoTokenStore(stored, {
    wsUrl: url,
    pageOrigin: auto.pageOrigin,
    launchCode: auto.launchCode,
    deviceName: auto.deviceName,
    onError: (message) => {
      store.getState().setConnError(message);
    },
  });
}

export function createEngineConnection(opts: EngineConnectionOptions = {}): EngineConnection {
  const url = opts.url ?? defaultEngineUrl();
  const authMode = opts.authMode ?? 'pairing';
  const store = opts.store ?? studioStore;
  const tokens = opts.tokens ?? defaultTokens(url, authMode, opts.autoAuth, store);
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
    ...(opts.fetch === undefined ? {} : { fetch: opts.fetch }),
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
