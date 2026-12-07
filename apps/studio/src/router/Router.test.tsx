import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory } from './history';
import { Link, RouterProvider, usePathname } from './Router';

function Where() {
  return <output>{usePathname()}</output>;
}

function setup(initial = '/') {
  const history = createMemoryHistory(initial);
  render(
    <RouterProvider history={history}>
      <Where />
      <Link to="/design">Design</Link>
      <Link to="/elsewhere" target="_blank">
        New tab
      </Link>
    </RouterProvider>,
  );
  return history;
}

describe('Router', () => {
  it('renders the current path and follows history changes', () => {
    const history = setup('/');
    expect(screen.getByRole('status')).toHaveTextContent('/');
    act(() => {
      history.push('/x');
    });
    expect(screen.getByRole('status')).toHaveTextContent('/x');
  });

  it('Link navigates in-app on a plain left click', () => {
    const history = setup('/');
    const link = screen.getByRole('link', { name: 'Design' });
    expect(link).toHaveAttribute('href', '/design');
    fireEvent.click(link);
    expect(history.getPath()).toBe('/design');
    expect(screen.getByRole('status')).toHaveTextContent('/design');
  });

  it('Link leaves modified clicks and other targets to the browser', () => {
    const history = setup('/');
    // jsdom cannot perform the browser's own navigation; stop it after React has seen the click.
    const stopNavigation = (e: Event): void => {
      e.preventDefault();
    };
    document.addEventListener('click', stopNavigation);
    try {
      fireEvent.click(screen.getByRole('link', { name: 'Design' }), { ctrlKey: true });
      fireEvent.click(screen.getByRole('link', { name: 'New tab' }));
    } finally {
      document.removeEventListener('click', stopNavigation);
    }
    expect(history.entries).toEqual(['/']);
  });

  it('does not push a duplicate entry when navigating to the current path', () => {
    const history = setup('/design');
    fireEvent.click(screen.getByRole('link', { name: 'Design' }));
    expect(history.entries).toEqual(['/design']);
  });

  it('hooks throw outside a RouterProvider', () => {
    expect(() => render(<Where />)).toThrow(/RouterProvider/);
  });
});
