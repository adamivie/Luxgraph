import { describe, expect, it } from 'vitest';

import { contrastCases } from './contrast';

describe('WCAG AA contrast policy (07 §7.7)', () => {
  const cases = contrastCases();

  it('covers every text token on every surface, including bloom', () => {
    expect(cases.length).toBeGreaterThan(30);
    expect(cases.some((c) => c.surface.includes('@'))).toBe(true);
  });

  it.each(cases.map((c) => [`${c.text} on ${c.surface}`, c] as const))('%s', (_name, c) => {
    expect(c.ratio).toBeGreaterThanOrEqual(c.required);
  });
});
