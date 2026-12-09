/**
 * Clip thumbnails (07 §12.3): a live 160×90 front view of every playing track,
 * drawn on its playing tile, and a poster of each clip that played for 2 s or
 * more, shown dimmed on its stopped tile.
 *
 * A track preview is a `pixels` stream with `tap: 'track'` (01 §10.5) at 15 Hz,
 * rgb565, decimated so a frame stays near 60 k pixels. Pixels are rasterized
 * in the decode worker, not here: the front-view layout (`thumbGeometry`) is
 * computed once per geometry version from the LXPG positions and posted with
 * `thumb_geometry` (the worker frames each track's lit pixels and splats them,
 * `thumbRaster.ts`), and each track stream is switched to thumbnail output with
 * `thumb_stream` as soon as its id is known (and again after it reopens). At
 * most 8 track streams are open at once; tracks that stop playing release
 * theirs.
 *
 * The poster is the most lit frame of the last {@link POSTER_WINDOW_MS}, not whatever the live
 * canvas shows at the 2 s mark: a strobing clip (Neon Garden's "Strobe bars", 4 Hz at 50 % duty)
 * is dark half the time, and a snapshot of its off phase left a black poster (C1 verification
 * §6.1, where the live tile was also caught in its off phase). A clip that stayed dark leaves no
 * poster.
 *
 * Owner: design agent (C1: framing, busy and ended previews by the polish agent).
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { busyMessage, type ManagedStreamLease, type StreamSpec } from '@/net';
import { THUMB_HEIGHT, THUMB_WIDTH, thumbGeometry } from '@/preview';
import { useEngine } from '@/shell';
import { isLxpgError, parseLxpg } from '@/viewport';

/** At most this many live track previews (07 §12.3). */
export const MAX_THUMB_STREAMS = 8;
/** A clip that played this long leaves a poster. */
export const POSTER_AFTER_MS = 2000;
const RATE_HZ = 15;
/** The poster is the most lit frame of this trailing window. */
export const POSTER_WINDOW_MS = 1000;

/**
 * The poster candidate of each track: the most lit thumbnail frame seen in the last
 * {@link POSTER_WINDOW_MS} (a candidate older than that gives way to the next frame, so a clip
 * that changes look leaves a recent poster). Frames are copied only when they become the
 * candidate.
 */
export class PosterFrames {
  readonly #best = new Map<string, { data: Uint8ClampedArray; lit: number; at: number }>();

  /** Offers a frame (`lit`: its lit pixel count; `copy` is called only when it is kept). */
  offer(track: string, lit: number, nowMs: number, copy: () => Uint8ClampedArray): void {
    const cur = this.#best.get(track);
    if (cur !== undefined && nowMs - cur.at <= POSTER_WINDOW_MS && lit < cur.lit) return;
    this.#best.set(track, { data: copy(), lit, at: nowMs });
  }

  /** The poster frame of a track, or null when it has none or it was dark. */
  take(track: string): Uint8ClampedArray | null {
    const cur = this.#best.get(track);
    return cur === undefined || cur.lit === 0 ? null : cur.data;
  }

  /** Forgets a track (it stopped streaming). */
  forget(track: string): void {
    this.#best.delete(track);
  }
}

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

/**
 * Why a playing track has no live preview: the engine refused the tap (`busy`,
 * with its message naming what is in use; A2 deviation 11) or ended it
 * (`ended`, e.g. the track was removed; deviation 12). Neither is retried.
 */
export interface ThumbStatus {
  readonly kind: 'busy' | 'ended';
  readonly message: string;
}

const BUSY_FALLBACK = 'The engine has no free preview for this track right now.';

export interface ClipThumbnails {
  /** Ref callback for the live canvas of a track's playing tile. */
  readonly attach: (track: string, canvas: HTMLCanvasElement | null) => void;
  /** Poster of a clip (`track:slot`), or undefined. */
  readonly poster: (track: string, slot: number) => ImageBitmap | undefined;
  /** Why a playing track shows no live preview, or undefined while it streams. */
  readonly status: (track: string) => ThumbStatus | undefined;
  readonly width: number;
  readonly height: number;
}

