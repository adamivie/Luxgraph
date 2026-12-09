import { defineConfig, devices } from '@playwright/test';

/**
 * GPU perf (docs/dev/PERF.md): the 3D preview at 1 M pixels in a browser with
 * hardware acceleration, recorded as JSON for the verification reports. Kept
 * out of `playwright.config.ts` so the regular e2e runs (software rendering in
 * the pinned container) never pick it up: `pnpm e2e:gpu-perf`.
 *
 * Chromium is launched with the GPU enabled and its blocklist ignored; WebGPU
 * is enabled where the platform has it (the viewport tries WebGPU, then
 * WebGL2). `LUX_GPU_PERF_HEADED=1` runs headed (the macOS CI runner has a
 * desktop session; a headed browser is composited and vsynced like a real
 * window). Headless uses the full Chromium build in new headless mode
 * (`channel: 'chromium'`), not the headless shell, which renders WebGL with
 * SwiftShader. The spec reads the renderer string and records whether it is a
 * hardware GPU; it never trusts the flags. `PW_CHROMIUM_PATH` uses a
 * preinstalled browser instead.
 */
const PORT = 4183;
const BASE_URL = `http://127.0.0.1:${String(PORT)}`;
const isCI = process.env['CI'] !== undefined && process.env['CI'] !== '';
const headed = process.env['LUX_GPU_PERF_HEADED'] === '1';
const chromiumPath = process.env['PW_CHROMIUM_PATH'];

const gpuArgs = [
  '--ignore-gpu-blocklist',
  '--enable-gpu-rasterization',
  '--enable-unsafe-webgpu',
  ...(process.platform === 'darwin' ? ['--use-angle=metal'] : []),
];

export default defineConfig({
  testDir: './tests/gpu-perf',
  outputDir: './test-results/gpu-perf-run',
  fullyParallel: false,
  forbidOnly: isCI,
  retries: 0,
  workers: 1,
  reporter: isCI ? [['github'], ['list']] : [['list']],
  timeout: 300_000,
  use: {
    baseURL: BASE_URL,
    trace: 'off',
  },
  projects: [
    {
      name: 'gpu-perf',
      use: {
        ...devices['Desktop Chrome'],
        viewport: { width: 1440, height: 900 },
        deviceScaleFactor: 1,
        colorScheme: 'dark',
        locale: 'en-US',
        timezoneId: 'UTC',
        headless: !headed,
        ...(chromiumPath !== undefined && chromiumPath !== ''
          ? { launchOptions: { executablePath: chromiumPath, args: gpuArgs } }
          : { channel: 'chromium', launchOptions: { args: gpuArgs } }),
      },
    },
  ],
  webServer: {
    command: `pnpm build && pnpm preview --host 127.0.0.1 --port ${String(PORT)} --strictPort`,
    url: BASE_URL,
    reuseExistingServer: !isCI,
    timeout: 180_000,
    stdout: 'ignore',
    stderr: 'pipe',
  },
});
