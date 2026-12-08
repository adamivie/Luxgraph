/**
 * Feeds a viewport from the engine (07 §5): pixel geometry (LXPG via
 * `stage.pixel_geometry`, refetched on `stage.layout` through
 * `PixelGeometryCache`), the emitter table (`stage.emitters`, B1, else
 * derived from the document's emitter order) and the decimated `pixels`
 * stream whose parameters `PreviewQualityController` picks. Decoded frames go
 * from the decode worker straight to the viewport (transferred buffers) and
 * return to the decoder's pool when the viewport hands them back.
 *
 * Owner: stage agent.
 */

import { useEffect, useMemo, useRef, useState } from 'react';

import { effectiveEmitterOrder, type StageEmitterInfo, type StageEmittersResult } from '@/model';
import { LuxRpcError, type StreamLease } from '@/net';
import { PixelFormat, type PixelFormatName } from '@/preview';
import { useEngine, useServices } from '@/shell';
import {
  type GeometryKey,
  isLxpgError,
  type LxpgFieldName,
  parseLxpg,
  PixelGeometryCache,
  type PixelGeometry,
  PreviewQualityController,
  type QualityInputs,
  type ViewportHost,
  type ViewportStats,
} from '@/viewport';

import { useStageDoc, useViewportBus } from './stageContext';

export interface PixelPreviewState {
  readonly status: 'idle' | 'loading' | 'live' | 'stale' | 'unavailable';
  readonly topo: number | null;
  readonly geom: number | null;
  readonly pixels: number;
  readonly emitters: readonly StageEmitterInfo[];
  /** Prop id → emitter index. */
  readonly emitterOfProp: ReadonlyMap<string, number>;
  /** Effective stream parameters from frame headers ("30 Hz · 1/2 · rgb565", 07 §5.5). */
  readonly effective: string;
  readonly stats: ViewportStats | null;
}

const FIELDS: readonly LxpgFieldName[] = ['pos', 'emitter', 'flags'];
const STALE_MS = 1500;

const FORMAT_NAMES: Readonly<Record<number, PixelFormatName>> = {
  [PixelFormat.rgb8]: 'rgb8',
  [PixelFormat.rgb565]: 'rgb565',
  [PixelFormat.rgbw8]: 'rgbw8',
  [PixelFormat.rgb16f]: 'rgb16f',
};

function decodeBase64(b64: string): ArrayBuffer {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out.buffer;
}

function blobOf(res: unknown): ArrayBuffer {
  if (res instanceof ArrayBuffer) return res;
  if (typeof res === 'object' && res !== null) {
    const r = res as { encoding?: unknown; data?: unknown };
    if (r.encoding === 'base64' && typeof r.data === 'string') return decodeBase64(r.data);
  }
  throw new Error('stage.pixel_geometry: unexpected result');
}

function isMissingMethod(err: unknown): boolean {
  return err instanceof LuxRpcError && (err.kind === 'MethodNotFound' || err.code === -32601);
}

/** Emitter infos from the LXPG table when `stage.emitters` (B1) is unavailable. */
function emittersFromGeometry(g: PixelGeometry, props: readonly string[]): StageEmitterInfo[] {
  return g.emitters.map((e, index) => ({
    index,
    kind: e.kind === 1 ? 'fixture' : 'prop',
    prop: e.kind === 1 ? null : (props[index] ?? null),
    first: e.first,
    len: e.len,
    node_count: e.len,
    strand_first: 0,
    strand_count: 0,
    native: [e.len, 1],
    bounds_min: [0, 0, 0],
    bounds_max: [0, 0, 0],
  }));
}

