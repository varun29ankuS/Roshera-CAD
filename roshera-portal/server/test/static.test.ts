import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { startPortal, type Harness } from './helpers.js';

// The server also serves the built web app (one process). A stand-in build folder is enough to
// test the serving rules; the real build is produced by `npm run build`.

let h: Harness;
let web: string;
let outside: string;

beforeAll(async () => {
  const root = mkdtempSync(join(tmpdir(), 'roshera-portal-web-'));
  web = join(root, 'dist');
  outside = join(root, 'secret.txt');
  mkdirSync(join(web, 'assets'), { recursive: true });
  writeFileSync(join(web, 'index.html'), '<!doctype html><div id="root"></div>');
  writeFileSync(join(web, 'assets', 'index-abc.js'), 'console.log(1)');
  writeFileSync(join(web, 'assets', 'part-abc.webp'), 'RIFF....WEBP');
  writeFileSync(outside, 'not for the web');
  h = await startPortal({}, { webDistDir: web });
});
afterAll(async () => {
  await h.close();
  rmSync(join(web, '..'), { recursive: true, force: true });
});

describe('serving the web app', () => {
  it('serves index.html for app routes, with the page security headers', async () => {
    for (const path of ['/', '/jobs/123', '/admin/users/x', '/login?next=%2Fjobs%2F1', '/sign-in']) {
      const res = await h.client().get(path);
      expect(res.status, path).toBe(200);
      expect(await res.text()).toContain('id="root"');
      expect(res.headers.get('content-security-policy')).toContain("frame-ancestors 'none'");
      expect(res.headers.get('x-frame-options')).toBe('DENY');
      expect(res.headers.get('x-content-type-options')).toBe('nosniff');
    }
  });

  it('serves built assets with long caching', async () => {
    const res = await h.client().get('/assets/index-abc.js');
    expect(res.status).toBe(200);
    expect(res.headers.get('content-type')).toMatch(/javascript/);
    expect(res.headers.get('cache-control')).toContain('immutable');
  });

  it('serves the welcome page pictures (WebP) as images', async () => {
    const webp = await h.client().get('/assets/part-abc.webp');
    expect(webp.status).toBe(200);
    expect(webp.headers.get('content-type')).toBe('image/webp');
  });

  it('never serves anything outside the build folder', async () => {
    for (const path of ['/../secret.txt', '/%2e%2e/secret.txt', '/assets/%2e%2e%2f%2e%2e%2fsecret.txt', '/..%5csecret.txt']) {
      const res = await h.client().get(path);
      expect(await res.text(), path).not.toContain('not for the web');
    }
  });

  it('never serves uploaded files or the database from the web root', async () => {
    for (const path of ['/data/portal.sqlite', '/portal.sqlite', '/files/x']) {
      const res = await h.client().get(path);
      expect(await res.text(), path).not.toContain('SQLite format');
    }
    expect((await h.client().get('/data/portal.sqlite')).status).toBe(404);
  });

  it('unknown API routes answer JSON 404, not the app', async () => {
    const res = await h.client().get('/api/nothing-here');
    expect(res.status).toBe(404);
    expect(((await res.json()) as { error: string }).error).toBe('not_found');
  });
});
