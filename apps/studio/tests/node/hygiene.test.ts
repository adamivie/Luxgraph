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
const ROOT = fileURLToPath(new URL('../..', import.meta.url));
/** Extensions the TS/Vite resolvers probe for an extensionless import. */
const RESOLVED = /\.(?:d\.ts|tsx?|mts|cts|jsx?|mjs|cjs)$/i;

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

  it('has no module specifiers that differ only by case or extension (CI on Windows/macOS)', () => {
    // An extensionless import such as `./widgets/Slider` is resolved by probing
    // `.ts` before `.tsx`. On a case-insensitive filesystem (Windows, macOS),
    // `slider.ts` then shadows `Slider.tsx`: the component drops out of the
    // TypeScript program, which a case-sensitive Linux checkout never shows.
    // Likewise `foo.ts` next to `foo.tsx` is ambiguous on every platform.
    const seen = new Map<string, string>();
    const clashes: string[] = [];
    for (const dir of ['src', 'tests', 'eslint-rules']) {
      for (const file of walk(join(ROOT, dir))) {
        const rel = relative(ROOT, file).split('\\').join('/');
        if (!RESOLVED.test(rel)) continue;
        const key = rel.replace(RESOLVED, '').toLowerCase();
        const other = seen.get(key);
        if (other === undefined) seen.set(key, rel);
        else clashes.push(`${other} <-> ${rel}`);
      }
    }
    expect(clashes).toEqual([]);
  });
});
