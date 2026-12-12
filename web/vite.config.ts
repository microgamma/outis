import purgeCSSPlugin from '@fullhuman/postcss-purgecss';
import type { Plugin } from 'postcss';
import { VitePWA } from 'vite-plugin-pwa';
import { defineConfig } from 'vitest/config';

// shared.scss pulls in every @microphi/styles utility; keep only the ones the
// templates name. The o- roles are also set from strings the scan can miss.
const purge = purgeCSSPlugin({
  content: ['index.html', 'src/**/*.ts'],
  safelist: { standard: [/^o-/] },
}) as Plugin;
const purgeShared: Plugin = {
  postcssPlugin: 'purge-shared',
  OnceExit(root, helpers) {
    if (root.source?.input.file?.split('?')[0].endsWith('/styles/shared.scss')) {
      return purge.OnceExit?.(root, helpers);
    }
  },
};

export default defineConfig(({ command }) => ({
  // Dev keeps every utility, so a new class works without a restart.
  css: { postcss: { plugins: command === 'build' ? [purgeShared] : [] } },
  // The port the README and the relay's printed link use.
  server: { port: 4200 },
  build: {
    // js-libp2p and viem make one large chunk; the protocol core is its own .wasm.
    chunkSizeWarningLimit: 1000,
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
}));
