/**
 * Clip thumbnails (07 §12.3): a live 160×90 front view of every playing track,
 * drawn on its playing tile, and a poster of each clip that played for 2 s or
 * more, shown dimmed on its stopped tile.
 *
 * A track preview is a `pixels` stream with `tap: 'track'` (01 §10.5) at 15 Hz,
 * rgb565, decimated so a frame stays near 60 k pixels. Pixels are rasterized
 * in the decode worker, not here: the front-view bins (pixel → image cell) are
 * computed once per geometry version from the LXPG positions and posted with
 * `thumb_bins`, and each track stream is switched to thumbnail output with
 * `thumb_stream` as soon as its id is known (and again after it reopens). At
 * most 8 track streams are open at once; tracks that stop playing release
 * theirs.
 *
 * Owner: design agent.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { type StreamLease, type StreamSpec } from '@/net';
import { THUMB_HEIGHT, THUMB_WIDTH, thumbBins } from '@/preview';
import { useEngine } from '@/shell';
import { isLxpgError, parseLxpg } from '@/viewport';

/** At most this many live track previews (07 §12.3). */
export const MAX_THUMB_STREAMS = 8;
/** A clip that played this long leaves a poster. */
export const POSTER_AFTER_MS = 2000;
const RATE_HZ = 15;

/** Decimation so one frame carries ≤ ~60 k pixels (clamped 4…16). */
export function thumbDecimate(len: number): number {
  return Math.min(16, Math.max(4, Math.ceil(len / 60000)));
}

export function trackThumbSpec(track: string, decimate: number): StreamSpec {
  return { kind: 'pixels', rate_hz: RATE_HZ, params: { tap: 'track', track_id: track, decimate, format: 'rgb565' } };
}

function decodeBase64(b64: string): ArrayBuffer {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out.buffer;
}

function blobOf(res: unknown): ArrayBuffer | null {
  if (res instanceof ArrayBuffer) return res;
  if (typeof res === 'object' && res !== null) {
    const r = res as { encoding?: unknown; data?: unknown };
    if (r.encoding === 'base64' && typeof r.data === 'string') return decodeBase64(r.data);
  }
  return null;
}

export interface ClipThumbnails {
  /** Ref callback for the live canvas of a track's playing tile. */
  readonly attach: (track: string, canvas: HTMLCanvasElement | null) => void;
  /** Poster of a clip (`track:slot`), or undefined. */
  readonly poster: (track: string, slot: number) => ImageBitmap | undefined;
  readonly width: number;
  readonly height: number;
}

