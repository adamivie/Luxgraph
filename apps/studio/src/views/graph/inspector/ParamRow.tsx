/**
 * One param row (07 §8.7): label, the widget for its `ParamWidgetKind`
 * (`paramWidgets.tsx`), value text, and state badges — `L` live override
 * (click = release), `driven` (wired in-graph: read-only, shows the incoming
 * value), `⟳` structural, `E` exposed on the subgraph. Context menu: Reset to
 * default (`set_param` null) · Expose on subgraph… · Copy param path · Set as
 * default (`live.capture`). Learn MIDI/OSC, modulation and automation entries
 * arrive with M2 and are not shown.
 *
 * Edit mode: continuous widgets run a gesture (`set_param` predicted inside a
 * gesture group, plus `live.set` on the focused instance's slot when it has
 * one) and commit one undo entry on release; show mode sends live values only.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EntityId, type GraphTarget, type Json, type ParamDescriptor } from '@/model';

export interface ParamRowProps {
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly param: ParamDescriptor;
  /** Stored value (undefined = default). */
  readonly stored: Json | undefined;
  /** Wired in-graph (`{"Param": key}` edge): read-only. */
  readonly driven: boolean;
  readonly exposedAs: string | null;
  readonly readOnly: boolean;
}

export function ParamRow(_props: ParamRowProps): ReactElement {
  throw new Error('owner: panels agent');
}
