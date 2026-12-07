import { Suspense, useEffect } from 'react';

import { matchRoute, usePathname } from '@/router';

import { NotFound } from './NotFound';
import { type AppRoute, routes as defaultRoutes } from './routes';

const APP_NAME = 'LuxGraph Studio';

/** Renders the route matching the current path (or Not found). */
export function RouteOutlet({ routes = defaultRoutes }: { routes?: readonly AppRoute[] }) {
  const pathname = usePathname();
  const route = matchRoute(routes, pathname);
  const title = route ? `${route.title} · ${APP_NAME}` : `Not found · ${APP_NAME}`;

  useEffect(() => {
    document.title = title;
  }, [title]);

  if (!route) return <NotFound path={pathname} />;
  const Page = route.component;
  return (
    <Suspense fallback={null}>
      <Page />
    </Suspense>
  );
}
