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

import { type ReactElement } from 'react';

import { type AutoConverterName, type EntityId } from '@/model';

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
}

export function ConverterGlyphs(_props: ConverterGlyphsProps): ReactElement {
  throw new Error('owner: canvas agent');
}
