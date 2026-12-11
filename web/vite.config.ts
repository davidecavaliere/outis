import { VitePWA } from 'vite-plugin-pwa';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  // The port the README and the relay's printed link use.
  server: { port: 4200 },
  build: {
    // The engine is 2.7 MB of WebAssembly; the rest is small.
    chunkSizeWarningLimit: 900,
  },
  resolve: {
    // One copy of each: a second @microphi/di is a second injector.
    dedupe: ['@microphi/di', '@microphi/store', 'reflect-metadata', 'rxjs'],
  },
  plugins: [
    VitePWA({
      // public/manifest.webmanifest is linked from index.html as it is.
      manifest: false,
      // A script file, not an inline one: the CSP allows 'self' scripts only.
      injectRegister: 'script',
      registerType: 'autoUpdate',
      workbox: {
        globPatterns: ['**/*.{js,css,html,wasm,svg,png,ico,webmanifest}'],
        // The retired Angular worker (public/ngsw-worker.js) is not part of the app.
        globIgnores: ['ngsw-worker.js'],
        maximumFileSizeToCacheInBytes: 8 * 1024 * 1024,
        navigateFallback: 'index.html',
        // Take over at once, also from the Angular build's worker.
        skipWaiting: true,
        clientsClaim: true,
        cleanupOutdatedCaches: true,
      },
    }),
  ],
  test: {
    globals: true,
    environment: 'jsdom',
    include: ['src/**/*.spec.ts'],
  },
});
