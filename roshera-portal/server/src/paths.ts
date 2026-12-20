import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// This file sits at server/src/paths.ts (tests) or server/dist/paths.js (built), so the server
// package root is one level up either way.
export const SERVER_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const PORTAL_ROOT = resolve(SERVER_ROOT, '..');
export const MIGRATIONS_DIR = join(SERVER_ROOT, 'drizzle');
export const WEB_DIST_DIR = join(PORTAL_ROOT, 'web', 'dist');
export const ENV_FILE = join(PORTAL_ROOT, '.env');
