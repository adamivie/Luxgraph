/**
 * Pieces shared by the Perform strips: fader travel that fills its slot, the
 * strip chip's live glow, and the strip meter.
 *
 * Owner: design agent.
 */

import { type RefObject, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useStore } from 'zustand';

import { type GlowSource, Meter, type MeterSource, parseColor, rgbToLinear } from '@/design';
import { mixerPaths } from '@/model';
import { type ParamPath } from '@/net';
import { useServices, useSync } from '@/shell';

import * as css from './perform.css';

export const percent = (v: number): string => `${String(Math.round(v * 100))}%`;
export const gain = (v: number): string => `×${v.toFixed(2)}`;

const FADER_MIN = 110;
const FADER_MAX = 480;
const FADER_TEXT = 52;
export const FADER_DEFAULT = 170;

/**
 * Fader travel that fills its slot (a long throw is also finer control);
 * re-measures on resize. Without layout (jsdom, height 0) it keeps the default.
 */
export function useFaderLength(): [RefObject<HTMLDivElement | null>, number] {
  const ref = useRef<HTMLDivElement>(null);
  const [length, setLength] = useState(FADER_DEFAULT);
  useLayoutEffect(() => {
    const el = ref.current;
    if (el === null) return undefined;
    const measure = (): void => {
      const h = el.clientHeight;
      if (h <= 0) return;
      setLength(Math.round(Math.min(FADER_MAX, Math.max(FADER_MIN, h - FADER_TEXT))));
    };
    measure();
    if (typeof ResizeObserver !== 'function') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, []);
  return [ref, length];
}

export interface StripGlowInput {
  readonly color: string;
  readonly mute: boolean;
  readonly opacity: number;
  readonly intensity: number;
  readonly master: number;
  /** Live parameters of a track strip; buses have none (document values only). */
  readonly trackId?: string;
}

/**
 * The strip chip glows with what the engine mixes (07 §7.4: glow is engine
 * data): the LiveBus readback of opacity × intensity × master, sampled per
 * frame; document values until the engine publishes; dark while muted;
 * hatched (stale) while the connection is not live.
 */
export function useStripGlow({ color, mute, opacity, intensity, master, trackId }: StripGlowInput): GlowSource {
  const sync = useSync();
  const live = useStore(useServices().store, (s) => s.conn.state.kind === 'live');
  const linear = useMemo(() => rgbToLinear(parseColor(color).rgb), [color]);
  return useCallback<GlowSource>(() => {
    const read = (p: ParamPath | null, fallback: number): number => {
      if (p === null || sync === null) return fallback;
      const v = sync.bus.readPath(p);
      return Number.isFinite(v) ? v : fallback;
    };
    const o = read(trackId === undefined ? null : mixerPaths.trackParam(trackId, 'opacity'), opacity);
    const i = read(trackId === undefined ? null : mixerPaths.trackParam(trackId, 'intensity'), intensity);
    const g = mute ? 0 : o * Math.min(1, i) * read(mixerPaths.masterIntensityParam, master);
    return { color: linear, intensity: Math.min(1, Math.max(0, g)), stale: !live };
  }, [sync, live, linear, trackId, mute, opacity, intensity, master]);
}

/** A strip's meter in its inset well (hidden when the engine serves no meters). */
export function StripMeter({
  label,
  source,
  color,
  length,
  stale = false,
}: {
  readonly label: string;
  readonly source: MeterSource;
  readonly color: string;
  readonly length: number;
  /** Not connected: frozen and hatched (07 §4.2). */
  readonly stale?: boolean;
}) {
  return (
    <div className={css.meterWell}>
      <Meter label={label} source={source} color={color} length={length} thickness={6} stale={stale} />
    </div>
  );
}
