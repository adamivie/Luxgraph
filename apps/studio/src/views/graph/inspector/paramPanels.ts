/**
 * Extension point for node-type-specific inspector panels: a contribution
 * renders above the generic param rows for the node types it matches. The
 * WGSL code editor (07 §8.11, M1c B3) is registered for `user.shader:` types
 * and hides the raw `source` / `file` params via `hidesParams`.
 *
 * Owner: panels agent.
 */

import { type ComponentType } from 'react';

import { type EntityId, type GraphTarget } from '@/model';

import { ShaderEditorPanel } from '../shader/ShaderEditorPanel';

export interface ParamPanelProps {
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly readOnly: boolean;
}

export interface ParamPanelContribution {
  readonly id: string;
  readonly matches: (ty: string) => boolean;
  readonly component: ComponentType<ParamPanelProps>;
  /** Param keys the panel edits itself (not rendered as generic rows). */
  readonly hidesParams: readonly string[];
}

/** Registered contributions (append-only at module load; order = render order). */
export const PARAM_PANELS: readonly ParamPanelContribution[] = [
  {
    id: 'wgsl',
    matches: (ty) => ty.startsWith('user.shader:'),
    component: ShaderEditorPanel,
    hidesParams: ['source', 'file'],
  },
];

/** Contributions for a node type, in order. */
export function panelsFor(
  ty: string,
  registry: readonly ParamPanelContribution[] = PARAM_PANELS,
): readonly ParamPanelContribution[] {
  return registry.filter((c) => c.matches(ty));
}

/** Param keys hidden from the generic rows by the matching contributions. */
export function hiddenParams(panels: readonly ParamPanelContribution[]): ReadonlySet<string> {
  return new Set(panels.flatMap((p) => p.hidesParams));
}
