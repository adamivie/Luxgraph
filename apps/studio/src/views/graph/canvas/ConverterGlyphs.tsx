/**
 * Converter glyphs on edges (07 §8.4, 02 §3.6): for each visible edge whose
 * drop class is `auto`, a small glass chip at the curve midpoint with the
 * chain glyph (`AUTO_CONVERTERS[...].glyph`), tooltip = converter labels;
 * amber for lossy conversions (W0203). Click opens the edge inspector
 * (conversion details + "Materialize"); the context menu (right click,
 * Shift+F10) offers "Materialize converter" directly (M1c-C1 X2). Buttons,
 * so they are keyboard reachable: "Converter {labels} on wire {from} → {to}".
 * With the perf overlay on, the cost of the hidden converter nodes of a wire
 * shows as a heat pill right of its glyph (C1 §6.8).
 *
 * Owner: nodeeditor agent (M1c-C1; canvas agent in B2).
 */

import { Fragment, memo, type ReactElement, useCallback, useSyncExternalStore } from 'react';

import { type AutoConverterName, chainGlyph, type EntityId } from '@/model';
import { type MenuItem, useContextMenu } from '@/shell';

import { type Viewport } from '../graphEditorStore';
import * as perfCss from '../perf/perf.css';
import { type PerfBadgeModel } from '../perf/perfModel';
import * as css from './canvas.css';
import { intersects, type Rect, type ViewportSource, visibleWorld, worldToScreen } from './viewportMath';

export interface ConverterGlyph {
  readonly edge: EntityId;
  readonly chain: readonly AutoConverterName[];
  /** Screen position of the curve midpoint. */
  readonly x: number;
  readonly y: number;
  readonly lossy: boolean;
  readonly description: string;
}

/** Converter-edge cost pills by edge id (perf overlay on; C1 §6.8). */
export type EdgePerf = ReadonlyMap<EntityId, PerfBadgeModel>;

const NO_EDGE_PERF: EdgePerf = new Map();

export interface ConverterGlyphsProps {
  readonly glyphs: readonly ConverterGlyph[];
  /** Cost of each wire's hidden converter nodes (empty: overlay off). */
  readonly perf?: EdgePerf | undefined;
  readonly onOpen: (edge: EntityId) => void;
  /** Context menu items of a glyph (Open wire, Materialize converter); none: no menu. */
  readonly menu?: ((edge: EntityId) => readonly MenuItem[]) | undefined;
  /** Glyph preview of the wire being dragged (not interactive). */
  readonly preview?: { readonly x: number; readonly y: number; readonly chain: readonly AutoConverterName[] } | null;
}

function GlyphButton({
  g,
  onOpen,
  menu,
}: {
  readonly g: ConverterGlyph;
  readonly onOpen: (edge: EntityId) => void;
  readonly menu: ((edge: EntityId) => readonly MenuItem[]) | undefined;
}): ReactElement {
  const context = useContextMenu(`Converter ${g.description}`, () => menu?.(g.edge) ?? []);
  return (
    <button
      type="button"
      className={css.glyph}
      data-edge-glyph={g.edge}
      data-lossy={g.lossy}
      style={{ transform: `translate(${String(g.x)}px, ${String(g.y)}px)` }}
      title={g.lossy ? `${g.description} (lossy)` : g.description}
      aria-label={`Converter ${g.description}${g.lossy ? ', lossy' : ''}`}
      aria-haspopup={menu === undefined ? undefined : 'menu'}
      onPointerDown={(e) => {
        e.stopPropagation();
      }}
      onClick={(e) => {
        e.stopPropagation();
        onOpen(g.edge);
      }}
      {...(menu === undefined ? {} : context)}
    >
      {chainGlyph(g.chain)}
    </button>
  );
}

/** The cost pill of a wire's hidden converters, right of its glyph. */
function EdgeCost({ g, model }: { readonly g: ConverterGlyph; readonly model: PerfBadgeModel }): ReactElement {
  return (
    <span
      className={perfCss.edgePill[model.heat]}
      role="img"
      data-perf-edge={g.edge}
      data-perf-badge={model.heat}
      style={{ transform: `translate(${String(g.x)}px, ${String(g.y)}px)` }}
      aria-label={`Converter ${g.description} cost ${model.text}: ${model.detail}`}
      title={model.detail}
    >
      {model.text}
    </span>
  );
}

function ConverterGlyphsImpl({
  glyphs,
  perf = NO_EDGE_PERF,
  onOpen,
  menu,
  preview = null,
}: ConverterGlyphsProps): ReactElement {
  return (
    <div className={css.glyphLayer}>
      {glyphs.map((g) => {
        const cost = perf.get(g.edge);
        return (
          <Fragment key={g.edge}>
            <GlyphButton g={g} onOpen={onOpen} menu={menu} />
            {cost !== undefined && <EdgeCost g={g} model={cost} />}
          </Fragment>
        );
      })}
      {preview !== null && (
        <span
          className={css.glyph}
          data-preview="true"
          aria-hidden="true"
          style={{ transform: `translate(${String(preview.x)}px, ${String(preview.y)}px)` }}
        >
          {chainGlyph(preview.chain)}
        </span>
      )}
    </div>
  );
}

export const ConverterGlyphs = memo(ConverterGlyphsImpl);

/** A converter glyph in world space: the curve midpoint and the curve's bounds (for culling). */
export interface WorldGlyph extends Omit<ConverterGlyph, 'x' | 'y'> {
  readonly wx: number;
  readonly wy: number;
  readonly bounds: Rect;
}

/** The glyphs of wires on screen, at their screen positions. */
export function placeGlyphs(
  glyphs: readonly WorldGlyph[],
  v: Viewport,
  size: { readonly w: number; readonly h: number },
): readonly ConverterGlyph[] {
  const view = visibleWorld(v, size.w, size.h, 0);
  const out: ConverterGlyph[] = [];
  for (const g of glyphs) {
    if (!intersects(g.bounds, view)) continue;
    const [x, y] = worldToScreen(v, g.wx, g.wy);
    out.push({ edge: g.edge, chain: g.chain, lossy: g.lossy, description: g.description, x, y });
  }
  return out;
}

export interface ConverterGlyphOverlayProps {
  readonly glyphs: readonly WorldGlyph[];
  readonly viewport: ViewportSource;
  readonly size: { readonly w: number; readonly h: number };
  readonly onOpen: (edge: EntityId) => void;
  readonly menu?: ConverterGlyphsProps['menu'];
  readonly preview?: ConverterGlyphsProps['preview'];
  readonly perf?: EdgePerf | undefined;
}

/**
 * The converter glyphs following the viewport: only this overlay re-renders on pan/zoom (and not
 * at all while no wire needs a glyph), not the canvas.
 */
export function ConverterGlyphOverlay({
  glyphs,
  viewport,
  size,
  onOpen,
  menu,
  preview = null,
  perf,
}: ConverterGlyphOverlayProps): ReactElement {
  const subscribe = useCallback(
    (fn: () => void) =>
      viewport.subscribe(() => {
        fn();
      }),
    [viewport],
  );
  const empty = glyphs.length === 0;
  const snapshot = useCallback(() => (empty ? null : viewport.get()), [empty, viewport]);
  const v = useSyncExternalStore(subscribe, snapshot, snapshot);
  const placed = v === null || size.w === 0 ? NO_GLYPHS : placeGlyphs(glyphs, v, size);
  return <ConverterGlyphs glyphs={placed} perf={perf} preview={preview} onOpen={onOpen} menu={menu} />;
}

const NO_GLYPHS: readonly ConverterGlyph[] = [];
