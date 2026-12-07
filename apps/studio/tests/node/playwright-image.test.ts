import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

/**
 * Visual goldens are only valid for the exact browser build and system fonts
 * they were generated with, so CI and `scripts/playwright-docker.sh` both run
 * inside `mcr.microsoft.com/playwright:v<version>-noble`, where <version> is
 * the exact `@playwright/test` pin. This keeps the CI image tag in step when
 * Playwright is bumped (the script derives its tag from package.json itself).
 */
const read = (rel: string): string => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

const pkg = JSON.parse(read('../../package.json')) as { devDependencies: Record<string, string> };
const ci = read('../../../../.github/workflows/ci.yml');
const script = read('../../scripts/playwright-docker.sh');

describe('Playwright image pin', () => {
  const version = pkg.devDependencies['@playwright/test'] ?? '';

  it('pins @playwright/test to an exact version', () => {
    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
  });

  it('runs the CI e2e job in the image matching that version', () => {
    const images = [...ci.matchAll(/mcr\.microsoft\.com\/playwright:v([^\s]+)/g)].map((m) => m[1]);
    expect(images.length).toBeGreaterThan(0);
    for (const tag of images) expect(tag).toBe(`${version}-noble`);
  });

  it('local runner derives the same image tag', () => {
    expect(script).toContain('mcr.microsoft.com/playwright:v${PW_VERSION}-noble');
    expect(script).toContain("devDependencies['@playwright/test']");
  });
});
