import { StrictMode } from 'react';

import { RouterProvider, type RouterHistory } from '@/router';
import { RouteOutlet } from '@/routes';
import { type ShellServices, ShellProvider } from '@/shell';

export function App({ history, services }: { history: RouterHistory; services: ShellServices }) {
  return (
    <StrictMode>
      <RouterProvider history={history}>
        <ShellProvider services={services}>
          <RouteOutlet />
        </ShellProvider>
      </RouterProvider>
    </StrictMode>
  );
}
