import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';

const pkg = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf8'));

// Tauri expects a fixed port and its own env vars; see https://tauri.app/start/frontend/vite/
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react()],
  // The website on GitHub Pages lives under /one_drop/; the app at the root.
  base: process.env.ONEDROP_WEB_BASE || '/',
  define: { __APP_VERSION__: JSON.stringify(process.env.ONEDROP_VERSION || pkg.version) },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: 'ws', host, port: 1421 } : undefined,
    watch: { ignored: ['**/src-tauri/**'] },
  },
  envPrefix: ['VITE_', 'TAURI_ENV_*'],
  build: {
    // The app also has Quick Drop, the menu bar panel; the website does not.
    rollupOptions: process.env.TAURI_ENV_PLATFORM
      ? { input: { main: 'index.html', panel: 'panel.html' } }
      : undefined,
    target: process.env.TAURI_ENV_PLATFORM === 'windows' ? 'chrome105' : 'safari15',
    minify: !process.env.TAURI_ENV_DEBUG,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
});
