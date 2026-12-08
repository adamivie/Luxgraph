/**
 * Content mode (07 §6.2, §8): the node editor. Layout: breadcrumb bar
 * (owner › graph › subgraph…, graph picker), the canvas filling the centre,
 * the palette overlay, the preset pad row under the graph, the diagnostics
 * gutter, and the linked-subgraph banner. The node inspector is the shell's
 * inspector panel (contribution `{kinds: ['node'], component: NodeInspector}`).
 *
 * Opening: from a route state / reveal (`{k:'graph'}` or `{k:'node'}`), from
 * Perform (track or clip → its graph and instance, `graphNavigation.ts`), or
 * the last graph of the project (prefs). Without a document: the shell's
 * empty state.
 *
 * Registered in `WORKBENCH.modes.content` only in the change that makes it
 * render for real (docs/dev/M1c-frontend.md §3.2 rule).
 *
 * Owner: canvas agent (composition); panels agent (the panels it mounts).
 */

import { type ReactElement } from 'react';

export function GraphMode(): ReactElement {
  throw new Error('owner: canvas agent');
}
