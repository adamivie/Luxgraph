import { fileURLToPath } from 'node:url';

import { ESLint } from 'eslint';
import tseslint from 'typescript-eslint';
import { describe, expect, it } from 'vitest';

/**
 * Exercises the real `eslint.config.js`: where the token rules apply, which
 * files are exempt, and the module-boundary import rules. Type-aware rules are
 * disabled so virtual (non-existent) files can be linted.
 */
const cwd = fileURLToPath(new URL('..', import.meta.url));
const eslint = new ESLint({ cwd, overrideConfig: tseslint.configs.disableTypeChecked });

async function ruleIds(filePath: string, code: string): Promise<string[]> {
  const [result] = await eslint.lintText(code, { filePath });
  return (result?.messages ?? []).map((m) => m.ruleId ?? `fatal: ${m.message}`);
}

const RAW_COLOR = `export const a = { color: '#ff0000' };\n`;
const RAW_SHADOW = `export const a = { boxShadow: vars.x ? '0 0 1px var(--c)' : 'none' };\ndeclare const vars: { x: boolean };\n`;

describe('eslint.config.js: design-token rules', () => {
  it('flags raw colours and shadows in app source', async () => {
    expect(await ruleIds('src/shell/Thing.tsx', RAW_COLOR)).toEqual(['luxgraph/no-raw-color']);
    expect(await ruleIds('src/shell/Thing.tsx', RAW_SHADOW)).toEqual(['luxgraph/no-raw-shadow']);
  });

  it('exempts tokens.ts from both rules', async () => {
    expect(await ruleIds('src/design/tokens.ts', RAW_COLOR)).toEqual([]);
    expect(await ruleIds('src/design/tokens.ts', RAW_SHADOW)).toEqual([]);
  });

  it('lets recipes.css.ts compose shadows but not invent colours', async () => {
    expect(await ruleIds('src/design/recipes.css.ts', RAW_SHADOW)).toEqual([]);
    expect(await ruleIds('src/design/recipes.css.ts', RAW_COLOR)).toEqual(['luxgraph/no-raw-color']);
  });

  it('does not apply to tests outside src/', async () => {
    expect(await ruleIds('tests/e2e/x.spec.ts', RAW_COLOR)).toEqual([]);
  });
});

describe('eslint.config.js: module boundaries', () => {
  const imp = (spec: string) => `import * as m from '${spec}';\nexport const x = m;\n`;

  it.each([
    ['src/net/a.ts', 'react'],
    ['src/net/a.ts', '@/state'],
    ['src/design/a.ts', '@/state'],
    ['src/design/a.ts', '@/net'],
    ['src/state/a.ts', '@/shell'],
    ['src/state/a.ts', '@/design'],
    ['src/preview/a.ts', '@/state'],
    ['src/preview/a.ts', '@/net'],
    ['src/preview/a.ts', 'react'],
    ['src/router/a.ts', '@/design'],
    ['src/shell/a.ts', '@/routes'],
    ['src/shell/a.ts', '@/net/core'],
    ['src/shell/a.ts', '../net/core'],
    ['src/shell/a.ts', '@/shell'],
  ])('%s may not import %s', async (file, spec) => {
    expect(await ruleIds(file, imp(spec))).toEqual(['no-restricted-imports']);
  });

  it.each([
    ['src/state/a.ts', '@/net'],
    ['src/net/a.ts', '@/preview'],
    ['src/shell/a.ts', '@/state'],
    ['src/shell/a.ts', '@/design'],
    ['src/shell/a.ts', './local'],
    ['src/routes/a.ts', '@/shell'],
    ['src/app/a.ts', '@/routes'],
    ['src/design/a.ts', '@/router'],
  ])('%s may import %s', async (file, spec) => {
    expect(await ruleIds(file, imp(spec))).toEqual([]);
  });
});
