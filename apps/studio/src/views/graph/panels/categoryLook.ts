/**
 * Category look of node types (07 §8.1/§8.2): the accent colour (one of the
 * 24 content swatches) and the glyph shown in the category chip of node
 * cards, palette rows and the inspector header. Shared by the canvas (cards)
 * and the panels (palette, inspector) so a category reads the same
 * everywhere; the glyph keeps the category legible without colour (VD-10).
 *
 * Owner: panels agent.
 */

import { tokens } from '@/design';
import { type NodeCategory } from '@/model';

export interface CategoryLook {
  /** Index into `tokens.color.content`. */
  readonly swatch: number;
  readonly color: string;
  readonly glyph: string;
}

const LOOKS: Readonly<Record<NodeCategory, { readonly swatch: number; readonly glyph: string }>> = {
  Generator: { swatch: 3, glyph: '✦' },
  Field: { swatch: 14, glyph: '◍' },
  Topology: { swatch: 10, glyph: '⌗' },
  Filter: { swatch: 17, glyph: '◐' },
  Composite: { swatch: 12, glyph: '◫' },
  Control: { swatch: 7, glyph: '∿' },
  Selection: { swatch: 11, glyph: '⬚' },
  Conversion: { swatch: 4, glyph: '⇄' },
  Structure: { swatch: 23, glyph: '⬡' },
  Debug: { swatch: 0, glyph: '⚑' },
};

const FALLBACK: string = tokens.color.content[22];

/** Look of `category`. */
export function categoryLook(category: NodeCategory): CategoryLook {
  const { swatch, glyph } = LOOKS[category];
  return { swatch, glyph, color: tokens.color.content[swatch] ?? FALLBACK };
}

/** Look of an unknown node type (E0101): muted, with the error glyph. */
export const UNKNOWN_LOOK: CategoryLook = { swatch: 22, color: FALLBACK, glyph: '?' };

/** Inline style setting the panels' accent variable (`graphPanels.css` `accentVar`) to `color`. */
export function accentStyle(accentVarRef: string, color: string): Readonly<Record<string, string>> {
  const name = /^var\((--[^,)\s]+)/.exec(accentVarRef)?.[1];
  return name === undefined ? {} : { [name]: color };
}
