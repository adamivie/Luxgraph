/**
 * Canvas view (07 §9.1, §9.7): the 2D uv space of a canvas with member
 * pixels overlaid (LXPG `uv` section), seam lines, the auto-bounds
 * rectangle with handles (drag → `Set` bounds to Fixed), projection kind,
 * resolution and "Fit to members" (`FitCanvasToMembers`).
 *
 * Owner: stage agent.
 */

import { useEffect, useMemo, useRef, useState } from 'react';

import { Button, StatusChip, tokens } from '@/design';
import { type Canvas, type CanvasProjection, evaluateSelection, parseSelectionExpr, type Vec2 } from '@/model';
import { useServices } from '@/shell';
import { cross, lookAt, multiply, normalize, perspective, project, sub, type V3, vdot as dot } from '@/viewport';

import { useCanvasInfo } from './CanvasInspector';
import * as css from './stage.css';
import { useStageDoc, useStageStoreApi, useViewportBusState } from './stageContext';
import { applyStage, esc, setStage } from './stageEdits';

export interface CanvasViewProps {
  readonly canvas: string;
}

/** Projects a world point into the canvas' projection space (03 §10.2); `null` when invalid. */
export function projectPoint(proj: CanvasProjection, p: V3): Vec2 | null {
  switch (proj.kind) {
    case 'planar': {
      const d = sub(p, proj.basis.origin);
      return [
        dot(d, proj.basis.u) / Math.max(1e-12, dot(proj.basis.u, proj.basis.u)),
        dot(d, proj.basis.v) / Math.max(1e-12, dot(proj.basis.v, proj.basis.v)),
      ];
    }
    case 'polar': {
      const d = sub(p, proj.basis.origin);
      const x = dot(d, normalize(proj.basis.u));
      const y = dot(d, normalize(proj.basis.v));
      return [(Math.atan2(y, x) / (2 * Math.PI) + 1) % 1, Math.hypot(x, y)];
    }
    case 'cylindrical': {
      const axis = normalize(proj.axis);
      const zero = normalize(proj.zero);
      const side = cross(axis, zero);
      const d = sub(p, proj.origin);
      const a = Math.atan2(dot(d, side), dot(d, zero));
      return [(a / (2 * Math.PI) + 1) % 1, dot(d, axis)];
    }
    case 'spherical': {
      const d = sub(p, proj.center);
      const r = Math.hypot(d[0], d[1], d[2]);
      if (r === 0) return null;
      if (proj.mapping === 'equirect')
        return [(Math.atan2(d[0], d[2]) / (2 * Math.PI) + 1) % 1, 0.5 + Math.asin(d[1] / r) / Math.PI];
      const n = [d[0] / r, d[1] / r, d[2] / r];
      const l1 = Math.abs(n[0] ?? 0) + Math.abs(n[1] ?? 0) + Math.abs(n[2] ?? 0);
      let x = (n[0] ?? 0) / l1;
      let y = (n[1] ?? 0) / l1;
      if ((n[2] ?? 0) < 0) [x, y] = [(1 - Math.abs(y)) * Math.sign(x || 1), (1 - Math.abs(x)) * Math.sign(y || 1)];
      return [x * 0.5 + 0.5, y * 0.5 + 0.5];
    }
    case 'perspective': {
      const m = multiply(
        perspective((proj.fov_deg * Math.PI) / 180, 1, 0.01, 1000, true),
        lookAt(proj.eye, proj.target, proj.up),
      );
      const q = project(m, p[0], p[1], p[2]);
      return q === null ? null : [q[0] * 0.5 + 0.5, q[1] * 0.5 + 0.5];
    }
    case 'custom':
      return null;
  }
}

/** Generated `Vec2`s may carry nulls (non-finite floats). */
function orZero(v: number | null | undefined): number {
  return v ?? 0;
}

const SIZE_W = 640;
const SIZE_H = 400;
const PAD = 28;

interface Rect {
  readonly min: Vec2;
  readonly max: Vec2;
}

export function CanvasView({ canvas }: CanvasViewProps) {
  const doc = useStageDoc();
  const c = doc.canvases[canvas];
  if (c === undefined) return <p className={css.empty}>This canvas no longer exists.</p>;
  return <CanvasPlot c={c} />;
}

