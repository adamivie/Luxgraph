/// <reference types="vitest/config" />
import { fileURLToPath } from 'node:url';

import { vanillaExtractPlugin } from '@vanilla-extract/vite-plugin';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

const src = fileURLToPath(new URL('./src', import.meta.url));

/**
 * One config for dev, build and unit tests (vitest reads the `test` block).
 *
 * - `@/` is the only path alias and maps to `src/` (mirrored in tsconfig.app.json).
 * - Workers are ES modules (`new Worker(new URL('./x.worker.ts', import.meta.url), { type: 'module' })`).
 * - COOP/COEP are set in dev/preview so `SharedArrayBuffer` is available for the
 *   LiveBus (07 §3.3); the engine's web server must send the same headers.
 */
const crossOriginIsolation = {
  'Cross-Origin-Opener-Policy': 'same-origin',
  'Cross-Origin-Embedder-Policy': 'require-corp',
} as const;

export default defineConfig({
  plugins: [react(), vanillaExtractPlugin()],
  resolve: {
    alias: { '@': src },
  },
  worker: {
    format: 'es',
  },
  server: {
    port: 5173,
    strictPort: true,
    headers: crossOriginIsolation,
  },
  preview: {
    port: 4173,
    strictPort: true,
    headers: crossOriginIsolation,
  },
  build: {
    target: 'es2023',
    sourcemap: true,
  },
  test: {
    projects: [
      {
        extends: true,
        test: {
          name: 'unit',
          environment: 'jsdom',
          include: ['src/**/*.test.{ts,tsx}', 'tests/unit/**/*.test.{ts,tsx}'],
          setupFiles: ['./tests/setup/vitest.setup.ts'],
          restoreMocks: true,
          unstubGlobals: true,
        },
      },
      {
        extends: true,
        test: {
          name: 'node',
          environment: 'node',
          include: ['eslint-rules/**/*.test.ts', 'tests/node/**/*.test.ts'],
        },
      },
    ],
  },
});
