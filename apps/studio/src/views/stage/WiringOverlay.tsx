/**
 * Matrix wiring visualizer (07 §9.5, 09 C.4 wiring pictures): wire path
 * through pixels in wire order with arrowheads, green IN / red END markers,
 * strand/string boundaries in alternating colours, hidden nodes hollow, null
 * pixels as grey ticks, node numbers (1-based) when zoomed in > 20 px/node,
 * and the walk scrubber (drives the walk highlight and, in Output, the
 * `single_node` test pattern).
 *
 * Owner: stage agent.
 */

import { useId, useMemo } from 'react';

import { vars } from '@/design';
import { modelStrings } from '@/model';

import * as css from './stage.css';
import { useStageDoc, useStageStoreApi, useStageUi, useViewportBusState } from './stageContext';

export interface WiringOverlayProps {
  readonly prop: string;
}

const W = 280;
const H = 180;
const PAD = 14;

export interface WirePoint {
  readonly x: number;
  readonly y: number;
  /** False for null pixels (no position). */
  readonly placed: boolean;
}

/** Projects world positions to the two axes with the largest extent, fitted into `w × h`. */
export function wirePicture(
  pos: Float32Array,
  first: number,
  len: number,
  w: number,
  h: number,
  pad: number,
): WirePoint[] {
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < len; i += 1)
    for (let k = 0; k < 3; k += 1) {
      const v = pos[(first + i) * 3 + k] ?? NaN;
      if (!Number.isFinite(v)) continue;
      min[k] = Math.min(min[k] ?? v, v);
      max[k] = Math.max(max[k] ?? v, v);
    }
  const ext = [0, 1, 2].map((k) => Math.max(0, (max[k] ?? 0) - (min[k] ?? 0)));
  // Prefer X/Y (front view); fall back to the widest pair for flat props in other planes.
  const order = [0, 1, 2].sort((a, b) => (ext[b] ?? 0) - (ext[a] ?? 0));
  let [ax, ay] = [0, 1];
  if ((ext[0] ?? 0) === 0 || (ext[1] ?? 0) === 0)
    [ax, ay] = [order[0] ?? 0, order[1] ?? 1].sort((a, b) => a - b) as [number, number];
  const ex = Math.max(ext[ax] ?? 0, 1e-6);
  const ey = Math.max(ext[ay] ?? 0, 1e-6);
  const scale = Math.min((w - 2 * pad) / ex, (h - 2 * pad) / ey);
  const ox = (w - ex * scale) / 2;
  const oy = (h - ey * scale) / 2;
  const out: WirePoint[] = [];
  for (let i = 0; i < len; i += 1) {
    const x = pos[(first + i) * 3 + ax] ?? NaN;
    const y = pos[(first + i) * 3 + ay] ?? NaN;
    const placed = Number.isFinite(x) && Number.isFinite(y);
    out.push({
      x: placed ? ox + (x - (min[ax] ?? 0)) * scale : 0,
      // Up is +Y in the world, down in SVG.
      y: placed ? h - (oy + (y - (min[ay] ?? 0)) * scale) : 0,
      placed,
    });
  }
  return out;
}

