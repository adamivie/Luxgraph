import { act, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory, RouterProvider } from '@/router';

import { type AppRoute } from './routes';
import { RouteOutlet } from './RouteOutlet';

const testRoutes: readonly AppRoute[] = [
  { path: '/', title: 'Home', component: () => <p>home page</p> },
  { path: '/other', title: 'Other', component: () => <p>other page</p> },
];

describe('RouteOutlet', () => {
  it('renders the matching route, sets the title and follows navigation', () => {
    const history = createMemoryHistory('/');
    render(
      <RouterProvider history={history}>
        <RouteOutlet routes={testRoutes} />
      </RouterProvider>,
    );
    expect(screen.getByText('home page')).toBeInTheDocument();
    expect(document.title).toBe('Home · LuxGraph Studio');
    act(() => {
      history.push('/other');
    });
    expect(screen.getByText('other page')).toBeInTheDocument();
    expect(document.title).toBe('Other · LuxGraph Studio');
  });

  it('renders Not found for unknown paths', () => {
    render(
      <RouterProvider history={createMemoryHistory('/missing')}>
        <RouteOutlet routes={testRoutes} />
      </RouterProvider>,
    );
    expect(screen.getByRole('heading', { name: 'Not found' })).toBeInTheDocument();
    expect(screen.getByText('/missing')).toBeInTheDocument();
  });

  it('serves the real /design route lazily', async () => {
    render(
      <RouterProvider history={createMemoryHistory('/design')}>
        <RouteOutlet />
      </RouterProvider>,
    );
    // The lazy chunk is compiled on first import; under a full parallel run that can exceed
    // findBy's default 1 s.
    expect(
      await screen.findByRole('heading', { level: 1, name: 'Design system' }, { timeout: 10_000 }),
    ).toBeInTheDocument();
  });
});
