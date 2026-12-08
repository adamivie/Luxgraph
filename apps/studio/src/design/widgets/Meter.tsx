import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';

import { parseColor } from '../color';
import { tokens } from '../tokens';
import * as css from './meter.css';
import { litSegments, type MeterReading, PeakHold, segmentLayout } from './meterMath';
import { cx, flag } from './types';

/** Live meter data, sampled once per animation frame (LiveBus `meters`, 07 §4.6). */
export type MeterSource = (nowMs: number) => MeterReading;

export interface MeterProps {
  /** Accessible name ("Roof level"). */
  readonly label: string;
  /** Static reading (synthetic / snapshot). Ignored when `source` is given. */
  readonly mean?: number;
  readonly peak?: number;
  /** Live reading per frame; drawn on a canvas without React re-renders. */
  readonly source?: MeterSource | null;
  /** Bar colour (track colour). Default `state.ok`. */
  readonly color?: string;
  readonly orientation?: 'vertical' | 'horizontal';
  /** Length along the axis and thickness, CSS px. */
  readonly length?: number;
  readonly thickness?: number;
  /** Power / output limiting engaged (07 §7.3 limiting overlay). */
  readonly limiting?: boolean;
  /**
   * The data is stale (engine disconnected, 07 §4.2): the bar freezes at its
   * last reading and is hatched; the accessible name says so.
   */
  readonly stale?: boolean;
  /** Clock for the peak hold (tests); default `performance.now`. */
  readonly now?: () => number;
  readonly className?: string;
}

const rgba = (hex: string, a: number): string => {
  const [r, g, b] = parseColor(hex).rgb.map((c) => Math.round(c * 255));
  return `rgba(${String(r)}, ${String(g)}, ${String(b)}, ${a.toFixed(3)})`;
};

interface Palette {
  readonly lit: string;
  readonly glow: (g: number) => string;
  readonly off: string;
  readonly peak: string;
}

/**
 * Draws one frame: unlit segments, lit segments up to the mean with the glow
 * recipe as an additive blur (07 §7.4 canvas sprites), the held peak hairline.
 */
export function drawMeter(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  dpr: number,
  vertical: boolean,
  mean: number,
  peak: number,
  palette: Palette,
  lowFx: boolean,
): void {
  ctx.clearRect(0, 0, width, height);
  const length = vertical ? height : width;
  const layout = segmentLayout(length, dpr);
  const lit = litSegments(mean, layout.count);
  const rect = (i: number): [number, number, number, number] =>
    vertical
      ? [0, height - i * layout.pitch - layout.size, width, layout.size]
      : [i * layout.pitch, 0, layout.size, height];
  ctx.fillStyle = palette.off;
  for (let i = lit; i < layout.count; i += 1) ctx.fillRect(...rect(i));
  if (lit > 0) {
    ctx.save();
    ctx.fillStyle = palette.lit;
    ctx.shadowColor = palette.glow(Math.max(tokens.glow.level.idle, mean));
    ctx.shadowBlur = (lowFx ? tokens.glow.lowFx.radiusPx : tokens.glow.radiusPx.sm) * dpr;
    for (let i = 0; i < lit; i += 1) ctx.fillRect(...rect(i));
    ctx.restore();
  }
  if (peak > 0) {
    const pos = Math.round(Math.min(1, peak) * (length - dpr));
    ctx.fillStyle = palette.peak;
    if (vertical) ctx.fillRect(0, height - pos - dpr, width, dpr);
    else ctx.fillRect(pos, 0, dpr, height);
  }
}

/**
 * Level meter (07 §7.3): canvas-drawn segmented glow bar in an inset well, mean
 * as the solid bar, peak as a hairline with a 1.5 s hold, limiting overlay.
 */
