import { type ComponentType, lazy, type LazyExoticComponent } from 'react';

import { type RouteDef } from '@/router';
import { MODES, StudioShell, TAB_MODES } from '@/shell';

export interface AppRoute extends RouteDef {
  /** Document title suffix shown while the route is active. */
  readonly title: string;
  readonly component: ComponentType | LazyExoticComponent<ComponentType>;
}

/**
 * The route table. `/` opens the workspace in the last used mode; each mode
 * is a route (`/stage`, `/perform`, …, 07 §6.2) served by the same shell, so
 * switching modes keeps panels, connection and selection. `/design` is the
 * living design-system page (07 §7.7), loaded on demand so it never weighs on
 * the workspace bundle.
 */
export const routes: readonly AppRoute[] = [
  { path: '/', title: 'Studio', component: StudioShell },
  ...TAB_MODES.map((m) => ({ path: MODES[m].path, title: 'Studio', component: StudioShell })),
  { path: '/design', title: 'Design system', component: lazy(() => import('@/design/DesignSystemPage')) },
];
