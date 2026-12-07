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

/**
 * Dev mode against a running engine (`pnpm dev` + `lux-engine studio`): the dev
 * server forwards `/ws` (WebSocket) and `/api` to the engine, so the page sees
 * the engine on its own origin exactly as when the engine serves the build: the
 * same-origin probe finds it and the page connects by itself with a local
 * session. The `Host` header is kept (`localhost:5173`), so the engine's
 * same-origin rule (`Origin == http://<Host>`) holds for the proxied requests.
 *
 * `LUX_ENGINE_URL` (default `http://127.0.0.1:7700`, the `studio` default port)
 * selects the engine. `vite preview` never proxies (the e2e mock engine runs there).
 */
function engineTarget(): string {
  const raw = process.env['LUX_ENGINE_URL'] ?? 'http://127.0.0.1:7700';
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new Error(`LUX_ENGINE_URL must be an http(s) URL, got '${raw}'`);
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new Error(`LUX_ENGINE_URL must be an http(s) URL, got '${raw}'`);
  }
  return url.origin;
}

const engineProxy = (() => {
  const target = engineTarget();
  return {
    '/ws': { target, ws: true, changeOrigin: false },
    '/api': { target, changeOrigin: false },
  };
})();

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
    proxy: engineProxy,
  },
  preview: {
    port: 4173,
    strictPort: true,
    headers: crossOriginIsolation,
    // Explicitly none: preview would otherwise inherit `server.proxy`.
    proxy: {},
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
