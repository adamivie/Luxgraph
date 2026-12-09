/**
 * The live thumbnail slot of a node card (07 §8.6, VD-5): a `<canvas>`
 * showing the bloomed tap image from the `ThumbnailCache`, redrawn
 * imperatively on cache updates (not via React props, 07 §8.1); a paused tap
 * shows the last bitmap greyed 30 % with the paused glyph; scalar outputs show
 * a swatch and a sparkline from the scalar tap. A node refused by a full
 * engine (all 8 tap slots busy) shows the "busy" chip and is retried by the
 * scheduler. `role="img"` with "{node} preview[, paused]".
 *
 * Greying is done on the pixels (no CSS filter), so it costs nothing per
 * frame and the paused look is identical in every browser.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

import { STATE_GLYPHS, tokens } from '@/design';
import { type EntityId, linearToSrgb } from '@/model';
import { useServices } from '@/shell';

import * as css from '../panels/graphPanels.css';
import { type ThumbnailEntry } from './thumbnailCache';
import { stallDetail, stallText, useTapStall } from './tapStall';
import { BUSY_FALLBACK, tapHubFor } from './useNodeTaps';

export interface NodeThumbnailProps {
  readonly node: EntityId;
  readonly label: string;
  readonly w: number;
  readonly h: number;
  readonly kind: 'thumb' | 'scalar';
}

/** How much a paused thumbnail is greyed (07 §8.6). */
export const PAUSED_GREY = 0.3;
const PAUSED_GLYPH = '❚❚';

/** Blends RGBA8 pixels `amount` toward their luma (in place). */
export function greyPixels(data: Uint8ClampedArray, amount: number): void {
  for (let i = 0; i + 3 < data.length; i += 4) {
    const r = data[i] ?? 0;
    const g = data[i + 1] ?? 0;
    const b = data[i + 2] ?? 0;
    const y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    data[i] = r + (y - r) * amount;
    data[i + 1] = g + (y - g) * amount;
    data[i + 2] = b + (y - b) * amount;
  }
}

/** Letterboxed rect of a `sw × sh` image inside `dw × dh`. */
export function containRect(sw: number, sh: number, dw: number, dh: number): readonly [number, number, number, number] {
  if (sw <= 0 || sh <= 0) return [0, 0, dw, dh];
  const s = Math.min(dw / sw, dh / sh);
  const w = sw * s;
  const h = sh * s;
  return [(dw - w) / 2, (dh - h) / 2, w, h];
}

function hex(v: number): string {
  return Math.round(Math.min(1, Math.max(0, linearToSrgb(v))) * 255)
    .toString(16)
    .padStart(2, '0');
}

function draw(
  canvas: HTMLCanvasElement,
  entry: ThumbnailEntry | undefined,
  history: readonly number[],
  paused: boolean,
): void {
  const ctx = canvas.getContext('2d');
  if (ctx === null) return;
  const { width: w, height: h } = canvas;
  ctx.clearRect(0, 0, w, h);
  if (entry === undefined) return;
  if (entry.bitmap !== null) {
    const [x, y, dw, dh] = containRect(entry.bitmap.width, entry.bitmap.height, w, h);
    ctx.drawImage(entry.bitmap, x, y, dw, dh);
  } else if (entry.scalar !== null) {
    const [r, g, b] = entry.scalar;
    const side = Math.min(h, w / 3);
    ctx.fillStyle = `#${hex(r)}${hex(g)}${hex(b)}`;
    ctx.fillRect(0, (h - side) / 2, side, side);
    if (history.length > 1) {
      const lo = Math.min(...history);
      const hi = Math.max(...history);
      const span = hi - lo || 1;
      const x0 = side + 6;
      const pw = w - x0 - 2;
      ctx.strokeStyle = tokens.color.accent.ui;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      history.forEach((v, i) => {
        const x = x0 + (i / (history.length - 1)) * pw;
        const y = h - 3 - ((v - lo) / span) * (h - 6);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      });
      ctx.stroke();
    }
  }
  if (paused) {
    const img = ctx.getImageData(0, 0, w, h);
    greyPixels(img.data, PAUSED_GREY);
    ctx.putImageData(img, 0, 0);
  }
}

const noSubscription = (): (() => void) => () => undefined;

export function NodeThumbnail({ node, label, w, h, kind }: NodeThumbnailProps): ReactElement {
  const hub = tapHubFor(useServices());
  const state = useSyncExternalStore(hub.subscribe, hub.getSnapshot, hub.getSnapshot);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const key = hub.nodeKey(node);
  // Whether the cache holds anything for this node: the `<canvas>` is only mounted then. An empty
  // canvas still is a composited layer that the compositor re-uploads on every pan/zoom frame, and
  // a big graph has dozens of thumbnail slots on screen (B2 doc §6).
  const subscribeKey = useCallback(
    (fn: () => void) => (key === null ? noSubscription() : state.cache.subscribe(key, fn)),
    [state.cache, key],
  );
  const hasEntry = useSyncExternalStore(
    subscribeKey,
    () => key !== null && state.cache.get(key) !== undefined,
    () => key !== null && state.cache.get(key) !== undefined,
  );
  const live = state.open.has(node);
  const busy = state.busy.has(node);
  const busyReason = state.busyReason.get(node) ?? BUSY_FALLBACK;
  const stall = useTapStall(node);
  const entry = key === null ? undefined : state.cache.get(key);
  const paused = entry !== undefined && (!live || !entry.live);
  const dpr = typeof window === 'undefined' ? 1 : Math.min(2, window.devicePixelRatio || 1);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas === null || key === null || !hasEntry) return;
    const redraw = (): void => {
      const e = state.cache.get(key);
      draw(canvas, e, kind === 'scalar' ? state.cache.history(key) : [], e !== undefined && (!live || !e.live));
    };
    redraw();
    return state.cache.subscribe(key, redraw);
  }, [state.cache, key, kind, live, hasEntry]);

  const name = `${label} preview${paused ? ', paused' : ''}${busy ? `, engine busy: ${busyReason}` : ''}${
    stall === null ? '' : `, ${stallDetail(stall)}`
  }`;
  return (
    <span
      className={css.thumb}
      style={{ width: w, height: h }}
      role="img"
      aria-label={name}
      data-thumb-state={live ? 'live' : paused ? 'paused' : 'empty'}
      data-thumb-stall={stall ?? undefined}
    >
      {hasEntry ? (
        <canvas
          ref={canvasRef}
          className={css.thumbCanvas}
          width={Math.round(w * dpr)}
          height={Math.round(h * dpr)}
          aria-hidden="true"
        />
      ) : (
        <span className={css.thumbEmpty} aria-hidden="true" />
      )}
      {paused && (
        <span className={css.thumbPaused} aria-hidden="true">
          {PAUSED_GLYPH}
        </span>
      )}
      {stall !== null && (
        <span className={css.thumbStalled} aria-hidden="true" title={stallDetail(stall)}>
          {stallText(stall)}
        </span>
      )}
      {busy && (
        <span className={css.thumbBusy} aria-hidden="true" title={busyReason}>
          {STATE_GLYPHS.queued} busy
        </span>
      )}
    </span>
  );
}
