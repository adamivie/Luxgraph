import { type ComponentType, lazy, type LazyExoticComponent } from 'react';

import { type RouteDef } from '@/router';
import { MODES, ShellContributionsProvider, StudioShell, TAB_MODES } from '@/shell';
import { loadPerfGraph, loadPerfStage, WORKBENCH } from '@/views';

export interface AppRoute extends RouteDef {
  /** Document title suffix shown while the route is active. */
  readonly title: string;
  readonly component: ComponentType | LazyExoticComponent<ComponentType>;
}

/**
 * The workspace: the shell frame with the M1c editors contributed by `@/views`
 * (the shell never imports views; docs/dev/M1c-frontend.md §2.3).
 */
function Workspace() {
  return (
    <ShellContributionsProvider value={WORKBENCH}>
      <StudioShell />
    </ShellContributionsProvider>
  );
}

/**
 * The route table. `/` opens the workspace in the last used mode; each mode
 * is a route (`/stage`, `/perform`, …, 07 §6.2) served by the same shell, so
 * switching modes keeps panels, connection and selection. `/design` is the
 * living design-system page (07 §7.7), loaded on demand so it never weighs on
 * the workspace bundle.
 */
export const routes: readonly AppRoute[] = [
  { path: '/', title: 'Studio', component: Workspace },
  ...TAB_MODES.map((m) => ({ path: MODES[m].path, title: 'Studio', component: Workspace })),
  { path: '/design', title: 'Design system', component: lazy(() => import('@/design/DesignSystemPage')) },
  /** Renderer perf harness (synthetic 1 M-pixel stream, docs/dev/M1c-frontend.md §7), loaded on demand. */
  { path: '/__perf/stage', title: 'Stage perf', component: lazy(loadPerfStage) },
  /** Node editor perf harness (synthetic 500 / 2 000-node graph, docs/dev/M1c-B2-node-editor.md §6), loaded on demand. */
  { path: '/__perf/graph', title: 'Graph perf', component: lazy(loadPerfGraph) },
];
