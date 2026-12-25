import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import type { Plugin } from 'vite';

// Electron main only accepts http://127.0.0.1:<canonical port>/ as VITE_DEV_SERVER_URL.
// Keep Vite bound to that exact loopback origin with strictPort so dev-only HTML
// relaxation cannot be applied to any other host or port.
const DEV_HOST = '127.0.0.1';

// Exact strict CSP meta content from index.html (never modified on disk).
// Production vite build keeps this meta verbatim; only the in-memory dev HTML omits it
// so Vite's inline React Refresh preamble and loopback HMR can run in Electron dev mode.
const STRICT_CSP_CONTENT = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https://*.cursecdn.com https://*.akamai.net https://cdn.modrinth.com; connect-src 'self'; font-src 'self' data:; object-src 'none'; base-uri 'none'; form-action 'none'";

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

const STRICT_CSP_META = new RegExp(
  `^[ \\t]*<meta\\s+http-equiv="Content-Security-Policy"\\s+content="${escapeRegExp(STRICT_CSP_CONTENT)}"\\s*\\/?>[ \\t]*\\r?\\n`,
  'im',
);

function devCspRelaxation(): Plugin {
  return {
    name: 'startrail-dev-csp-relaxation',
    apply: 'serve',
    transformIndexHtml: {
      order: 'pre',
      handler(html, ctx) {
        const server = ctx.server;
        if (!server) return html;
        const config = server.config.server;
        const address = server.httpServer?.address();
        const boundHost = address && typeof address === 'object' ? address.address : '';
        const port = address && typeof address === 'object' ? address.port : undefined;
        const isDevLoopback =
          config.host === DEV_HOST &&
          config.strictPort === true &&
          Array.isArray(config.allowedHosts) &&
          config.allowedHosts.length === 1 &&
          config.allowedHosts[0] === DEV_HOST &&
          boundHost === DEV_HOST &&
          typeof port === 'number' &&
          Number.isInteger(port) && port >= 1 && port <= 65535 &&
          String(port) === String(config.port);
        if (!isDevLoopback) return html;
        // Precise match: removes only the strict CSP meta line, never other meta tags.
        return html.replace(STRICT_CSP_META, '');
      },
    },
  };
}

export default defineConfig({
  plugins: [devCspRelaxation(), react()],
  base: './',
  build: {
    outDir: 'dist-renderer',
    emptyOutDir: true,
    sourcemap: false,
  },
  server: {
    host: DEV_HOST,
    port: 5173,
    strictPort: true,
    allowedHosts: [DEV_HOST],
  },
  test: {
    include: ['tests/**/*.test.ts'],
    environment: 'node',
    testTimeout: 30000,
  },
});
