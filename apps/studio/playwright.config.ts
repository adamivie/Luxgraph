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
 * Browser: the Chromium build that matches the pinned `@playwright/test`
 * (`pnpm exec playwright install chromium` in CI). Set `PW_CHROMIUM_PATH` to
 * use a preinstalled binary instead.
 */
const PORT = 4173;
const BASE_URL = `http://127.0.0.1:${String(PORT)}`;
const isCI = process.env['CI'] !== undefined && process.env['CI'] !== '';
const chromiumPath = process.env['PW_CHROMIUM_PATH'];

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
    { name: 'e2e', testDir: './tests/e2e', use: chromium },
    { name: 'visual', testDir: './tests/visual', use: chromium },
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
