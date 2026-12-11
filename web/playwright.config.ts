import { defineConfig, devices } from '@playwright/test';

/**
 * Real end to end: the app with the real WebAssembly engine, two browsers,
 * a real relay (`target/debug/outis-relay`, started by `e2e/relay.ts`) over
 * WebRTC-direct. Build the engine (`scripts/build-wasm.sh`) and the relay
 * (`cargo build -p outis-relay`) first.
 */
export default defineConfig({
  testDir: 'e2e',
  timeout: 60_000,
  expect: { timeout: 20_000 },
  fullyParallel: false,
  reporter: process.env['CI'] ? 'github' : 'list',
  globalSetup: './e2e/relay.ts',
  use: {
    baseURL: 'http://localhost:4210',
    trace: 'retain-on-failure',
    permissions: ['clipboard-read', 'clipboard-write'],
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  webServer: {
    command: 'npx vite --port 4210 --strictPort',
    url: 'http://localhost:4210',
    reuseExistingServer: !process.env['CI'],
    timeout: 120_000,
  },
});
