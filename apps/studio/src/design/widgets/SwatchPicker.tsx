/**
 * Content colour picker (07 §7.1 `color.content`, 24 luminous swatches): a
 * grid of glowing colour chips in a popover; arrow-key grid navigation;
 * hollow ring for black (07 §7.3).
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface SwatchPickerProps {
  readonly label: string;
  /** `#rrggbb`. */
  readonly value: string;
  readonly onChange: (color: string) => void;
}

export function SwatchPicker(_props: SwatchPickerProps): ReactNode {
  throw new Error('owner: design agent');
}