export function usePixelPreview(host: ViewportHost | null): PixelPreviewState {
  const services = useServices();
  const engine = useEngine();
  const connection = engine.connection;
  const bus = useViewportBus();
  const doc = useStageDoc();
  const enabledOrder = useMemo(
    () =>
      effectiveEmitterOrder(doc).flatMap((e) => ('Prop' in e && doc.props[e.Prop]?.enabled !== false ? [e.Prop] : [])),
    [doc],
  );
  const orderRef = useRef(enabledOrder);
  useEffect(() => {
    orderRef.current = enabledOrder;
  }, [enabledOrder]);

  // Geometry outcome per connection, and stream liveness; the public status is derived.
  const [geo, setGeo] = useState<{ readonly conn: unknown; readonly ok: boolean | null }>({ conn: null, ok: null });
  const [streaming, setStreaming] = useState<{ readonly conn: unknown; readonly live: boolean }>({
    conn: null,
    live: false,
  });
  const [versions, setVersions] = useState<{ topo: number | null; geom: number | null; pixels: number }>({
    topo: null,
    geom: null,
    pixels: 0,
  });
  const [emitters, setEmitters] = useState<readonly StageEmitterInfo[]>([]);
  const [effective, setEffective] = useState('');
  const [stats, setStats] = useState<ViewportStats | null>(null);

  // Geometry + emitters.
  useEffect(() => {
    if (connection === null || host === null) return;
    const client = connection.client;
    let disposed = false;
    const cache = new PixelGeometryCache(
      async () => blobOf(await client.request('stage.pixel_geometry', { fields: FIELDS.join(',') })),
      { maxEntries: 2, settleMs: 250 },
    );
    const load = (buf: ArrayBuffer): void => {
      if (disposed) return;
      const g = parseLxpg(buf);
      if (isLxpgError(g)) {
        setGeo({ conn: connection, ok: false });
        return;
      }
      setGeo({ conn: connection, ok: true });
      const fromTable = emittersFromGeometry(g, orderRef.current);
      setEmitters(fromTable);
      setVersions({ topo: Number(g.topoVersion), geom: Number(g.geomVersion), pixels: g.len });
      bus.update({
        geometry: g,
        ranges: g.emitters.map((e) => ({ first: e.first, len: e.len })),
        emitterOfProp: new Map(fromTable.flatMap((e) => (e.prop === null ? [] : [[e.prop, e.index] as const]))),
      });
      // The viewport worker gets its own copy of the blob (the cache keeps the original).
      const copy = buf.slice(0);
      host.send({ t: 'geometry', topo: g.topoVersion, geom: g.geomVersion, lxpg: copy }, [copy]);
      client.request('stage.emitters', { topo: Number(g.topoVersion) }).then(
        (res) => {
          if (disposed) return;
          const list = (res as Partial<StageEmittersResult> | null)?.emitters;
          if (list === undefined) return;
          setEmitters(list);
          bus.update({
            emitterOfProp: new Map(list.flatMap((e) => (e.prop === null ? [] : [[e.prop, e.index] as const]))),
          });
        },
        () => {
          // B1 not available (older engine): the LXPG-derived table stays.
        },
      );
    };
    const key = (topo: bigint, geom: bigint): GeometryKey => ({
      project: services.host.getSnapshot().url ?? '',
      topo,
      geom,
      canvas: null,
      fields: FIELDS,
    });
    const unsubCache = cache.subscribe((_k, buf) => {
      load(buf);
    });
    cache.get(key(0n, 0n)).then(load, (err: unknown) => {
      if (!disposed) setGeo({ conn: connection, ok: isMissingMethod(err) ? false : null });
    });
    const unsubTopic = client.subscribe({ topic: 'stage.layout' });
    const unsubNote = client.onNotification((method, params) => {
      if (method !== 'stage.layout' || typeof params !== 'object' || params === null) return;
      const p = params as { topo_version?: unknown; geom_version?: unknown };
      if (typeof p.topo_version !== 'number' || typeof p.geom_version !== 'number') return;
      cache.onLayout(key(BigInt(p.topo_version), BigInt(p.geom_version)));
    });
    return () => {
      disposed = true;
      unsubCache();
      unsubTopic();
      unsubNote();
      cache.dispose();
    };
  }, [connection, host, bus, services]);

  // Re-derive prop → emitter when the document order changes without a new geometry.
  useEffect(() => {
    if (emitters.length === 0 || emitters.some((e) => e.prop !== null && !(e.prop in doc.props))) return;
    const m = new Map(emitters.flatMap((e) => (e.prop === null ? [] : [[e.prop, e.index] as const])));
    bus.update({ emitterOfProp: m });
  }, [emitters, doc, bus]);

  // Pixel stream.
  const pixels = versions.pixels;
  useEffect(() => {
    const decoder = connection?.decoder ?? null;
    if (connection === null || host === null || pixels === 0) return;
    if (decoder === null) return;
    const client = connection.client;
    const inputs = (): QualityInputs => ({
      pixels,
      visible: pixels,
      density: 1,
      link: /^wss?:\/\/(127\.0\.0\.1|localhost|\[::1\])/.test(services.host.getSnapshot().url ?? '') ? 'local' : 'lan',
      tier: 2,
      hidden: typeof document !== 'undefined' && document.visibilityState === 'hidden',
      battery: false,
      gesture: false,
      focusRanges: null,
      nowMs: performance.now(),
    });
    const quality = new PreviewQualityController(inputs());
    let lease: StreamLease | null = null;
    let leaseKey = '';
    const drop = (): void => {
      lease?.release();
      lease = null;
    };
    const open = (): void => {
      const c = quality.choice;
      const k = `${String(c.rateHz)}|${String(c.decimate)}|${c.format}|${c.encoding}`;
      if (k === leaseKey) return;
      drop();
      leaseKey = k;
      if (c.rateHz === 0) return;
      lease = client.openStream({
        kind: 'pixels',
        rate_hz: c.rateHz,
        params: { format: c.format, decimate: c.decimate, encoding: c.encoding, tap: 'master' },
      });
      // A stream still open from an earlier lease (taken again within the close grace: a mode
      // switch and back, quality flipping back) lost the buffers its last viewport held and
      // the frames decoded while nobody listened: the pool forgets them and allocates afresh.
      const id = lease.streamId();
      if (id !== null) decoder.post({ t: 'reclaim', streamId: id });
    };
    open();
    let lastFrame = 0;
    let lastEffective = '';
    const unsubDecoder = decoder.subscribe((msg) => {
      if (msg.t !== 'pixels') return;
      const id = lease?.streamId() ?? null;
      const format = FORMAT_NAMES[msg.format];
      if (id === null || msg.streamId !== id || format === undefined) {
        // Not ours to draw (a stream left behind, an unknown format): back to its pool.
        decoder.post({ t: 'release', streamId: msg.streamId, buffer: msg.buffer }, [msg.buffer]);
        return;
      }
      host.send(
        {
          t: 'pixels',
          epoch: msg.epochLo,
          format,
          first: msg.firstPixel,
          count: msg.count,
          decimate: msg.decimate,
          data: msg.buffer,
          stale: msg.frozen,
        },
        [msg.buffer],
      );
      lastFrame = performance.now();
      const eff = `${String(quality.choice.rateHz)} Hz · 1/${String(msg.decimate)} · ${format}`;
      if (eff !== lastEffective) {
        lastEffective = eff;
        setEffective(eff);
      }
      setStreaming((st) => (st.conn === connection && st.live ? st : { conn: connection, live: true }));
    });
    const unsubHost = host.subscribe((msg) => {
      if (msg.t === 'pixelsDone') {
        const id = lease?.streamId() ?? null;
        if (id !== null) decoder.post({ t: 'release', streamId: id, buffer: msg.data }, [msg.data]);
      } else if (msg.t === 'stats') {
        setStats(msg.stats);
        quality.reportFrame(msg.stats.gpuMs, msg.stats.cpuMs, performance.now());
      }
    });
    const tick = setInterval(() => {
      quality.update(inputs());
      open();
      if (lastFrame > 0 && performance.now() - lastFrame > STALE_MS) setStreaming({ conn: connection, live: false });
    }, 500);
    return () => {
      clearInterval(tick);
      unsubDecoder();
      unsubHost();
      drop();
    };
  }, [connection, host, pixels, services]);

  const emitterOfProp = useMemo(
    () => new Map(emitters.flatMap((e) => (e.prop === null ? [] : [[e.prop, e.index] as const]))),
    [emitters],
  );

  let status: PixelPreviewState['status'];
  if (connection === null || host === null) status = 'idle';
  else if (connection.decoder === null || (geo.conn === connection && geo.ok === false)) status = 'unavailable';
  else if (geo.conn !== connection) status = 'loading';
  else status = streaming.conn === connection && streaming.live ? 'live' : 'stale';

  return {
    status,
    topo: versions.topo,
    geom: versions.geom,
    pixels: versions.pixels,
    emitters,
    emitterOfProp,
    effective,
    stats,
  };
}
