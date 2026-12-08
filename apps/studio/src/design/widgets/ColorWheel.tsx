import { type KeyboardEvent, type PointerEvent, useEffect, useMemo, useRef } from 'react';

import { linearToRgb, type Oklch, oklchToRgb, rgbToLinear, rgbToOklch } from '../color';
import * as css from './colorWheel.css';
import { Slider } from './Slider';
import { cx, inlineVars } from './types';
import { ValueField } from './ValueField';

/** Linear RGBW (engine `Color`), HDR: channels may exceed 1. */
export type Rgbw = readonly [r: number, g: number, b: number, w: number];

export interface ColorWheelProps {
  /** Accessible name of the picker group. */
  readonly label: string;
  readonly value: Rgbw;
  /** Upper bound of each channel (the engine's HDR range). */
  readonly max: number;
  /** Alpha of the param (shown, not edited: the engine keeps it from the descriptor). */
  readonly alpha?: number;
  readonly onChange: (value: Rgbw) => void;
  readonly onGestureStart?: () => void;
  readonly onGestureEnd?: (committed: boolean) => void;
  readonly disabled?: boolean;
  readonly className?: string;
}

/** Chroma at the wheel rim (covers the sRGB gamut at every hue). */
export const WHEEL_MAX_CHROMA = 0.37;
const WHEEL_PX = 112;
const HUE_KEY_DEG = 5;
const CHROMA_KEY = 0.01;

const CHANNELS = ['R', 'G', 'B', 'W'] as const;

/** Splits a linear HDR colour into its gain (≥ 1) and the in-gamut OKLCh of the rest. */
export function toWheel(value: Rgbw): { readonly gain: number; readonly lch: Oklch } {
  const gain = Math.max(1, value[0], value[1], value[2]);
  const lin = [value[0] / gain, value[1] / gain, value[2] / gain] as const;
  return { gain, lch: rgbToOklch(linearToRgb([Math.max(0, lin[0]), Math.max(0, lin[1]), Math.max(0, lin[2])])) };
}

/** Linear RGBW of a wheel position (gain and W kept). */
export function fromWheel(lch: Oklch, gain: number, w: number, max: number): Rgbw {
  const lin = rgbToLinear(oklchToRgb(lch));
  const ch = (v: number): number => Math.min(max, Math.max(0, v * gain));
  return [ch(lin[0]), ch(lin[1]), ch(lin[2]), w];
}

function noop(): void {
  /* optional gesture callback */
}

function fmt2(v: number): string {
  return v.toFixed(2);
}

/**
 * Colour picker for linear RGBW params (07 §8.7 `color`): an OKLCh
 * hue × chroma wheel at the colour's lightness, a lightness slider, and the
 * exact linear R G B W values (0…`max`, HDR above 1). The wheel keeps the
 * colour's gain, so an HDR colour stays as bright while its hue changes.
 * Keyboard: on the wheel ←/→ hue, ↑/↓ chroma; every value field is a
 * spinbutton. No channel is capped below `max`.
 */
