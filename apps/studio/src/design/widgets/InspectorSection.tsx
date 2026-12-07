/**
 * Inspector group (07 §7.2 raised card): a collapsible raised card with a
 * header (title, optional status chip and actions) and a two-column property
 * grid; collapse state persisted per section id; `aria-expanded`.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface InspectorSectionProps {
  readonly id: string;
  readonly title: string;
  readonly defaultOpen?: boolean;
  readonly actions?: ReactNode;
  readonly children: ReactNode;
}

export function InspectorSection(_props: InspectorSectionProps): ReactNode {
  throw new Error('owner: design agent');
}

export interface PropertyRowProps {
  readonly label: string;
  /** Id of the control the label names (accessible name). */
  readonly htmlFor?: string;
  readonly hint?: string;
  readonly children: ReactNode;
}

export function PropertyRow(_props: PropertyRowProps): ReactNode {
  throw new Error('owner: design agent');
}
