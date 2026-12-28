import { defineConfig } from 'vite';
import solid from 'vite-plugin-solid';

// `pnpm dev` talks to a server on this address; override it with PORTERR_DEV_SERVER.
const server = process.env.PORTERR_DEV_SERVER ?? 'http://localhost:8080';

export default defineConfig({
  plugins: [solid()],
  build: { target: 'es2022', assetsInlineLimit: 0 },
  server: { proxy: { '/api': server, '/share': server } },
});
