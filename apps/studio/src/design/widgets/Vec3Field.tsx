/**
 * Three `ValueField`s for a vector (position m, rotation °, scale ×) with
 * axis-coloured labels, per-axis scrub, mixed values ("—") for
 * multi-selections and display units (metric/imperial, storage metres;
 * 03 `display_units`).
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface Vec3FieldProps {
  readonly label: string;
  readonly value: readonly [number | null, number | null, number | null];
  readonly unit: 'm' | 'deg' | 'x';
  readonly displayUnits?: 'metric' | 'imperial';
  readonly step?: number;
  readonly onChange: (axis: 0 | 1 | 2, value: number) => void;
  readonly onCommit?: () => void;
  readonly disabled?: boolean;
}

export function Vec3Field(_props: Vec3FieldProps): ReactNode {
  throw new Error('owner: design agent');
}
