/**
 * Converter glyphs on edges (07 §8.4, 02 §3.6): for each visible edge whose
 * drop class is `auto`, a small glass chip at the curve midpoint with the
 * chain glyph (`AUTO_CONVERTERS[...].glyph`), tooltip = converter labels;
 * amber for lossy conversions (W0203). Click opens the edge inspector
 * (conversion details + "Materialize"). Buttons, so they are keyboard
 * reachable: "Converter {labels} on wire {from} → {to}".
 *
 * Owner: canvas agent.
 */

import { memo, type ReactElement } from 'react';

import { type AutoConverterName, chainGlyph, type EntityId } from '@/model';

import * as css from './canvas.css';

export interface ConverterGlyph {
  readonly edge: EntityId;
  readonly chain: readonly AutoConverterName[];
  /** Screen position of the curve midpoint. */
  readonly x: number;
  readonly y: number;
  readonly lossy: boolean;
  readonly description: string;
}

export interface ConverterGlyphsProps {
  readonly glyphs: readonly ConverterGlyph[];
  readonly onOpen: (edge: EntityId) => void;
  /** Glyph preview of the wire being dragged (not interactive). */
  readonly preview?: { readonly x: number; readonly y: number; readonly chain: readonly AutoConverterName[] } | null;
}

function ConverterGlyphsImpl({ glyphs, onOpen, preview = null }: ConverterGlyphsProps): ReactElement {
  return (
    <div className={css.glyphLayer}>
      {glyphs.map((g) => (
        <button
          key={g.edge}
          type="button"
          className={css.glyph}
          data-edge-glyph={g.edge}
          data-lossy={g.lossy}
          style={{ transform: `translate(${String(g.x)}px, ${String(g.y)}px)` }}
          title={g.lossy ? `${g.description} (lossy)` : g.description}
          aria-label={`Converter ${g.description}${g.lossy ? ', lossy' : ''}`}
          onPointerDown={(e) => {
            e.stopPropagation();
          }}
          onClick={(e) => {
            e.stopPropagation();
            onOpen(g.edge);
          }}
        >
          {chainGlyph(g.chain)}
        </button>
      ))}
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
