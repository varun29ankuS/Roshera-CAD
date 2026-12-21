import { readFile } from 'node:fs/promises';
import { extname, join, normalize, sep } from 'node:path';
import type { Hono } from 'hono';
import type { AppEnv, Deps } from '../context.js';

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.webp': 'image/webp',
  '.ico': 'image/x-icon',
  '.woff2': 'font/woff2',
  '.json': 'application/json',
  '.txt': 'text/plain; charset=utf-8',
  '.webmanifest': 'application/manifest+json',
};

/**
 * Serve the built web app (web/dist) for every non-API GET. Paths that are not files get
 * index.html, so the browser's router handles /jobs/123 and friends. Nothing outside web/dist can
 * be reached: the resolved path must stay inside it.
 */
export function serveWebApp(app: Hono<AppEnv>, deps: Deps): void {
  const root = deps.config.webDistDir;
  app.get('*', async (c) => {
    if (root === null) {
      return c.text('The web app is not built yet. Run `npm run build` in roshera-portal, then restart.', 503);
    }
    let decoded: string;
    try {
      decoded = decodeURIComponent(c.req.path);
    } catch {
      return c.text('Bad path', 400);
    }
    const candidate = normalize(join(root, decoded));
    const inside = candidate === root || candidate.startsWith(root + sep);
    const ext = extname(candidate);
    if (inside && ext !== '') {
      try {
        const body = await readFile(candidate);
        const immutable = decoded.startsWith('/assets/');
        return c.body(body, 200, {
          'Content-Type': TYPES[ext] ?? 'application/octet-stream',
          'Cache-Control': immutable ? 'public, max-age=31536000, immutable' : 'no-cache',
        });
      } catch {
        return c.text('Not found', 404);
      }
    }
    const index = await readFile(join(root, 'index.html'));
    return c.body(index, 200, { 'Content-Type': TYPES['.html'] ?? 'text/html', 'Cache-Control': 'no-cache' });
  });
}
