/**
 * Segmented control (07 §7.3 Button/Toggle "full-width 2 px underline for
 * segmented controls"): a radiogroup of raised segments in one well; the
 * selected segment carries the luminous underline chip. Roving tabindex,
 * arrow keys, Home/End. Used for view/tool/colour-mode switches.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface SegmentedOption<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Optional glyph shown before the label (icon-only when `iconOnly`). */
  readonly glyph?: string;
  readonly disabled?: boolean;
  /** Shortcut shown in the tooltip (`V`, `Ctrl+1`). */
  readonly shortcut?: string;
}

export interface SegmentedControlProps<T extends string> {
  readonly label: string;
  readonly options: readonly SegmentedOption<T>[];
  readonly value: T;
  readonly onChange: (value: T) => void;
  readonly size?: 'sm' | 'md';
  readonly iconOnly?: boolean;
}

export function SegmentedControl<T extends string>(_props: SegmentedControlProps<T>): ReactNode {
  throw new Error('owner: design agent');
}
