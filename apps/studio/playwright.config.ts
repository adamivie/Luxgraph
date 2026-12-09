import { defineConfig, devices } from '@playwright/test';

/**
 * Playwright: functional e2e (`tests/e2e`) and visual goldens (`tests/visual`,
 * 07 §7.11 VD-1…VD-10), both on Chromium against the production build served
 * by `vite preview`.
 *
 * Determinism (07 §7.11): fixed 1440×900 viewport at DPR 1, reduced motion
 * emulated (tests that exercise motion opt out per test), dark colour scheme,
 * fixed locale/timezone. Goldens live next to the specs in `__screenshots__/`
 * and are generated and checked only inside the pinned Playwright image
 * (`pnpm e2e:docker` / `pnpm e2e:docker:update`; the CI `studio-e2e` job runs
 * in the same image). Update them only together with a token/recipe change.
 *
 * Projects: `e2e`, `visual` and `perf` (`pnpm e2e`) run against `vite preview`
 * and a mock engine (`perf`, the timing budgets, alone after the other two); `real` (`pnpm e2e:real`) runs against the real engine binary
 * (`cargo build -p lux-engine -p lux-recv` first, or `LUX_ENGINE_BIN` /
 * `LUX_RECV_BIN`), which serves the same `dist/` build.
 *
 * Browser: the Chromium build that matches the pinned `@playwright/test`
 * (`pnpm exec playwright install chromium` in CI). Set `PW_CHROMIUM_PATH` to
 * use a preinstalled binary instead.
 */
const PORT = 4173;
const BASE_URL = `http://127.0.0.1:${String(PORT)}`;
const isCI = process.env['CI'] !== undefined && process.env['CI'] !== '';
const chromiumPath = process.env['PW_CHROMIUM_PATH'];
/** Specs that assert timing budgets: run by the `perf` project only. */
const PERF_SPECS = /(^|[\\/])(graph-)?perf\.spec\.ts$/;

const chromium = {
  ...devices['Desktop Chrome'],
  viewport: { width: 1440, height: 900 },
  deviceScaleFactor: 1,
  colorScheme: 'dark' as const,
  reducedMotion: 'reduce' as const,
  locale: 'en-US',
  timezoneId: 'UTC',
  ...(chromiumPath !== undefined && chromiumPath !== '' ? { launchOptions: { executablePath: chromiumPath } } : {}),
};

export default defineConfig({
  testDir: './tests',
  outputDir: './test-results',
  fullyParallel: true,
  forbidOnly: isCI,
  retries: isCI ? 1 : 0,
  reporter: isCI ? [['github'], ['html', { open: 'never' }]] : [['list']],
  snapshotPathTemplate: '{testDir}/{testFileDir}/__screenshots__/{testFilePath}/{arg}{ext}',
  expect: {
    toHaveScreenshot: {
      // 07 §7.11: ≤ 0.1 % differing pixels.
      maxDiffPixelRatio: 0.001,
      animations: 'disabled',
      caret: 'hide',
      scale: 'css',
    },
  },
  use: {
    baseURL: BASE_URL,
    trace: 'retain-on-failure',
  },
  projects: [
    // Mock engine only.
    { name: 'e2e', testDir: './tests/e2e', testIgnore: PERF_SPECS, use: chromium },
    { name: 'visual', testDir: './tests/visual', use: chromium },
    // Timing budgets (main-thread lag p95, frame counts): measured alone, after `e2e` and
    // `visual` have finished and one test at a time, so a second worker's page never shares
    // the CPU with the page being measured (the CI image renders in software, where that
    // contention alone moved the 500-node pan/zoom p95 across its 50 ms budget).
    {
      name: 'perf',
      testDir: './tests/e2e',
      testMatch: PERF_SPECS,
      use: chromium,
      workers: 1,
      dependencies: ['e2e', 'visual'],
    },
    // The real app (`pnpm e2e:real`): each test starts the real `lux-engine studio` serving this
    // build on its own origin (tests/real/fixtures/engine.ts). Functional, not pixel-golden.
    // One test at a time: the engines bind the Art-Net source port and lux-recv binds the
    // protocol ports, and debug engines run real-time threads.
    { name: 'real', testDir: './tests/real', use: chromium, workers: 1, timeout: 90_000 },
  ],
  webServer: {
    command: 'pnpm build && pnpm preview --host 127.0.0.1',
    url: BASE_URL,
    reuseExistingServer: !isCI,
    timeout: 120_000,
    stdout: 'ignore',
    stderr: 'pipe',
  },
});