function CanvasPlot({ c }: { readonly c: Canvas }) {
  const services = useServices();
  const doc = useStageDoc();
  const bus = useViewportBusState();
  const store = useStageStoreApi();
  const info = useCanvasInfo().get(c.id);
  const ref = useRef<HTMLCanvasElement | null>(null);
  const [drag, setDrag] = useState<{ corner: 0 | 1; rect: Rect } | null>(null);

  const uv = useMemo(() => {
    const parsed = parseSelectionExpr(c.members);
    const pos = bus.geometry?.pos ?? null;
    if (parsed === null || pos === null) return null;
    const members = evaluateSelection(parsed, doc);
    const out: number[] = [];
    let invalid = 0;
    for (const id of members) {
      const e = bus.emitterOfProp.get(id);
      const r = e === undefined ? undefined : bus.ranges[e];
      if (r === undefined) continue;
      for (let i = r.first; i < r.first + r.len; i += 1) {
        const q = projectPoint(c.projection, [pos[i * 3] ?? NaN, pos[i * 3 + 1] ?? NaN, pos[i * 3 + 2] ?? NaN]);
        if (q === null || !Number.isFinite(q[0]) || !Number.isFinite(q[1])) invalid += 1;
        else out.push(q[0], q[1]);
      }
    }
    return { points: Float32Array.from(out), invalid };
  }, [c, doc, bus]);

  const fit: Rect | null = useMemo(() => {
    if (info !== undefined) {
      const [lo, hi] = info.fit_bounds;
      return { min: [orZero(lo[0]), orZero(lo[1])], max: [orZero(hi[0]), orZero(hi[1])] };
    }
    if (uv === null || uv.points.length === 0) return null;
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    for (let i = 0; i < uv.points.length; i += 2) {
      const x = uv.points[i] ?? 0;
      const y = uv.points[i + 1] ?? 0;
      x0 = Math.min(x0, x);
      x1 = Math.max(x1, x);
      y0 = Math.min(y0, y);
      y1 = Math.max(y1, y);
    }
    const m = c.bounds.kind === 'fit' ? c.bounds.margin : 0;
    const mx = (x1 - x0) * m;
    const my = (y1 - y0) * m;
    return { min: [x0 - mx, y0 - my], max: [x1 + mx, y1 + my] };
  }, [info, uv, c.bounds]);

  const stored: Rect | null = useMemo(
    () => (c.bounds.kind === 'fixed' ? { min: c.bounds.min, max: c.bounds.max } : fit),
    [c.bounds, fit],
  );
  const bounds: Rect | null = drag?.rect ?? stored;

  // View transform: fit the union of the points and the bounds into the plot.
  const view = useMemo(() => {
    const xs = [stored?.min[0], stored?.max[0], fit?.min[0], fit?.max[0]].filter((v): v is number => v !== undefined);
    const ys = [stored?.min[1], stored?.max[1], fit?.min[1], fit?.max[1]].filter((v): v is number => v !== undefined);
    const x0 = xs.length > 0 ? Math.min(...xs) : 0;
    const x1 = xs.length > 0 ? Math.max(...xs) : 1;
    const y0 = ys.length > 0 ? Math.min(...ys) : 0;
    const y1 = ys.length > 0 ? Math.max(...ys) : 1;
    // A flat extent (e.g. a straight line seen edge-on) is plotted against the other axis.
    const span = Math.max(x1 - x0, y1 - y0, 1e-6);
    const s = Math.min(
      (SIZE_W - 2 * PAD) / Math.max(span * 0.05, x1 - x0),
      (SIZE_H - 2 * PAD) / Math.max(span * 0.05, y1 - y0),
    );
    const ox = (SIZE_W - (x1 - x0) * s) / 2 - x0 * s;
    const oy = (SIZE_H - (y1 - y0) * s) / 2 - y0 * s;
    return {
      toPx: (x: number, y: number): [number, number] => [ox + x * s, SIZE_H - (oy + y * s)],
      fromPx: (px: number, py: number): Vec2 => [(px - ox) / s, (SIZE_H - py - oy) / s],
    };
  }, [stored, fit]);

  useEffect(() => {
    const el = ref.current;
    const ctx = el?.getContext('2d') ?? null;
    if (el === null || ctx === null) return;
    const dpr = typeof window === 'undefined' ? 1 : window.devicePixelRatio;
    el.width = SIZE_W * dpr;
    el.height = SIZE_H * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, SIZE_W, SIZE_H);
    const periodic =
      c.projection.kind === 'cylindrical' || c.projection.kind === 'polar' || c.projection.kind === 'spherical';
    if (periodic) {
      // Seam lines at u = 0 and u = 1.
      ctx.strokeStyle = tokens.color.state.warn;
      ctx.setLineDash([4, 4]);
      for (const u of [0, 1]) {
        const [x] = view.toPx(u, 0);
        ctx.beginPath();
        ctx.moveTo(x, 0);
        ctx.lineTo(x, SIZE_H);
        ctx.stroke();
      }
      ctx.setLineDash([]);
    }
    if (uv !== null) {
      ctx.fillStyle = tokens.color.text.primary;
      for (let i = 0; i < uv.points.length; i += 2) {
        const [x, y] = view.toPx(uv.points[i] ?? 0, uv.points[i + 1] ?? 0);
        ctx.fillRect(x - 1, y - 1, 2, 2);
      }
    }
  }, [uv, view, c.projection.kind]);

  const commitBounds = (rect: Rect): void => {
    void setStage(
      services,
      `/stage/canvases/${esc(c.id)}/bounds`,
      { kind: 'fixed', min: [rect.min[0], rect.min[1]], max: [rect.max[0], rect.max[1]] },
      'Canvas bounds',
    );
  };

  const corners =
    bounds === null ? null : [view.toPx(bounds.min[0], bounds.min[1]), view.toPx(bounds.max[0], bounds.max[1])];
  const resolution = info?.resolution ?? (c.resolution.kind === 'fixed' ? [c.resolution.w, c.resolution.h] : null);

  return (
    <div className={css.canvas2d} aria-label={`Canvas ${c.name}`} role="group">
      <canvas
        ref={ref}
        className={css.canvas}
        role="img"
        aria-label={`${String((uv?.points.length ?? 0) / 2)} member pixels in ${c.projection.kind} projection`}
        style={{ objectFit: 'contain' }}
      />
      {corners !== null && bounds !== null && (
        <svg
          className={css.gizmo}
          viewBox={`0 0 ${String(SIZE_W)} ${String(SIZE_H)}`}
          preserveAspectRatio="xMidYMid meet"
          onPointerMove={(e) => {
            if (drag === null) return;
            const svg = e.currentTarget;
            const r = svg.getBoundingClientRect();
            const scale = Math.min(r.width / SIZE_W, r.height / SIZE_H);
            const px = (e.clientX - r.left - (r.width - SIZE_W * scale) / 2) / scale;
            const py = (e.clientY - r.top - (r.height - SIZE_H * scale) / 2) / scale;
            const p = view.fromPx(px, py);
            const next: Rect =
              drag.corner === 0
                ? { min: [Math.min(p[0], drag.rect.max[0]), Math.min(p[1], drag.rect.max[1])], max: drag.rect.max }
                : { min: drag.rect.min, max: [Math.max(p[0], drag.rect.min[0]), Math.max(p[1], drag.rect.min[1])] };
            setDrag({ corner: drag.corner, rect: next });
          }}
          onPointerUp={() => {
            if (drag !== null) commitBounds(drag.rect);
            setDrag(null);
          }}
        >
          <rect
            x={Math.min(corners[0]?.[0] ?? 0, corners[1]?.[0] ?? 0)}
            y={Math.min(corners[0]?.[1] ?? 0, corners[1]?.[1] ?? 0)}
            width={Math.abs((corners[1]?.[0] ?? 0) - (corners[0]?.[0] ?? 0))}
            height={Math.abs((corners[1]?.[1] ?? 0) - (corners[0]?.[1] ?? 0))}
            fill="none"
            stroke={tokens.color.accent.ui}
            strokeDasharray={c.bounds.kind === 'fit' && drag === null ? '6 4' : undefined}
          />
          {corners.map((pt, i) => (
            <rect
              key={i}
              className={css.gizmoHandle}
              role="slider"
              tabIndex={0}
              aria-label={i === 0 ? 'Bounds minimum corner' : 'Bounds maximum corner'}
              aria-valuetext={(i === 0 ? bounds.min : bounds.max).map((n) => n.toFixed(3)).join(', ')}
              x={pt[0] - 5}
              y={pt[1] - 5}
              width={10}
              height={10}
              fill={tokens.color.accent.ui}
              onPointerDown={(e) => {
                e.currentTarget.ownerSVGElement?.setPointerCapture(e.pointerId);
                setDrag({ corner: i === 0 ? 0 : 1, rect: bounds });
              }}
              onKeyDown={(e) => {
                const d = (e.shiftKey ? 0.1 : 0.01) * Math.max(1e-6, bounds.max[0] - bounds.min[0]);
                const dx = e.key === 'ArrowRight' ? d : e.key === 'ArrowLeft' ? -d : 0;
                const dy = e.key === 'ArrowUp' ? d : e.key === 'ArrowDown' ? -d : 0;
                if (dx === 0 && dy === 0) return;
                e.preventDefault();
                commitBounds(
                  i === 0
                    ? { min: [bounds.min[0] + dx, bounds.min[1] + dy], max: bounds.max }
                    : { min: bounds.min, max: [bounds.max[0] + dx, bounds.max[1] + dy] },
                );
              }}
            />
          ))}
        </svg>
      )}
      <div className={css.overlayTopLeft}>
        <span className={css.chip}>{c.name}</span>
        <span className={css.chip}>{c.projection.kind}</span>
        {resolution !== null && (
          <span className={css.chip}>{`${String(resolution[0])} × ${String(resolution[1])}`}</span>
        )}
        {(info?.invalid ?? uv?.invalid ?? 0) > 0 && (
          <StatusChip state="warn" label="Invalid" value={String(info?.invalid ?? uv?.invalid ?? 0)} />
        )}
      </div>
      <div className={css.overlayTopRight}>
        <Button
          size="compact"
          onClick={() => {
            void applyStage(services, [{ op: 'fit_canvas_to_members', canvas: c.id }], 'Fit canvas to members');
          }}
        >
          Fit to members
        </Button>
        <Button
          size="compact"
          onClick={() => {
            store.getState().setView('perspective', null);
          }}
        >
          Back to 3D
        </Button>
      </div>
      {uv === null && <p className={css.empty}>Member pixels appear once the engine has sent the pixel layout.</p>}
    </div>
  );
}
