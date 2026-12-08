/**
 * Graph picker (per-track / per-clip graph selection, B2 brief): a listbox
 * of the project's graphs grouped by where they play (tracks and clip slots
 * from the mixer read model, insert effects, library graphs, unused), with
 * search. Choosing an entry opens the graph with that owner as the focused
 * instance (`graphNavigation.openGraph`).
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

export interface GraphPickerProps {
  readonly onClose: () => void;
}

export function GraphPicker(_props: GraphPickerProps): ReactElement {
  throw new Error('owner: panels agent');
}
