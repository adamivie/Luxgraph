/**
 * Inspectors for the stage organisation entities (03 §6): assembly
 * (transform, lock, children), group (members, buffer style, tags), subprop
 * (nodes as ranges/strands/strings, buffer), scenery (kind, opacity, lock),
 * shared view (camera, hidden emitters) and saved selection (expression).
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { type SelRef } from '@/shell';
export interface OrgInspectorProps {
  readonly selection: SelRef;
}

export function OrgInspector(_props: OrgInspectorProps): ReactNode {
  throw new Error('owner: stage agent');
}
