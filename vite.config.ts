import { defineConfig } from 'vite'

// Tauri expects a fixed port and does not want the dev server to open a browser.
export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: '0.0.0.0',
    // The preview environment proxies through a custom host, so allow it.
    allowedHosts: true,
    hmr: { protocol: 'ws' }
  },
  build: {
    target: 'es2022',
    minify: 'esbuild',
    sourcemap: false
  }
})
