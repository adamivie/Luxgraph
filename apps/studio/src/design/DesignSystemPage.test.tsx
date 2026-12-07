import { render, screen, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory, RouterProvider } from '@/router';

import DesignSystemPage, { colorSwatches } from './DesignSystemPage';
import { tokens } from './tokens';

describe('DesignSystemPage', () => {
  it('lists one swatch per colour token, labelled with its tokens.ts value (VD-1 DOM check)', () => {
    render(
      <RouterProvider history={createMemoryHistory('/design')}>
        <DesignSystemPage />
      </RouterProvider>,
    );
    const swatches = colorSwatches();
    const items = screen.getAllByRole('listitem');
    expect(items).toHaveLength(swatches.length);

    const base0 = items.find((li) => li.dataset['token'] === 'color.base.0');
    expect(base0).toBeDefined();
    if (base0) expect(within(base0).getByText(tokens.color.base[0])).toBeInTheDocument();
  });

  it('flattens nested and indexed colour groups', () => {
    const names = colorSwatches().map((s) => s.name);
    expect(names).toContain('state.queued');
    expect(names).toContain('content.23');
    expect(names.filter((n) => n.startsWith('content.'))).toHaveLength(tokens.color.content.length);
  });
});
