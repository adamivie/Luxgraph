/**
 * Graph preset pads (07 §8.9): a row of clip-pad-style glass pads under the
 * graph, coloured by `GraphPreset.color`, ⚠ on presets that touch structural
 * params (02 §16.2). Click = `recall_preset` (edit mode, one undo entry);
 * "+" saves the current values (`save_preset`, scope chooser: exposed / all /
 * selected nodes); context menu: rename (`replace` via save with the same
 * id), recolour, delete (`delete_preset`). Show mode recall is live-only and
 * arrives with M2 morphing; here it is disabled with that reason.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphDoc, type GraphTarget } from '@/model';

export interface PresetBarProps {
  readonly target: GraphTarget;
  readonly graph: GraphDoc;
  readonly readOnly: boolean;
}

export function PresetBar(_props: PresetBarProps): ReactElement {
  throw new Error('owner: panels agent');
}
