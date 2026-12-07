import { readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

/**
 * Repository hygiene for 07 §3.2 / §7.1: all styling is vanilla-extract
 * (`*.css.ts`), so plain stylesheets — which the token lint rules cannot see —
 * are not allowed in `src/`.
 */
const SRC = fileURLToPath(new URL('../../src', import.meta.url));

function walk(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)],
  );
}

describe('source hygiene', () => {
  it('has no plain stylesheets in src/ (use *.css.ts with tokens)', () => {
    const sheets = walk(SRC)
      .filter((f) => /\.(css|scss|sass|less|styl)$/i.test(f))
      .map((f) => relative(SRC, f));
    expect(sheets).toEqual([]);
  });
});