export function WiringOverlay({ prop }: WiringOverlayProps) {
  const doc = useStageDoc();
  const bus = useViewportBusState();
  const store = useStageStoreApi();
  const walk = useStageUi((s) => s.walk);
  const scrubId = useId();
  const p = doc.props[prop];
  const emitter = bus.emitterOfProp.get(prop);
  const range = emitter === undefined ? undefined : bus.ranges[emitter];
  const pos = bus.geometry?.pos ?? null;
  const points = useMemo(
    () => (pos === null || range === undefined ? null : wirePicture(pos, range.first, range.len, W, H, PAD)),
    [pos, range],
  );
  if (p === undefined) return null;
  if (points === null || range === undefined || points.length === 0)
    return <p className={css.muted}>The wiring picture appears once the engine has sent the pixel layout.</p>;

  const strings = Math.max(1, modelStrings(p.model));
  const perString = Math.max(1, Math.ceil(points.length / strings));
  const hidden = (i: number): boolean => p.hidden_nodes.some((r) => i >= r.start && i < r.end);
  const placed = points.filter((q) => q.placed);
  const step =
    placed.length > 1
      ? Math.hypot((placed[1]?.x ?? 0) - (placed[0]?.x ?? 0), (placed[1]?.y ?? 0) - (placed[0]?.y ?? 0))
      : W;
  const showNumbers = step > 20;
  const colours = [vars.color.accent.ui, vars.color.state.info];
  const segments: { d: string; colour: string; key: number }[] = [];
  for (let s = 0; s < strings; s += 1) {
    const pts = points.slice(s * perString, (s + 1) * perString + 1).filter((q) => q.placed);
    if (pts.length < 2) continue;
    segments.push({
      key: s,
      colour: colours[s % 2] ?? vars.color.accent.ui,
      d: pts.map((q, i) => `${i === 0 ? 'M' : 'L'}${q.x.toFixed(1)},${q.y.toFixed(1)}`).join(''),
    });
  }
  const firstPlaced = points.find((q) => q.placed);
  const lastPlaced = [...points].reverse().find((q) => q.placed);
  const node = walk !== null && walk.prop === prop ? walk.node : null;
  const walkPt = node === null ? undefined : points[node];
  const reversed = p.reverse;
  const inPt = reversed ? lastPlaced : firstPlaced;
  const endPt = reversed ? firstPlaced : lastPlaced;
  return (
    <div>
      <svg
        role="img"
        aria-label={`Wiring of ${p.name}: ${String(points.length)} nodes in ${String(strings)} string${strings === 1 ? '' : 's'}`}
        viewBox={`0 0 ${String(W)} ${String(H)}`}
        width="100%"
        style={{ display: 'block', background: vars.color.well.fill, borderRadius: vars.radius.md }}
      >
        <defs>
          <marker
            id={`${scrubId}-arrow`}
            viewBox="0 0 6 6"
            refX="5"
            refY="3"
            markerWidth="5"
            markerHeight="5"
            orient="auto"
          >
            <path d="M0,0 L6,3 L0,6 z" fill={vars.color.text.secondary} />
          </marker>
        </defs>
        {segments.map((s) => (
          <path
            key={s.key}
            d={s.d}
            fill="none"
            stroke={s.colour}
            strokeWidth={1.2}
            strokeOpacity={0.8}
            markerEnd={`url(#${scrubId}-arrow)`}
          />
        ))}
        {points.map((q, i) =>
          q.placed ? (
            <circle
              key={i}
              cx={q.x}
              cy={q.y}
              r={2}
              fill={hidden(i) ? 'none' : vars.color.text.primary}
              stroke={hidden(i) ? vars.color.text.muted : 'none'}
              strokeWidth={0.8}
            />
          ) : (
            <line
              key={i}
              x1={PAD / 2 + (i / points.length) * (W - PAD)}
              x2={PAD / 2 + (i / points.length) * (W - PAD)}
              y1={H - 4}
              y2={H - 1}
              stroke={vars.color.text.muted}
            />
          ),
        )}
        {showNumbers &&
          points.map((q, i) =>
            q.placed ? (
              <text key={`n${String(i)}`} x={q.x + 3} y={q.y - 3} fontSize={7} fill={vars.color.text.muted}>
                {i + 1}
              </text>
            ) : null,
          )}
        {inPt !== undefined && (
          <g aria-label="IN">
            <circle cx={inPt.x} cy={inPt.y} r={4.5} fill={vars.color.state.ok} />
            <text x={inPt.x + 6} y={inPt.y + 3} fontSize={8} fill={vars.color.state.ok}>
              IN
            </text>
          </g>
        )}
        {endPt !== undefined && endPt !== inPt && (
          <g aria-label="END">
            <circle cx={endPt.x} cy={endPt.y} r={4.5} fill={vars.color.state.error} />
            <text x={endPt.x + 6} y={endPt.y + 3} fontSize={8} fill={vars.color.state.error}>
              END
            </text>
          </g>
        )}
        {walkPt?.placed === true && (
          <circle cx={walkPt.x} cy={walkPt.y} r={6} fill="none" stroke={vars.color.accent.focus} strokeWidth={2} />
        )}
      </svg>
      <div className={css.field} style={{ marginTop: 8 }}>
        <label htmlFor={scrubId}>Walk node</label>
        <div className={css.fieldControls}>
          <input
            id={scrubId}
            type="range"
            min={0}
            max={points.length}
            step={1}
            value={node === null ? 0 : node + 1}
            aria-valuetext={node === null ? 'Off' : `Node ${String(node + 1)} of ${String(points.length)}`}
            style={{ flex: '1 1 auto', accentColor: vars.color.accent.ui }}
            onChange={(e) => {
              const v = Number(e.currentTarget.value);
              store.getState().setWalk(v === 0 ? null : { prop, node: v - 1 });
            }}
          />
          <span className={css.rowMeta}>
            {node === null ? 'Off' : `${String(node + 1)} / ${String(points.length)}`}
          </span>
        </div>
      </div>
    </div>
  );
}
