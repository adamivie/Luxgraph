/**
 * Buffer preview (B5 `stage.buffer_map`, 03 §9, M1c-A2 W10): the buffer a
 * prop, group or subprop renders into, drawn as a w × h dot grid whose dots
 * are coloured by pixel order (first red → last violet), with the size
 * readout. Refetched when the target, its style or the stage layout changes.
 * An engine without B5 shows why the preview is missing.
 *
 * Owner: stage agent.
 */

import { type ReactNode, useEffect, useRef, useState } from 'react';

import { oklchToRgb, tokens, toHex } from '@/design';
import { type BufferMap, type BufferMapTarget, decodeLxbm, isLxbmError } from '@/model';
import { LuxRpcError } from '@/net';
import { useServices } from '@/shell';

import * as css from './stage.css';

const VIEW_W = 240;
const VIEW_H = 120;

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

/** Dot geometry for a `w × h` buffer inside the preview box: cell size and origin. */
export function bufferGrid(
  w: number,
  h: number,
  boxW = VIEW_W,
  boxH = VIEW_H,
): { cell: number; ox: number; oy: number } {
  const cell = Math.max(1, Math.min(boxW / Math.max(1, w), boxH / Math.max(1, h)));
  return { cell, ox: (boxW - cell * w) / 2, oy: (boxH - cell * h) / 2 };
}

/** Dot colour by pixel order: a hue ramp from red (first) to violet (last), equal lightness (OKLCh). */
export function orderColor(i: number, n: number): string {
  return toHex(oklchToRgb({ l: 0.72, c: 0.15, h: (29 + (300 * i) / Math.max(1, n - 1)) % 360 }));
}

function draw(canvas: HTMLCanvasElement, m: BufferMap): void {
  const ctx = canvas.getContext('2d');
  if (ctx === null) return;
  ctx.clearRect(0, 0, VIEW_W, VIEW_H);
  const { cell, ox, oy } = bufferGrid(m.w, m.h);
  const r = Math.max(0.5, cell * 0.35);
  ctx.fillStyle = tokens.color.border.faint;
  // Empty cells first (faint), then members in order.
  if (m.w * m.h <= 20_000)
    for (let y = 0; y < m.h; y += 1)
      for (let x = 0; x < m.w; x += 1) ctx.fillRect(ox + (x + 0.5) * cell - 0.5, oy + (y + 0.5) * cell - 0.5, 1, 1);
  const n = m.pixel.length;
  for (let i = 0; i < n; i += 1) {
    ctx.fillStyle = orderColor(i, n);
    ctx.beginPath();
    ctx.arc(ox + ((m.x[i] ?? 0) + 0.5) * cell, oy + ((m.y[i] ?? 0) + 0.5) * cell, r, 0, Math.PI * 2);
    ctx.fill();
  }
}

/** `version`: anything that changes when the buffer may change (serialised, never sent). */
export function BufferMapView({
  target,
  version,
}: {
  readonly target: BufferMapTarget;
  readonly version: unknown;
}): ReactNode {
  const services = useServices();
  const ref = useRef<HTMLCanvasElement>(null);
  const [state, setState] = useState<
    | { readonly k: 'loading' }
    | { readonly k: 'ok'; readonly map: BufferMap }
    | { readonly k: 'none'; readonly why: string }
  >({ k: 'loading' });
  const [layout, setLayout] = useState(0);
  const targetKey = JSON.stringify(target);
  const versionKey = JSON.stringify(version);

  useEffect(() => {
    const client = services.host.connection?.client;
    if (client === undefined) return;
    const unsubTopic = client.subscribe({ topic: 'stage.layout' });
    const unsubNote = client.onNotification((method) => {
      if (method === 'stage.layout') setLayout((n) => n + 1);
    });
    return () => {
      unsubTopic();
      unsubNote();
    };
  }, [services]);

  useEffect(() => {
    const client = services.host.connection?.client;
    if (client === undefined) return;
    let live = true;
    const t = JSON.parse(targetKey) as BufferMapTarget;
    client.request('stage.buffer_map', { target: t }).then(
      (res) => {
        if (!live) return;
        const buf = blobOf(res);
        const m = buf === null ? null : decodeLxbm(buf);
        if (m === null || isLxbmError(m))
          setState({ k: 'none', why: 'The engine sent a buffer map this Studio cannot read.' });
        else setState({ k: 'ok', map: m });
      },
      (err: unknown) => {
        if (!live) return;
        setState({
          k: 'none',
          why:
            err instanceof LuxRpcError && err.kind === 'MethodNotFound'
              ? 'This engine does not preview buffers yet.'
              : err instanceof Error
                ? err.message
                : 'No buffer.',
        });
      },
    );
    return () => {
      live = false;
    };
  }, [services, targetKey, versionKey, layout]);

  useEffect(() => {
    if (state.k === 'ok' && ref.current !== null) draw(ref.current, state.map);
  }, [state]);

  return (
    <div className={css.bufferMap}>
      {state.k === 'ok' ? (
        <>
          <canvas
            ref={ref}
            className={css.bufferCanvas}
            width={VIEW_W}
            height={VIEW_H}
            role="img"
            aria-label={`Buffer ${String(state.map.w)} × ${String(state.map.h)}, ${String(state.map.pixel.length)} pixels, coloured by pixel order`}
          />
          <span className={css.muted} data-testid="buffer-size">
            {state.map.w} × {state.map.h} · {state.map.pixel.length} px
          </span>
        </>
      ) : (
        <span className={css.muted}>{state.k === 'loading' ? 'Loading buffer…' : state.why}</span>
      )}
    </div>
  );
}
