/**
 * Wiring picture (09 C.4): the prop's pixels in wire order as a polyline from
 * the data-in end (green dot) to the far end (red dot), the walked node ringed.
 * Uses the loaded pixel positions when the Stage geometry is available, else
 * a schematic: one row per string with its pixel count.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

import { vars } from '@/design';
import { grouped, modelStrings, stringNodeCount } from '@/model';

import { useStageDoc, useViewportBusState } from '../stage/stageContext';
import { wirePicture, type WirePoint } from '../stage/WiringOverlay';
import { useOutputUi } from './outputContext';
import * as css from './output.css';

export interface WiringPictureProps {
  readonly prop: string;
  readonly size?: 'small' | 'large';
}

/** Schematic points: string s on row s, nodes spread left→right (serpentine like typical installs). */
export function schematicPoints(counts: readonly number[], w: number, h: number, pad: number): WirePoint[] {
  const rows = Math.max(1, counts.length);
  const out: WirePoint[] = [];
  counts.forEach((n, s) => {
    const y = rows === 1 ? h / 2 : pad + ((h - 2 * pad) * s) / (rows - 1);
    for (let i = 0; i < n; i += 1) {
      const t = n === 1 ? 0.5 : i / (n - 1);
      const x = pad + (w - 2 * pad) * (s % 2 === 0 ? t : 1 - t);
      out.push({ x, y, placed: true });
    }
  });
  return out;
}

const MAX_POINTS = 4000;

export function WiringPicture({ prop, size = 'small' }: WiringPictureProps): ReactNode {
  const doc = useStageDoc();
  const bus = useViewportBusState();
  const walk = useOutputUi((s) => (s.walk?.prop === prop ? s.walk.node : null));
  const p = doc.props[prop];
  if (p === undefined) return null;
  const w = size === 'large' ? 480 : 220;
  const h = size === 'large' ? 270 : 124;
  const pad = 10;
  const emitter = bus.emitterOfProp.get(prop);
  const range = emitter === undefined ? undefined : bus.ranges[emitter];
  const pos = bus.geometry?.pos ?? null;
  const counts = Array.from({ length: modelStrings(p.model) }, (_, s) => stringNodeCount(p.model, s));
  const points =
    pos !== null && range !== undefined && range.len > 0
      ? wirePicture(pos, range.first, range.len, w, h, pad)
      : schematicPoints(counts, w, h, pad);
  const total = points.length;
  const step = Math.max(1, Math.ceil(total / MAX_POINTS));
  const placed = points.filter((q, i) => q.placed && (i % step === 0 || i === total - 1));
  const d = placed.map((q, i) => `${i === 0 ? 'M' : 'L'}${q.x.toFixed(1)},${q.y.toFixed(1)}`).join(' ');
  const first = placed[0];
  const last = placed[placed.length - 1];
  const walked = walk === null ? undefined : points[walk];
  return (
    <svg
      className={size === 'small' ? `${css.wiring} ${css.wiringSmall}` : css.wiring}
      viewBox={`0 0 ${String(w)} ${String(h)}`}
      role="img"
      aria-label={`Wiring of ${p.name}: ${grouped(total)} pixels in ${String(counts.length)} string${
        counts.length === 1 ? '' : 's'
      }, data in at the green dot`}
    >
      <path d={d} fill="none" stroke={vars.color.text.secondary} strokeWidth={1.25} strokeLinejoin="round" />
      {first !== undefined && <circle cx={first.x} cy={first.y} r={4} fill={vars.color.state.ok} />}
      {last !== undefined && <circle cx={last.x} cy={last.y} r={3} fill={vars.color.state.error} />}
      {walked?.placed === true && (
        <circle cx={walked.x} cy={walked.y} r={6} fill="none" stroke={vars.color.text.primary} strokeWidth={2} />
      )}
    </svg>
  );
}
