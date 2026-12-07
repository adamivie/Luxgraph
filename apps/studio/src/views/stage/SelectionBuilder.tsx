/**
 * Selection builder (07 §9.7): a query field with syntax highlighting and
 * autocomplete (prop names, tags, groups, model types, canvases), inline
 * parse errors from `stage.selection.resolve` (offset + message), live match
 * count and highlight on stage, "dynamic" chip (03 Q12); save as a named
 * selection or a group.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { type Json } from '@/model';
export interface SelectionBuilderProps {
  /** Initial text (e.g. from a canvas' members). */
  readonly initial?: string;
  /** Called with the parsed AST when the user applies it. */
  readonly onApply?: (expr: Json, canonical: string) => void;
}

export function SelectionBuilder(_props: SelectionBuilderProps): ReactNode {
  throw new Error('owner: stage agent');
}