/** `playing`: track id → playing slot (tracks that play nothing are absent). */
export function useClipThumbnails(playing: ReadonlyMap<string, number>): ClipThumbnails {
  const connection = useEngine().connection;
  const canvases = useRef(new Map<string, HTMLCanvasElement>());
  const posterFrames = useRef(new PosterFrames());
  const [posters, setPosters] = useState<ReadonlyMap<string, ImageBitmap>>(() => new Map());
  const [geom, setGeom] = useState<{ readonly key: string; readonly len: number } | null>(null);
  const [statuses, setStatuses] = useState<ReadonlyMap<string, ThumbStatus>>(() => new Map());

  // Geometry → front-view layout in the decoder (refetched on `stage.layout`).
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
          const layout = thumbGeometry(g.pos, g.len);
          decoder.post(
            {
              t: 'thumb_geometry',
              key,
              width: THUMB_WIDTH,
              height: THUMB_HEIGHT,
              uv: layout.uv,
              extentU: layout.extentU,
              extentV: layout.extentV,
              spacing: layout.spacing,
            },
            [layout.uv.buffer],
          );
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
    const frames = posterFrames.current;
    const decimate = thumbDecimate(geom.len);
    const leases = new Map<string, ManagedStreamLease>();
    const specKeys = new Map<string, string>();
    const tracks = liveKey.split('\u0000');
    const setStatus = (track: string, status: ThumbStatus | null): void => {
      setStatuses((prev) => {
        if (status === null ? !prev.has(track) : prev.get(track)?.message === status.message) return prev;
        const next = new Map(prev);
        if (status === null) next.delete(track);
        else next.set(track, status);
        return next;
      });
    };
    // A (re)started set of previews starts without the old refusals.
    for (const track of tracks) setStatus(track, null);
    const unsubEnded: (() => void)[] = [];
    for (const track of tracks) {
      const spec = trackThumbSpec(track, decimate);
      specKeys.set(JSON.stringify(spec.params), track);
      const lease = client.openStream(spec);
      leases.set(track, lease);
      unsubEnded.push(
        lease.onEnded((end) => {
          setStatus(track, { kind: 'ended', message: end.message });
        }),
      );
      const id = lease.streamId();
      if (id !== null) decoder.post({ t: 'thumb_stream', streamId: id, key: geom.key }, []);
    }
    const unsubErrors = client.onStreamError((spec, err) => {
      const track = specKeys.get(JSON.stringify(spec.params));
      if (track === undefined) return;
      setStatus(track, { kind: 'busy', message: busyMessage(err) ?? BUSY_FALLBACK });
    });
    const trackOfStream = (streamId: number): string | null => {
      for (const [track, lease] of leases) if (lease.streamId() === streamId) return track;
      return null;
    };
    const unsubIds = client.onStreamId((change, spec, streamId) => {
      const track = specKeys.get(JSON.stringify(spec.params));
      if (change !== 'opened' || track === undefined) return;
      decoder.post({ t: 'thumb_stream', streamId, key: geom.key }, []);
      setStatus(track, null);
    });
    const unsubDecoder = decoder.subscribe((msg) => {
      if (msg.t !== 'thumb') return;
      const track = trackOfStream(msg.streamId);
      if (track !== null && msg.width === THUMB_WIDTH && msg.height === THUMB_HEIGHT) {
        const pixels = new Uint8ClampedArray(msg.buffer, 0, msg.length);
        canvases.current
          .get(track)
          ?.getContext('2d')
          ?.putImageData(new ImageData(pixels, msg.width, msg.height), 0, 0);
        frames.offer(track, msg.lit, performance.now(), () => pixels.slice());
      }
      decoder.post({ t: 'release', streamId: msg.streamId, buffer: msg.buffer }, [msg.buffer]);
    });
    return () => {
      unsubIds();
      unsubErrors();
      for (const u of unsubEnded) u();
      unsubDecoder();
      for (const lease of leases.values()) lease.release();
      for (const track of tracks) frames.forget(track);
    };
  }, [connection, geom, liveKey]);

  // Posters: a clip that keeps playing for 2 s leaves its most lit recent frame (PosterFrames).
  const playingKey = [...playing].map(([t, s]) => `${t}:${String(s)}`).join('\u0000');
  useEffect(() => {
    if (playingKey === '' || typeof createImageBitmap !== 'function') return;
    const frames = posterFrames.current;
    const timer = setTimeout(() => {
      for (const entry of playingKey.split('\u0000')) {
        const track = entry.slice(0, entry.lastIndexOf(':'));
        const data = frames.take(track);
        // No lit frame yet (a dark clip, or no frame at all) leaves no poster.
        if (data === null) continue;
        createImageBitmap(new ImageData(new Uint8ClampedArray(data), THUMB_WIDTH, THUMB_HEIGHT)).then(
          (bmp) => {
            setPosters((prev) => {
              const next = new Map(prev);
              next.get(entry)?.close();
              next.set(entry, bmp);
              return next;
            });
          },
          () => {
            // The bitmap could not be made: the tile keeps its plain fill.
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
  const status = useCallback((track: string) => statuses.get(track), [statuses]);
  return useMemo(
    () => ({ attach, poster, status, width: THUMB_WIDTH, height: THUMB_HEIGHT }),
    [attach, poster, status],
  );
}
