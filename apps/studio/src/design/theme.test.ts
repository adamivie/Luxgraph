import { describe, expect, it } from 'vitest';

import { themeFromTokens } from './theme';
import { tokens } from './tokens';

/** Every leaf of a nested object, as `a.b.c` → value. */
function leaves(obj: unknown, prefix = ''): Map<string, unknown> {
  const out = new Map<string, unknown>();
  if (typeof obj !== 'object' || obj === null) {
    out.set(prefix, obj);
    return out;
  }
  for (const [k, v] of Object.entries(obj)) {
    for (const [p, leaf] of leaves(v, prefix ? `${prefix}.${k}` : k)) out.set(p, leaf);
  }
  return out;
}

describe('themeFromTokens', () => {
  const theme = themeFromTokens(tokens);

  it('produces only string leaves (one CSS custom property each)', () => {
    for (const [path, value] of leaves(theme)) {
      expect(typeof value, path).toBe('string');
    }
  });

  it('carries every colour token through unchanged', () => {
    const colors = leaves(tokens.color);
    const themed = leaves(theme.color);
    expect(themed.size).toBe(colors.size);
    for (const [path, value] of colors) expect(themed.get(path), path).toBe(value);
  });

  it('adds CSS units to numeric tokens', () => {
    expect(theme.radius.lg).toBe('12px');
    expect(theme.blur.panel).toBe('18px');
    expect(theme.blur.saturatePanel).toBe('140%');
    expect(theme.motion.duration.base).toBe('160ms');
    expect(theme.press.tiltMax).toBe('2deg');
    expect(theme.type.ui.size.md).toBe('13px');
    expect(theme.type.ui.weight.strong).toBe('600');
    expect(theme.glow.level.playing).toBe('0.85');
    expect(theme.z.safety).toBe('10000');
  });

  it('resolves the focus colour reference', () => {
    expect(theme.focus.color).toBe(tokens.color.accent.focus);
  });

  it('keeps the spine §16 base range (#07080B–#0E1016)', () => {
    expect(tokens.color.base[0]).toBe('#07080B');
    expect(tokens.color.base[2]).toBe('#0E1016');
  });
});