export function ColorWheel({
  label,
  value,
  max,
  alpha,
  onChange,
  onGestureStart = noop,
  onGestureEnd = noop,
  disabled = false,
  className,
}: ColorWheelProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const dragging = useRef(false);
  const { gain, lch } = useMemo(() => toWheel(value), [value]);
  const lightness = Math.round(lch.l * 100) / 100;

  // Wheel image at the current lightness (redrawn when it changes by ≥ 0.01).
  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext('2d') ?? null;
    if (canvas === null || ctx === null) return;
    const img = ctx.createImageData(WHEEL_PX, WHEEL_PX);
    const c = WHEEL_PX / 2;
    for (let y = 0; y < WHEEL_PX; y += 1) {
      for (let x = 0; x < WHEEL_PX; x += 1) {
        const dx = x + 0.5 - c;
        const dy = y + 0.5 - c;
        const r = Math.hypot(dx, dy) / c;
        if (r > 1) continue;
        const h = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
        const rgb = oklchToRgb({ l: Math.max(0.05, lightness), c: r * WHEEL_MAX_CHROMA, h });
        const i = (y * WHEEL_PX + x) * 4;
        img.data[i] = Math.round(rgb[0] * 255);
        img.data[i + 1] = Math.round(rgb[1] * 255);
        img.data[i + 2] = Math.round(rgb[2] * 255);
        img.data[i + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
  }, [lightness]);

  const setLch = (next: Oklch): void => {
    onChange(fromWheel(next, gain, value[3], max));
  };

  const fromPointer = (e: PointerEvent<HTMLDivElement>): void => {
    const r = e.currentTarget.getBoundingClientRect();
    const dx = e.clientX - (r.left + r.width / 2);
    const dy = e.clientY - (r.top + r.height / 2);
    const rr = Math.min(1, Math.hypot(dx, dy) / (r.width / 2));
    const h = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
    setLch({ l: lch.l, c: rr * WHEEL_MAX_CHROMA, h });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    if (disabled) return;
    let next: Oklch | null = null;
    if (e.key === 'ArrowLeft') next = { ...lch, h: (lch.h - HUE_KEY_DEG + 360) % 360 };
    else if (e.key === 'ArrowRight') next = { ...lch, h: (lch.h + HUE_KEY_DEG) % 360 };
    else if (e.key === 'ArrowUp') next = { ...lch, c: Math.min(WHEEL_MAX_CHROMA, lch.c + CHROMA_KEY) };
    else if (e.key === 'ArrowDown') next = { ...lch, c: Math.max(0, lch.c - CHROMA_KEY) };
    if (next === null) return;
    e.preventDefault();
    onGestureStart();
    setLch(next);
    onGestureEnd(true);
  };

  const rad = (lch.h * Math.PI) / 180;
  const rr = Math.min(1, lch.c / WHEEL_MAX_CHROMA) * 50;
  const thumb = inlineVars([
    [css.thumbX, `${String(50 + rr * Math.sin(rad))}%`],
    [css.thumbY, `${String(50 - rr * Math.cos(rad))}%`],
  ]);

  return (
    <div className={cx(css.root, className)} role="group" aria-label={label} data-disabled={disabled || undefined}>
      <div
        className={css.wheel}
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-label={`${label} hue and chroma`}
        aria-valuemin={0}
        aria-valuemax={360}
        aria-valuenow={Math.round(lch.h)}
        aria-valuetext={`hue ${String(Math.round(lch.h))}°, chroma ${lch.c.toFixed(2)}`}
        aria-disabled={disabled || undefined}
        onKeyDown={onKeyDown}
        onPointerDown={(e) => {
          if (disabled || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          dragging.current = true;
          onGestureStart();
          fromPointer(e);
        }}
        onPointerMove={(e) => {
          if (dragging.current) fromPointer(e);
        }}
        onPointerUp={() => {
          if (!dragging.current) return;
          dragging.current = false;
          onGestureEnd(true);
        }}
        onPointerCancel={() => {
          if (!dragging.current) return;
          dragging.current = false;
          onGestureEnd(false);
        }}
      >
        <canvas ref={canvasRef} className={css.canvas} width={WHEEL_PX} height={WHEEL_PX} aria-hidden="true" />
        <span className={css.thumb} style={thumb} aria-hidden="true" />
      </div>
      <Slider
        label="Lightness"
        value={lch.l}
        min={0}
        max={1}
        step={0.01}
        format={fmt2}
        disabled={disabled}
        onGestureStart={onGestureStart}
        onChange={(l) => {
          setLch({ ...lch, l });
        }}
        onCommit={() => {
          onGestureEnd(true);
        }}
      />
      <div className={css.channels}>
        {CHANNELS.map((ch, i) => (
          <ValueField
            key={ch}
            label={`${label} ${ch}`}
            value={value[i] ?? 0}
            min={0}
            max={max}
            step={0.01}
            decimals={2}
            disabled={disabled}
            onGestureStart={onGestureStart}
            onGestureEnd={onGestureEnd}
            onChange={(v) => {
              const next: [number, number, number, number] = [value[0], value[1], value[2], value[3]];
              next[i] = v;
              onChange(next);
            }}
          />
        ))}
      </div>
      <div className={css.legend} aria-hidden="true">
        {CHANNELS.map((ch) => (
          <span key={ch}>{ch}</span>
        ))}
      </div>
      {alpha !== undefined && <span className={css.note}>α {alpha.toFixed(2)} (from the node type)</span>}
    </div>
  );
}