export function Meter({
  label,
  mean = 0,
  peak,
  source,
  color = tokens.color.state.ok,
  orientation = 'vertical',
  length = 120,
  thickness = 6,
  limiting = false,
  stale = false,
  now = () => performance.now(),
  className,
}: MeterProps) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const rootRef = useRef<HTMLSpanElement>(null);
  const hold = useRef(new PeakHold());
  const latest = useRef({ source, mean, peak, now, stale });
  useLayoutEffect(() => {
    latest.current = { source, mean, peak, now, stale };
  });
  const vertical = orientation === 'vertical';
  const palette: Palette = useMemo(
    () => ({
      lit: color,
      glow: (g: number) => rgba(color, tokens.glow.layerAlpha.sm * g),
      off: tokens.color.led.off,
      peak: tokens.color.text.primary,
    }),
    [color],
  );
  const live = source !== null && source !== undefined;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas === null) return undefined;
    const ctx = canvas.getContext('2d');
    if (ctx === null) return undefined;
    const dpr = Math.max(1, Math.round(globalThis.devicePixelRatio || 1));
    const w = Math.round((vertical ? thickness : length) * dpr);
    const h = Math.round((vertical ? length : thickness) * dpr);
    if (canvas.width !== w) canvas.width = w;
    if (canvas.height !== h) canvas.height = h;
    const lowFx = document.documentElement.getAttribute('data-fx') === 'low';
    let frame = 0;
    let lastKey = '';
    let lastLevel = '';
    const paint = (t: number): void => {
      const cur = latest.current;
      // Stale data freezes: the last frame stays (and the peak hold does not decay).
      if (cur.stale && lastKey !== '') return;
      const reading = cur.source ? cur.source(t) : { mean: cur.mean, peak: cur.peak ?? cur.mean };
      const heldPeak = cur.source || cur.peak === undefined ? hold.current.update(reading.peak, t) : reading.peak;
      // Only repaint when something visible changed (frozen data → identical frames, VD-4).
      const key = `${reading.mean.toFixed(4)}|${heldPeak.toFixed(4)}`;
      if (key !== lastKey) {
        lastKey = key;
        drawMeter(ctx, w, h, dpr, vertical, reading.mean, heldPeak, palette, lowFx);
        // The current level as data (tests, automation): written without a React render, and
        // only when it changes (a peak-hold decay alone writes nothing to the DOM, VD-4).
        const level = reading.mean.toFixed(3);
        if (level !== lastLevel) {
          lastLevel = level;
          rootRef.current?.setAttribute('data-level', level);
        }
      }
    };
    if (!live) {
      paint(latest.current.now());
      return undefined;
    }
    const loop = (t: number): void => {
      paint(t);
      frame = requestAnimationFrame(loop);
    };
    frame = requestAnimationFrame(loop);
    return () => {
      cancelAnimationFrame(frame);
    };
  }, [live, mean, peak, vertical, length, thickness, palette]);

  const percent = Math.round(Math.min(1, Math.max(0, mean)) * 100);
  return (
    <span
      ref={rootRef}
      className={cx(css.root, className)}
      style={{
        width: `${String((vertical ? thickness : length) + 4)}px`,
        height: `${String((vertical ? length : thickness) + 4)}px`,
      }}
      data-limiting={flag(limiting)}
      data-stale={flag(stale)}
      data-orientation={orientation}
      {...(live
        ? {
            role: 'img',
            'aria-label': `${label} meter${limiting ? ', limiting' : ''}${stale ? ', stale (not connected)' : ''}`,
          }
        : {
            role: 'meter',
            'aria-label': label,
            'aria-valuemin': 0,
            'aria-valuemax': 100,
            'aria-valuenow': percent,
            'aria-valuetext': `${String(percent)} percent${limiting ? ', limiting' : ''}`,
          })}
    >
      <canvas ref={canvasRef} className={css.canvas} aria-hidden="true" />
      {limiting && (
        <span className={css.limiting} aria-hidden="true">
          LIM
        </span>
      )}
    </span>
  );
}
