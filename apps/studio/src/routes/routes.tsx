import { type ComponentType, lazy, type LazyExoticComponent } from 'react';

import { type RouteDef } from '@/router';
import { StudioShell } from '@/shell';

export interface AppRoute extends RouteDef {
  /** Document title suffix shown while the route is active. */
  readonly title: string;
  readonly component: ComponentType | LazyExoticComponent<ComponentType>;
}

/**
 * The route table. `/` is the workspace; `/design` is the living design-system
 * page (07 §7.7), loaded on demand so it never weighs on the workspace bundle.
 */
export const routes: readonly AppRoute[] = [
  { path: '/', title: 'Studio', component: StudioShell },
  { path: '/design', title: 'Design system', component: lazy(() => import('@/design/DesignSystemPage')) },
];
