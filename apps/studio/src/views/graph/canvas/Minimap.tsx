/**
 * Minimap (07 §8.1, type-coloured): a floating glass panel drawing node
 * blocks coloured by their primary output type and the viewport rectangle on
 * a small canvas; click/drag recentres the viewport. Hidden with `M`.
 *
 * Owner: canvas agent.
 */

import { type KeyboardEvent, type PointerEvent, type ReactElement, useEffect, useMemo, useRef } from 'react';

import { tokens } from '@/design';
import { type EntityId } from '@/model';

import { type Viewport } from '../graphEditorStore';
import * as css from './canvas.css';
import { type Rect } from './viewportMath';

export interface MinimapProps {
  readonly blocks: readonly {
    readonly id: EntityId;
    readonly rect: Rect;
    readonly color: string;
    readonly selected: boolean;
  }[];
  readonly bounds: Rect | null;
  readonly viewport: Viewport;
  readonly viewportSize: { readonly w: number; readonly h: number };
  readonly onNavigate: (worldX: number, worldY: number) => void;
}

const W = 188;
const H = 120;

/** World → minimap transform covering both the graph bounds and the visible rect. */
export function minimapFrame(
  bounds: Rect | null,
  viewport: Viewport,
  size: { readonly w: number; readonly h: number },
): { readonly scale: number; readonly ox: number; readonly oy: number; readonly view: Rect } {
  const view: Rect = { x: viewport.x, y: viewport.y, w: size.w / viewport.zoom, h: size.h / viewport.zoom };
  const b = bounds ?? view;
  const x0 = Math.min(b.x, view.x);
  const y0 = Math.min(b.y, view.y);
  const x1 = Math.max(b.x + b.w, view.x + view.w);
  const y1 = Math.max(b.y + b.h, view.y + view.h);
  const pad = 8;
  const scale = Math.min((W - 2 * pad) / Math.max(1, x1 - x0), (H - 2 * pad) / Math.max(1, y1 - y0));
  const ox = pad + (W - 2 * pad - (x1 - x0) * scale) / 2 - x0 * scale;
  const oy = pad + (H - 2 * pad - (y1 - y0) * scale) / 2 - y0 * scale;
  return { scale, ox, oy, view };
}

export function Minimap({ blocks, bounds, viewport, viewportSize, onNavigate }: MinimapProps): ReactElement {
  const ref = useRef<HTMLCanvasElement>(null);
  const frame = useMemo(() => minimapFrame(bounds, viewport, viewportSize), [bounds, viewport, viewportSize]);

  useEffect(() => {
    const c = ref.current;
    const ctx = c?.getContext('2d') ?? null;
    if (c === null || ctx === null) return;
    const dpr = window.devicePixelRatio || 1;
    c.width = W * dpr;
    c.height = H * dpr;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);
    const { scale, ox, oy, view } = frame;
    for (const b of blocks) {
      ctx.globalAlpha = b.selected ? 1 : 0.75;
      ctx.fillStyle = b.color;
      ctx.fillRect(
        ox + b.rect.x * scale,
        oy + b.rect.y * scale,
        Math.max(2, b.rect.w * scale),
        Math.max(2, b.rect.h * scale),
      );
    }
    ctx.globalAlpha = 1;
    ctx.strokeStyle = tokens.color.accent.ui;
    ctx.lineWidth = 1.5;
    ctx.strokeRect(ox + view.x * scale, oy + view.y * scale, view.w * scale, view.h * scale);
  }, [blocks, frame]);

  const navigate = (e: PointerEvent<HTMLCanvasElement>): void => {
    const r = e.currentTarget.getBoundingClientRect();
    const { scale, ox, oy } = frame;
    const mx = ((e.clientX - r.left) / Math.max(1, r.width)) * W;
    const my = ((e.clientY - r.top) / Math.max(1, r.height)) * H;
    onNavigate((mx - ox) / scale, (my - oy) / scale);
  };
  const onKey = (e: KeyboardEvent<HTMLCanvasElement>): void => {
    const { view } = frame;
    const step = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
    if (step === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    onNavigate(
      view.x + view.w / 2 + (step[0] ?? 0) * view.w * 0.25,
      view.y + view.h / 2 + (step[1] ?? 0) * view.h * 0.25,
    );
  };
  return (
    <div className={css.minimap}>
      <canvas
        ref={ref}
        className={css.minimapCanvas}
        role="img"
        tabIndex={0}
        aria-label={`Minimap, ${String(blocks.length)} nodes. Arrow keys pan the view.`}
        onPointerDown={(e) => {
          e.stopPropagation();
          e.currentTarget.setPointerCapture(e.pointerId);
          navigate(e);
        }}
        onPointerMove={(e) => {
          if (e.buttons === 1) navigate(e);
        }}
        onKeyDown={onKey}
      />
    </div>
  );
}
