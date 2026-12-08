/**
 * Breadcrumb bar (07 §8.1/§8.5): owner › graph › subgraph › …, e.g.
 * "Deck A › Clip “Plasma Rain” › Rain (subgraph)". Each crumb is a button
 * (exit to that depth); the root crumb opens the graph picker. Shows the
 * focused-instance chip ("preview instance", "2 voices", 07 §8.6) and the
 * read-only lock glyph for linked library graphs.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphTarget } from '@/model';

export interface BreadcrumbProps {
  readonly target: GraphTarget;
  /** Display names per depth (root graph name, then subgraph node labels). */
  readonly names: readonly string[];
  readonly ownerLabel: string | null;
  readonly instanceChip: string | null;
  readonly readOnly: boolean;
}

export function Breadcrumb(_props: BreadcrumbProps): ReactElement {
  throw new Error('owner: panels agent');
}
