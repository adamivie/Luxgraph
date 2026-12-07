import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { createMemoryHistory, RouterProvider } from '@/router';

import DesignSystemPage, { colorSwatches } from './DesignSystemPage';
import { installDomStubs } from './testing/domStubs';
import { setFxMode, setPalette } from './fx';
import { tokens } from './tokens';

installDomStubs();

describe('DesignSystemPage', () => {
  it('lists one swatch per colour token, labelled with its tokens.ts value (VD-1 DOM check)', () => {
    render(
      <RouterProvider history={createMemoryHistory('/design')}>
        <DesignSystemPage />
      </RouterProvider>,
    );
    const swatches = colorSwatches();
    const tokensPanel = document.getElementById('ds-tokens');
    expect(tokensPanel).not.toBeNull();
    if (tokensPanel === null) return;
    const items = within(tokensPanel).getAllByRole('listitem');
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

  it('toolbar toggles switch low-FX and the CVD palette app-wide', async () => {
    render(
      <RouterProvider history={createMemoryHistory('/design')}>
        <DesignSystemPage />
      </RouterProvider>,
    );
    try {
      const lowFx = screen.getByRole('button', { name: 'Low-FX' });
      fireEvent.click(lowFx);
      expect(document.documentElement.dataset['fx']).toBe('low');
      // The hooks observe <html> with a MutationObserver (async).
      await waitFor(() => {
        expect(lowFx).toHaveAttribute('aria-pressed', 'true');
      });
      fireEvent.click(screen.getByRole('button', { name: 'CVD palette' }));
      expect(document.documentElement.dataset['palette']).toBe('cvd');
      expect(screen.getByRole('link', { name: 'Back to Studio' })).toBeInTheDocument();
    } finally {
      setFxMode('normal');
      setPalette('default');
    }
  });
});
