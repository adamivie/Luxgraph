import { StrictMode } from 'react';

import { RouterProvider, type RouterHistory } from '@/router';
import { RouteOutlet } from '@/routes';

export function App({ history }: { history: RouterHistory }) {
  return (
    <StrictMode>
      <RouterProvider history={history}>
        <RouteOutlet />
      </RouterProvider>
    </StrictMode>
  );
}
