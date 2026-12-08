import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { installDomStubs } from '../testing/domStubs';
import { Button } from './Button';
import { StatusBanner } from './StatusBanner';

installDomStubs();

const TITLE = 'The engine renders on the CPU — shader nodes are GPU-only and render black';

function banner(actions: boolean) {
  return render(
    <StatusBanner
      tone="warn"
      glyph="▲"
      title={TITLE}
      actions={actions ? <Button size="compact">Retry GPU</Button> : undefined}
    >
      Diagnostics shows E0501.
    </StatusBanner>,
  );
}

describe('StatusBanner', () => {
  it('announces errors as alerts and the other tones politely', () => {
    const { rerender } = render(<StatusBanner tone="error" glyph="✕" title="Failed" />);
    expect(screen.getByRole('alert')).toHaveAttribute('data-tone', 'error');
    rerender(<StatusBanner tone="info" glyph="ℹ" title="Note" />);
    expect(screen.getByRole('status')).toHaveAttribute('data-tone', 'info');
  });

  // The geometry (no one-word-per-line title, actions wrapping below) is measured in a real
  // browser: tests/visual/design.spec.ts "VD-3 status banners with actions".
  it('puts the text and the actions in one wrapping row, text first', () => {
    banner(true);
    const root = screen.getByRole('status');
    const text = root.querySelector('[data-banner-part="text"]');
    const actions = root.querySelector('[data-banner-part="actions"]');
    expect(text).not.toBeNull();
    expect(actions).not.toBeNull();
    // Siblings in the same wrapping row, so the actions can drop below the text.
    expect(text?.parentElement).toBe(actions?.parentElement);
    expect(text?.nextElementSibling).toBe(actions);
    // The row is the banner's second grid column, beside the state chip.
    expect(text?.parentElement?.parentElement).toBe(root);
    expect(screen.getByRole('button', { name: 'Retry GPU' })).toBeInTheDocument();
  });

  it('renders without an actions part when there are no actions', () => {
    banner(false);
    const root = screen.getByRole('status');
    expect(root.querySelector('[data-banner-part="actions"]')).toBeNull();
    expect(screen.getByText('Diagnostics shows E0501.')).toBeInTheDocument();
  });
});
