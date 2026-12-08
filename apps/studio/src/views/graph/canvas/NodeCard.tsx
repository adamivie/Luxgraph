/**
 * One node card (07 §8.1 `LuxNode`): a black-glass raised card (§7.2 recipe
 * without backdrop blur — the canvas behind is flat, so the card uses the
 * pre-composited glass fill and stays cheap at 500 nodes), category chip and
 * glow accent in the header, label, bypass/mute toggles, type-coloured port
 * handles with shapes (07 §8.3), wired param rows, the live thumbnail slot
 * (`NodeThumbnail`, panels) and the diagnostic badge (`NodeDiagnosticBadge`,
 * panels). Selected: accent ring + lift (§7.3 hover parallax off in low-FX).
 * Bypassed: dimmed body + bypass glyph; errors: red header glyph (never colour
 * alone, VD-10). `memo` with a comparator on ids + version counters (07 §8.1).
 *
 * Accessible name: "{label}, {category} node, {n} inputs, {m} outputs[, bypassed][, {k} errors]".
 *
 * Owner: canvas agent.
 */

import { type ReactElement } from 'react';

import { type GraphDiagnosticInfo, type NodeDescriptor, type NodeDoc, type ResolvedTypes } from '@/model';

import { type Lod } from '../graphEditorStore';
import { type NodeGeometry } from './nodeGeometry';

export interface NodeCardProps {
  readonly graphId: string;
  readonly node: NodeDoc;
  readonly descriptor: NodeDescriptor | undefined;
  readonly geometry: NodeGeometry;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: readonly GraphDiagnosticInfo[];
  readonly lod: Lod;
  readonly selected: boolean;
  readonly primary: boolean;
  /** Pending create/remove ghost (07 §4.5). */
  readonly ghost: 'create' | 'remove' | null;
  readonly readOnly: boolean;
}

export function NodeCard(_props: NodeCardProps): ReactElement {
  throw new Error('owner: canvas agent');
}