/** `playing`: track id → playing slot (tracks that play nothing are absent). */
export function useClipThumbnails(playing: ReadonlyMap<string, number>): ClipThumbnails {
  const connection = useEngine().connection;
  const canvases = useRef(new Map<string, HTMLCanvasElement>());
  const [posters, setPosters] = useState<ReadonlyMap<string, ImageBitmap>>(() => new Map());
  const [geom, setGeom] = useState<{ readonly key: string; readonly len: number } | null>(null);

  // Geometry → front-view bins in the decoder (refetched on `stage.layout`).
  useEffect(() => {
    const decoder = connection?.decoder ?? null;
    if (connection === null || decoder === null) return;
    const client = connection.client;
    let disposed = false;
    let lastKey = '';
    const load = (): void => {
      client.request('stage.pixel_geometry', { fields: 'pos' }).then(
        (res) => {
          const buf = disposed ? null : blobOf(res);
          if (buf === null) return;
          const g = parseLxpg(buf);
          if (isLxpgError(g) || g.pos === null) return;
          const key = `${String(g.topoVersion)}:${String(g.geomVersion)}`;
          if (key === lastKey) return;
          lastKey = key;
          const bins = thumbBins(g.pos, g.len, THUMB_WIDTH, THUMB_HEIGHT);
          decoder.post({ t: 'thumb_bins', key, width: THUMB_WIDTH, height: THUMB_HEIGHT, bins }, [bins.buffer]);
          setGeom({ key, len: g.len });
        },
        () => {
          // No stage (or an engine without pixel geometry): tiles keep their plain fill.
        },
      );
    };
    load();
    const unsubTopic = client.subscribe({ topic: 'stage.layout' });
    const unsubNote = client.onNotification((method) => {
      if (method === 'stage.layout') load();
    });
    return () => {
      disposed = true;
      unsubTopic();
      unsubNote();
    };
  }, [connection]);

  // The tracks that get a live stream: playing ones, in a stable order, at most 8.
  const live = useMemo(() => [...playing.keys()].sort().slice(0, MAX_THUMB_STREAMS), [playing]);
  const liveKey = live.join('\u0000');

  useEffect(() => {
    const decoder = connection?.decoder ?? null;
    if (connection === null || decoder === null || geom === null || liveKey === '') return;
    const client = connection.client;
    const decimate = thumbDecimate(geom.len);
    const leases = new Map<string, StreamLease>();
    const specKeys = new Map<string, string>();
    for (const track of liveKey.split('\u0000')) {
      const spec = trackThumbSpec(track, decimate);
      specKeys.set(JSON.stringify(spec.params), track);
      const lease = client.openStream(spec);
      leases.set(track, lease);
      const id = lease.streamId();
      if (id !== null) decoder.post({ t: 'thumb_stream', streamId: id, key: geom.key }, []);
    }
    const trackOfStream = (streamId: number): string | null => {
      for (const [track, lease] of leases) if (lease.streamId() === streamId) return track;
      return null;
    };
    const unsubIds = client.onStreamId((change, spec, streamId) => {
      if (change !== 'opened' || !specKeys.has(JSON.stringify(spec.params))) return;
      decoder.post({ t: 'thumb_stream', streamId, key: geom.key }, []);
    });
    const unsubDecoder = decoder.subscribe((msg) => {
      if (msg.t !== 'thumb') return;
      const track = trackOfStream(msg.streamId);
      const canvas = track === null ? undefined : canvases.current.get(track);
      const ctx = canvas?.getContext('2d') ?? null;
      if (ctx !== null && msg.width === THUMB_WIDTH && msg.height === THUMB_HEIGHT) {
        ctx.putImageData(new ImageData(new Uint8ClampedArray(msg.buffer, 0, msg.length), msg.width, msg.height), 0, 0);
      }
      decoder.post({ t: 'release', streamId: msg.streamId, buffer: msg.buffer }, [msg.buffer]);
    });
    return () => {
      unsubIds();
      unsubDecoder();
      for (const lease of leases.values()) lease.release();
    };
  }, [connection, geom, liveKey]);

  // Posters: a clip that keeps playing for 2 s leaves a snapshot of its live canvas.
  const playingKey = [...playing].map(([t, s]) => `${t}:${String(s)}`).join('\u0000');
  useEffect(() => {
    if (playingKey === '' || typeof createImageBitmap !== 'function') return;
    const timer = setTimeout(() => {
      for (const entry of playingKey.split('\u0000')) {
        const track = entry.slice(0, entry.lastIndexOf(':'));
        const canvas = canvases.current.get(track);
        if (canvas === undefined) continue;
        createImageBitmap(canvas).then(
          (bmp) => {
            setPosters((prev) => {
              const next = new Map(prev);
              next.get(entry)?.close();
              next.set(entry, bmp);
              return next;
            });
          },
          () => {
            // A canvas that never drew (no frame yet) leaves no poster.
          },
        );
      }
    }, POSTER_AFTER_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [playingKey]);

  const attach = useCallback((track: string, canvas: HTMLCanvasElement | null) => {
    if (canvas === null) canvases.current.delete(track);
    else canvases.current.set(track, canvas);
  }, []);
  const poster = useCallback((track: string, slot: number) => posters.get(`${track}:${String(slot)}`), [posters]);
  return useMemo(() => ({ attach, poster, width: THUMB_WIDTH, height: THUMB_HEIGHT }), [attach, poster]);
}
