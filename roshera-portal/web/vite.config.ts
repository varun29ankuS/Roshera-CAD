import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// The built app is served by the portal server (one process); there is no separate web server.
export default defineConfig({
  plugins: [react()],
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
  },
  test: {
    include: ['test/**/*.test.ts'],
    environment: 'node',
  },
});
