/**
 * Horizontal slider / scrubber (07 §7.3 fader recipe laid flat): inset groove
 * well, value fill, bevelled cap; integer or continuous; keyboard ± step,
 * PageUp/Down ×10, Home/End. Used for the walk-pixels scrubber (09 C.4), the
 * matrix wiring "walk" (07 §9.5), exposure and bulb size.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface SliderProps {
  readonly label: string;
  readonly value: number;
  readonly min: number;
  readonly max: number;
  readonly step?: number;
  readonly onChange: (value: number) => void;
  readonly onCommit?: (value: number) => void;
  /** `aria-valuetext` / visible readout. */
  readonly format?: (value: number) => string;
  readonly disabled?: boolean;
  readonly width?: number;
}

export function Slider(_props: SliderProps): ReactNode {
  throw new Error('owner: design agent');
}
