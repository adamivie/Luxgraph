// @ts-check
import js from '@eslint/js';
import { defineConfig } from 'eslint/config';
import prettier from 'eslint-config-prettier';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import tseslint from 'typescript-eslint';

import luxgraph from './eslint-rules/index.js';

/**
 * Module boundaries (see docs/dev/M1b-frontend.md). Each top-level folder in
 * `src/` is a module; a module may import only the modules listed here, and
 * only through their public barrel (`@/net`, never `@/net/rpc` or `../net/rpc`).
 * Lazy route chunks use dynamic `import('@/x/Page')`, which this rule does not
 * restrict (code splitting needs the deep path).
 *
 * @type {Record<string, readonly string[]>}
 */
const MODULE_DEPS = {
  router: [],
  design: ['router'],
  // net routes LXB1 frames to the preview decoders (07 §3.4), so net → preview; preview is pure
  // codec/worker code and needs no transport types.
  net: ['preview'],
  preview: ['design'],
  state: ['net', 'preview'],
  shell: ['design', 'net', 'preview', 'state', 'router'],
  // M1c (docs/dev/M1c-frontend.md §2): pure Document read models + command builders; the 3D/2D
  // viewport renderer (worker code); the mode views, injected into the shell by `routes`.
  model: ['net'],
  viewport: ['preview'],
  views: ['design', 'net', 'preview', 'state', 'router', 'shell', 'model', 'viewport'],
  routes: ['shell', 'design', 'router', 'views'],
  // M1c-B3 (docs/dev/M1c-B3.md §4.7): the Tauri implementation of the shell's DesktopHost; only
  // `app` (the composition root) wires it in, and `@tauri-apps/api` is imported nowhere else.
  platform: ['shell', 'net'],
  app: ['routes', 'router', 'design', 'state', 'shell', 'net', 'preview', 'platform'],
};
const MODULES = Object.keys(MODULE_DEPS);

/** Packages a module must not use (net and preview run in workers: no React/DOM-tree libraries). */
/** @type {Record<string, readonly string[]>} */
const MODULE_BANNED_PACKAGES = {
  net: ['react', 'react-dom', 'zustand', '@vanilla-extract/css'],
  preview: ['react', 'react-dom', 'zustand'],
  model: ['react', 'react-dom', 'zustand', '@vanilla-extract/css'],
  viewport: ['react', 'react-dom', 'zustand', '@vanilla-extract/css'],
  platform: ['react', 'react-dom', 'zustand', '@vanilla-extract/css'],
};

/**
 * @param {string} mod
 * @returns {import('eslint').Linter.RulesRecord}
 */
function boundaryRule(mod) {
  const allowed = new Set(MODULE_DEPS[mod] ?? []);
  /** @type {Array<{ regex: string, message: string }>} */
  const patterns = [];
  for (const other of MODULES) {
    if (other === mod) {
      patterns.push({
        regex: `^@/${other}(/|$)`,
        message: `Inside '${mod}' use relative imports, not '@/${other}'.`,
      });
      continue;
    }
    // Relative imports must never leave the module.
    patterns.push({
      regex: `^(\\.\\./)+${other}(/|$)`,
      message: `Import other modules through '@/<module>', never with a relative path.`,
    });
    if (allowed.has(other)) {
      patterns.push({
        regex: `^@/${other}/`,
        message: `Import '${other}' through its public barrel '@/${other}' only.`,
      });
    } else {
      patterns.push({
        regex: `^@/${other}(/|$)`,
        message: `Module '${mod}' may not depend on '${other}' (allowed: ${[...allowed].join(', ') || 'none'}). See docs/dev/M1b-frontend.md.`,
      });
    }
  }
  const banned = MODULE_BANNED_PACKAGES[mod] ?? [];
  return {
    'no-restricted-imports': [
      'error',
      {
        paths: banned.map((name) => ({ name, message: `Module '${mod}' must stay framework-free (07 §3.3).` })),
        patterns,
      },
    ],
  };
}

export default defineConfig(
  {
    ignores: [
      'dist/**',
      'node_modules/**',
      'playwright-report/**',
      'test-results/**',
      'src/gen/**',
      '**/*.d.ts',
      // The Tauri shell (Rust; M1c-B3): generated schemas, staged sidecar binaries, icons.
      'src-tauri/gen/**',
      'src-tauri/binaries/**',
      'src-tauri/icons/**',
    ],
  },
  {
    linterOptions: { reportUnusedDisableDirectives: 'error' },
  },
  js.configs.recommended,
  tseslint.configs.strictTypeChecked,
  tseslint.configs.stylisticTypeChecked,
  {
    languageOptions: {
      ecmaVersion: 2023,
      sourceType: 'module',
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    rules: {
      eqeqeq: ['error', 'always'],
      'no-console': ['error', { allow: ['warn', 'error'] }],
      'prefer-const': 'error',
      '@typescript-eslint/consistent-type-imports': ['error', { fixStyle: 'inline-type-imports' }],
      '@typescript-eslint/no-explicit-any': 'error',
      '@typescript-eslint/no-unused-vars': [
        'error',
        { argsIgnorePattern: '^_', varsIgnorePattern: '^_', caughtErrorsIgnorePattern: '^_' },
      ],
      '@typescript-eslint/restrict-template-expressions': ['error', { allowNumber: true }],
      '@typescript-eslint/switch-exhaustiveness-check': 'error',
    },
  },
  // Browser code (app + workers).
  {
    files: ['src/**/*.{ts,tsx}', 'tests/unit/**/*.{ts,tsx}', 'tests/setup/**/*.ts'],
    extends: [reactHooks.configs.flat.recommended],
    languageOptions: { globals: { ...globals.browser } },
  },
  // Node-side tooling and config files.
  {
    files: [
      '*.{js,ts}',
      'eslint-rules/**/*.{js,ts}',
      'tests/node/**/*.ts',
      'tests/e2e/**/*.ts',
      'tests/real/**/*.ts',
      'tests/visual/**/*.ts',
      'tests/gpu-perf/**/*.ts',
      'src-tauri/scripts/**/*.mjs',
    ],
    languageOptions: { globals: { ...globals.node } },
  },
  // Design-token discipline (07 §7.1, spine §16). Applies to all app source.
  {
    files: ['src/**/*.{ts,tsx}'],
    plugins: { luxgraph },
    rules: {
      'luxgraph/no-raw-color': 'error',
      'luxgraph/no-raw-shadow': 'error',
    },
  },
  // Tests assert token values and never ship styling.
  {
    files: ['src/**/*.test.{ts,tsx}'],
    rules: {
      'luxgraph/no-raw-color': 'off',
      'luxgraph/no-raw-shadow': 'off',
    },
  },
  // tokens.ts is THE source of colours, shadows and filters.
  {
    files: ['src/design/tokens.ts'],
    rules: {
      'luxgraph/no-raw-color': 'off',
      'luxgraph/no-raw-shadow': 'off',
    },
  },
  // recipes.css.ts composes shadows/filters from tokens (but still may not invent colours).
  {
    files: ['src/design/recipes.css.ts'],
    rules: {
      'luxgraph/no-raw-shadow': 'off',
    },
  },
  // Module boundaries.
  MODULES.map((mod) => ({
    files: [`src/${mod}/**/*.{ts,tsx}`],
    rules: boundaryRule(mod),
  })),
  {
    files: ['src/*.{ts,tsx}'],
    rules: boundaryRule('app'),
  },
  prettier,
);
