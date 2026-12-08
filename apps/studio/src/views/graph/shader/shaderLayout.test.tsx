import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { defaultLayout, findPanel } from '@/shell';

import { restoreLayout, SHADER_DEFAULT_WIDTH, shaderLayout } from './shaderLayout';
import { ShaderProblems } from './ShaderProblems';

// M1c-C1 shader editor layout: 420 px side inspector or the bottom dock, the previous layout back on
// leave, and a one-line problems summary when there is nothing to list.

describe('shader editor layout', () => {
  it('widens the side inspector, or docks it at the bottom, and restores the layout after', () => {
    const s = defaultLayout();
    const home = findPanel(s.modes.content, 'inspector');
    expect(home).toBe('right');
    const before = { area: home, size: s.modes.content.right.size, bottom: s.modes.content.bottom.size };
    const wide = shaderLayout(s, 'content', { docked: false, width: SHADER_DEFAULT_WIDTH, height: 480, home: 'right' });
    expect(wide.modes.content.right.size).toBe(420);
    const docked = shaderLayout(wide, 'content', {
      docked: true,
      width: SHADER_DEFAULT_WIDTH,
      height: 480,
      home: 'right',
    });
    expect(findPanel(docked.modes.content, 'inspector')).toBe('bottom');
    expect(docked.modes.content.bottom.size).toBe(480);
    const undocked = shaderLayout(docked, 'content', { docked: false, width: 400, height: 480, home: 'right' });
    expect(findPanel(undocked.modes.content, 'inspector')).toBe('right');
    expect(undocked.modes.content.right.size).toBe(400);
    const back = restoreLayout(docked, 'content', before);
    expect(findPanel(back.modes.content, 'inspector')).toBe('right');
    expect(back.modes.content.right.size).toBe(before.size);
    expect(back.modes.content.bottom.size).toBe(before.bottom);
  });

  it('collapses an empty problems list to one summary line', () => {
    const { rerender } = render(
      <ShaderProblems diagnostics={[]} onReveal={() => undefined} open onOpenChange={() => undefined} />,
    );
    expect(screen.getByTestId('shader-problem-count')).toHaveTextContent('No problems');
    expect(screen.queryByRole('button', { name: /Problems/ })).not.toBeInTheDocument();
    rerender(
      <ShaderProblems
        diagnostics={[{ severity: 'Error', code: 'E0801', message: 'bad', target: null }]}
        onReveal={() => undefined}
        open
        onOpenChange={() => undefined}
      />,
    );
    expect(screen.getByRole('button', { name: /Problems/ })).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByRole('listbox', { name: 'Shader problems' })).toBeInTheDocument();
  });
});
