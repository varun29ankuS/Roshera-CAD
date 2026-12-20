import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { loadConfig, MAX_FILE_BYTES } from '../src/config.js';
import { cleanFileName, extensionOf } from '../src/services/storage.js';
import { makeJob, makeUser, startPortal, type Harness, type Person } from './helpers.js';

let h: Harness;
let client: Person;
let vendor: Person;
let jobId: string;

beforeAll(async () => {
  h = await startPortal(); // MAX_FILE_MB=1 in tests
  client = await makeUser(h, 'client');
  vendor = await makeUser(h, 'vendor');
  jobId = await makeJob(h, client);
});
afterAll(async () => {
  await h.close();
});

const storedFiles = (): string[] => (existsSync(h.config.filesDir) ? readdirSync(h.config.filesDir) : []);

describe('uploading job files', () => {
  it('stores the file under a random name in DATA_DIR/files and lists it on the job', async () => {
    const before = storedFiles().length;
    const res = await client.client.upload(`/api/jobs/${jobId}/files`, 'Bracket Rev B.STEP', 'ISO-10303-21; data');
    expect(res.status).toBe(201);
    const file = (await res.json()) as { id: string; fileName: string; kind: string; sizeBytes: number };
    expect(file).toMatchObject({ fileName: 'Bracket Rev B.STEP', kind: 'model', sizeBytes: 18 });
    const names = storedFiles();
    expect(names.length).toBe(before + 1);
    const newest = names.find((n) => readFileSync(join(h.config.filesDir, n), 'utf8') === 'ISO-10303-21; data');
    expect(newest).toMatch(/^[0-9a-f]{32}$/);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.files.map((f: { id: string }) => f.id)).toContain(file.id);
  });

  it('sends files back only as attachments, never sniffed or cached', async () => {
    const up = await client.client.upload(`/api/jobs/${jobId}/files`, 'drawing "final".pdf', '%PDF-1.7 body');
    const { id } = (await up.json()) as { id: string };
    const res = await client.client.get(`/api/files/${id}`);
    expect(res.status).toBe(200);
    expect(res.headers.get('content-type')).toBe('application/pdf');
    expect(res.headers.get('content-disposition')).toBe(
      `attachment; filename="drawing _final_.pdf"; filename*=UTF-8''drawing%20_final_.pdf`,
    );
    expect(res.headers.get('x-content-type-options')).toBe('nosniff');
    expect(res.headers.get('cache-control')).toBe('private, no-store');
    expect(res.headers.get('content-security-policy')).toContain('sandbox');
    expect(await res.text()).toBe('%PDF-1.7 body');
  });

  it('refuses file types outside the list', async () => {
    for (const name of ['payload.exe', 'page.html', 'image.svg', 'noextension', 'archive.step.zip']) {
      const res = await client.client.upload(`/api/jobs/${jobId}/files`, name, 'x');
      expect(res.status, name).toBe(415);
    }
  });

  it('refuses a file over the size limit before reading it (declared length)', async () => {
    const before = storedFiles().length;
    const big = new Uint8Array(h.config.maxFileBytes + 1);
    const res = await client.client.upload(`/api/jobs/${jobId}/files`, 'big.stl', big);
    expect(res.status).toBe(413);
    expect(storedFiles().length).toBe(before);
  });

  it('stops a streamed upload the moment it passes the limit and leaves no partial file', async () => {
    const before = storedFiles();
    const chunk = new Uint8Array(256 * 1024);
    let sent = 0;
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (sent >= h.config.maxFileBytes * 2) {
          controller.close();
          return;
        }
        sent += chunk.byteLength;
        controller.enqueue(chunk);
      },
    });
    const res = await client.client.request('PUT', `/api/jobs/${jobId}/files?name=stream.stl`, {
      body: stream,
      headers: { 'content-type': 'application/octet-stream' },
    });
    expect(res.status).toBe(413);
    expect(((await res.json()) as { error: string }).error).toBe('file_too_large');
    expect(storedFiles().sort()).toEqual(before.sort());
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.files.map((f: { fileName: string }) => f.fileName)).not.toContain('stream.stl');
  });

  it('refuses empty files and files without a name', async () => {
    expect((await client.client.upload(`/api/jobs/${jobId}/files`, 'empty.step', '')).status).toBe(400);
    const res = await client.client.request('PUT', `/api/jobs/${jobId}/files`, { body: 'x' });
    expect(res.status).toBe(400);
  });

  it('keeps only the base name of a path-like upload name', async () => {
    const res = await client.client.upload(`/api/jobs/${jobId}/files`, '../../etc/passwd/evil.dxf', '0\nSECTION');
    expect(res.status).toBe(201);
    expect(((await res.json()) as { fileName: string }).fileName).toBe('evil.dxf');
  });

  it('only the owning client can upload to a job', async () => {
    const res = await vendor.client.upload(`/api/jobs/${jobId}/files`, 'v.step', 'x');
    expect(res.status).toBe(404);
  });

  it('files can be removed from a draft, but not once the job is sent', async () => {
    const up = await client.client.upload(`/api/jobs/${jobId}/files`, 'remove-me.igs', 'IGES');
    const { id } = (await up.json()) as { id: string };
    const count = storedFiles().length;
    const del = await client.client.request('DELETE', `/api/jobs/${jobId}/files/${id}`);
    expect(del.status).toBe(200);
    expect(storedFiles().length).toBe(count - 1);
    expect((await client.client.get(`/api/files/${id}`)).status).toBe(404);

    const keep = await client.client.upload(`/api/jobs/${jobId}/files`, 'keep.igs', 'IGES');
    const kept = ((await keep.json()) as { id: string }).id;
    await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [vendor.id] });
    expect((await client.client.request('DELETE', `/api/jobs/${jobId}/files/${kept}`)).status).toBe(409);
  });

  it('message attachments obey the same type and size rules', async () => {
    const path = `/api/jobs/${jobId}/threads/${vendor.id}/attachments`;
    expect((await vendor.client.upload(path, 'x.exe', 'x', 'POST')).status).toBe(415);
    expect((await vendor.client.upload(path, 'big.pdf', new Uint8Array(h.config.maxFileBytes + 1), 'POST')).status).toBe(413);
    expect((await vendor.client.upload(path, 'ok.png', 'PNG', 'POST')).status).toBe(201);
  });
});

describe('limits and names', () => {
  it('the default limit is 100 MB a file and cannot be raised above it', () => {
    expect(MAX_FILE_BYTES).toBe(100 * 1024 * 1024);
    expect(loadConfig({}).maxFileBytes).toBe(100 * 1024 * 1024);
    expect(() => loadConfig({ MAX_FILE_MB: '500' })).toThrow(/MAX_FILE_MB/);
  });

  it('reads the last extension, case-insensitively', () => {
    expect(extensionOf('Part.v2.STEP')).toBe('step');
    expect(extensionOf('.hidden')).toBeNull();
    expect(extensionOf('noext')).toBeNull();
  });

  it('cleans names for storage and headers', () => {
    expect(cleanFileName('C:\\Users\\me\\part.step')).toBe('part.step');
    expect(cleanFileName('a\u0000b\r\nc.pdf')).toBe('a_b__c.pdf');
    expect(cleanFileName('...secret.dwg')).toBe('secret.dwg');
    const long = cleanFileName(`${'x'.repeat(300)}.step`);
    expect(long.length).toBe(180);
    expect(long.endsWith('.step')).toBe(true);
  });
});
