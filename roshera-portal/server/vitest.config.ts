import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    include: ['test/**/*.test.ts'],
    // Each test file starts its own server, database and data folder; one file at a time keeps
    // memory low (every argon2 hash takes about 19 MiB) and the temp folders free to delete on Windows.
    fileParallelism: false,
    maxWorkers: 1,
    testTimeout: 30_000,
    hookTimeout: 30_000,
  },
});
