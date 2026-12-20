// The privacy rules, each tried through real HTTP. One job is set up for client A with two
// competing shops (vendor A and vendor B) who have both quoted and both talked to the client,
// plus outsiders who must see nothing: another client, a shop the job was not sent to, a pending
// account and a suspended account.

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import {
  makeJob,
  makeUser,
  quoteBody,
  readEvents,
  startPortal,
  type Harness,
  type Person,
} from './helpers.js';

let h: Harness;
let clientA: Person;
let clientB: Person;
let vendorA: Person;
let vendorB: Person;
let vendorC: Person; // approved, never sent the job
let pendingVendor: Person;
let suspendedClient: Person;
let jobId: string;
let fileId: string;
let quoteA: string;
let quoteB: string;
let attachmentA: string; // vendor A's attachment in its own thread
let attachmentClientToB: string; // the client's attachment in vendor B's thread

beforeAll(async () => {
  h = await startPortal();
  clientA = await makeUser(h, 'client', { name: 'Client A' });
  clientB = await makeUser(h, 'client', { name: 'Client B' });
  vendorA = await makeUser(h, 'vendor', { name: 'Vendor A', city: 'Pune' });
  vendorB = await makeUser(h, 'vendor', { name: 'Vendor B', city: 'Chennai' });
  vendorC = await makeUser(h, 'vendor', { name: 'Vendor C', city: 'Pune' });
  pendingVendor = await makeUser(h, 'vendor', { name: 'Pending Shop', approve: false });
  suspendedClient = await makeUser(h, 'client', { name: 'Suspended Client' });

  jobId = await makeJob(h, clientA, 'Secret housing');
  const up = await clientA.client.upload(`/api/jobs/${jobId}/files`, 'housing.step', 'ISO-10303-21; secret geometry');
  expect(up.status).toBe(201);
  fileId = ((await up.json()) as { id: string }).id;
  await clientA.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [vendorA.id, vendorB.id] });

  quoteA = (await vendorA.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h, '11000'))).id;
  quoteB = (await vendorB.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h, '9900'))).id;

  await vendorA.client.postOk(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'Vendor A private note' });
  const att = await vendorA.client.upload(
    `/api/jobs/${jobId}/threads/${vendorA.id}/attachments`,
    'a-process-sheet.pdf',
    '%PDF vendor A process',
    'POST',
  );
  expect(att.status).toBe(201);
  attachmentA = ((await att.json()) as { id: string }).id;
  await vendorB.client.postOk(`/api/jobs/${jobId}/threads/${vendorB.id}/messages`, { body: 'Vendor B private note' });
  const att2 = await clientA.client.upload(
    `/api/jobs/${jobId}/threads/${vendorB.id}/attachments`,
    'for-b-only.pdf',
    '%PDF for vendor B',
    'POST',
  );
  expect(att2.status).toBe(201);
  attachmentClientToB = ((await att2.json()) as { id: string }).id;

  await h.admin.postOk(`/api/admin/users/${suspendedClient.id}/suspend`);
  // A suspended account's sessions end; sign it in again to prove it still gets nothing.
  await suspendedClient.client.login(suspendedClient.email, 'correct horse battery');
});

afterAll(async () => {
  await h.close();
});

describe('a vendor sees only its own quote, thread and files on a shared job', () => {
  it('vendor B does not see vendor A in the job, nor its quote', async () => {
    const view = await vendorB.client.getJson(`/api/jobs/${jobId}`);
    expect(view.access).toBe('vendor');
    expect(view.quotes.map((q: { id: string }) => q.id)).toEqual([quoteB]);
    expect(view).not.toHaveProperty('vendors');
    expect(view.job).not.toHaveProperty('awardedVendorId');
    const text = JSON.stringify(view);
    expect(text).not.toContain(vendorA.id);
    expect(text).not.toContain('Vendor A');
    expect(text).not.toContain('11000');
  });

  it("vendor B cannot read or write vendor A's thread", async () => {
    expect((await vendorB.client.get(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`)).status).toBe(404);
    expect((await vendorB.client.post(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'hi' })).status).toBe(404);
    expect((await vendorB.client.post(`/api/jobs/${jobId}/threads/${vendorA.id}/read`)).status).toBe(404);
  });

  it("vendor B cannot download an attachment from vendor A's thread", async () => {
    expect((await vendorB.client.get(`/api/messages/${attachmentA}/attachment`)).status).toBe(404);
    expect((await vendorA.client.get(`/api/messages/${attachmentClientToB}/attachment`)).status).toBe(404);
  });

  it("vendor B cannot withdraw vendor A's quote", async () => {
    expect((await vendorB.client.post(`/api/jobs/${jobId}/quotes/${quoteA}/withdraw`)).status).toBe(404);
  });

  it('vendor B can download the job file it was sent, and its own thread works', async () => {
    const res = await vendorB.client.get(`/api/files/${fileId}`);
    expect(res.status).toBe(200);
    expect(await res.text()).toBe('ISO-10303-21; secret geometry');
    const thread = await vendorB.client.getJson(`/api/jobs/${jobId}/threads/${vendorB.id}/messages`);
    expect(thread.map((m: { body: string }) => m.body)).toEqual(['Vendor B private note', '']);
    expect(JSON.stringify(thread)).not.toContain('Vendor A private note');
  });

  it("vendor B's unread count does not include vendor A's thread", async () => {
    await clientA.client.postOk(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'Only for A' });
    const list = await vendorB.client.getJson<Array<{ id: string; unread: number }>>('/api/jobs');
    // The client's attachment in B's thread is the one unread message B has.
    expect(list.find((j) => j.id === jobId)?.unread).toBe(1);
    const view = await vendorB.client.getJson(`/api/jobs/${jobId}`);
    expect(view.unread).toBe(1);
  });

  it("vendor B's job list shows no other shops' numbers", async () => {
    const list = await vendorB.client.getJson<Array<Record<string, unknown>>>('/api/jobs');
    const item = list.find((j) => j.id === jobId);
    expect(item).toBeDefined();
    expect(item).not.toHaveProperty('quoteCount');
    expect(item).not.toHaveProperty('vendorCount');
  });

  it("vendor B's live stream hears nothing of vendor A's quote or messages", async () => {
    const streamB = await vendorB.client.get('/api/events');
    const streamA = await vendorA.client.get('/api/events');
    expect(streamB.status).toBe(200);
    // Vendor A revises its quote and the client writes to vendor A.
    await vendorA.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '10800'));
    await clientA.client.postOk(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'Thanks A' });
    const [eventsA, eventsB] = await Promise.all([readEvents(streamA, 1500, 3), readEvents(streamB, 1500)]);
    expect(eventsA.map((e) => e.event)).toEqual(['ready', 'quote', 'message']);
    expect(eventsB.map((e) => e.event)).toEqual(['ready']);
  });
});

describe('a shop the job was not sent to sees nothing of it', () => {
  it('no job, no files, no threads, no quotes, not in its list', async () => {
    expect((await vendorC.client.get(`/api/jobs/${jobId}`)).status).toBe(404);
    expect((await vendorC.client.get(`/api/files/${fileId}`)).status).toBe(404);
    expect((await vendorC.client.get(`/api/jobs/${jobId}/threads/${vendorC.id}/messages`)).status).toBe(404);
    expect((await vendorC.client.get(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`)).status).toBe(404);
    expect((await vendorC.client.get(`/api/messages/${attachmentA}/attachment`)).status).toBe(404);
    expect((await vendorC.client.post(`/api/jobs/${jobId}/quotes`, quoteBody(h))).status).toBe(404);
    expect((await vendorC.client.post(`/api/jobs/${jobId}/decline`)).status).toBe(404);
    const list = await vendorC.client.getJson<Array<{ id: string }>>('/api/jobs');
    expect(list.map((j) => j.id)).not.toContain(jobId);
  });
});

describe("a client cannot read another client's job", () => {
  it('no job, files, threads, attachments or actions', async () => {
    expect((await clientB.client.get(`/api/jobs/${jobId}`)).status).toBe(404);
    expect((await clientB.client.get(`/api/files/${fileId}`)).status).toBe(404);
    expect((await clientB.client.get(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`)).status).toBe(404);
    expect((await clientB.client.get(`/api/messages/${attachmentA}/attachment`)).status).toBe(404);
    expect((await clientB.client.post(`/api/jobs/${jobId}/quotes/${quoteA}/accept`)).status).toBe(404);
    expect((await clientB.client.post(`/api/jobs/${jobId}/send`, { vendorIds: [vendorC.id] })).status).toBe(404);
    expect((await clientB.client.patch(`/api/jobs/${jobId}`, { title: 'x', material: 'x', quantity: 1, neededBy: null, notes: '' })).status).toBe(404);
    expect((await clientB.client.upload(`/api/jobs/${jobId}/files`, 'x.step', 'x')).status).toBe(404);
    const list = await clientB.client.getJson<Array<{ id: string }>>('/api/jobs');
    expect(list.map((j) => j.id)).not.toContain(jobId);
  });
});

describe('pending and suspended accounts get nothing', () => {
  for (const who of ['pending', 'suspended'] as const) {
    it(`${who}: only its own account, nothing else`, async () => {
      const person = who === 'pending' ? pendingVendor : suspendedClient;
      const me = await person.client.get('/api/me');
      expect(me.status).toBe(200);
      expect(((await me.json()) as { status: string }).status).toBe(who);
      const code = who === 'pending' ? 'account_pending' : 'account_suspended';
      for (const path of [
        '/api/jobs',
        `/api/jobs/${jobId}`,
        `/api/files/${fileId}`,
        `/api/messages/${attachmentA}/attachment`,
        `/api/jobs/${jobId}/threads/${vendorA.id}/messages`,
        '/api/vendors',
        '/api/events',
        '/api/admin/users',
      ]) {
        const res = await person.client.get(path);
        expect(res.status, path).toBe(403);
        expect(((await res.json()) as { error: string }).error, path).toBe(code);
      }
      expect((await person.client.post('/api/jobs', { title: 'x' })).status).toBe(403);
    });
  }

  it('a suspended account is signed out at once', async () => {
    const victim = await makeUser(h, 'vendor', { name: 'Soon Suspended' });
    expect((await victim.client.get('/api/jobs')).status).toBe(200);
    await h.admin.postOk(`/api/admin/users/${victim.id}/suspend`);
    expect((await victim.client.get('/api/jobs')).status).toBe(401);
  });
});

describe('admins see everything and change nothing on a job', () => {
  it('sees every quote, shop, thread, file and attachment', async () => {
    const view = await h.admin.getJson(`/api/jobs/${jobId}`);
    expect(view.access).toBe('admin');
    expect(view.vendors.map((v: { id: string }) => v.id).sort()).toEqual([vendorA.id, vendorB.id].sort());
    const ids = view.quotes.map((q: { id: string }) => q.id);
    expect(ids).toContain(quoteA);
    expect(ids).toContain(quoteB);
    expect((await h.admin.get(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`)).status).toBe(200);
    expect((await h.admin.get(`/api/jobs/${jobId}/threads/${vendorB.id}/messages`)).status).toBe(200);
    expect((await h.admin.get(`/api/files/${fileId}`)).status).toBe(200);
    expect((await h.admin.get(`/api/messages/${attachmentA}/attachment`)).status).toBe(200);
    const all = await h.admin.getJson<Array<{ id: string }>>('/api/jobs');
    expect(all.map((j) => j.id)).toContain(jobId);
  });

  it('cannot accept a quote, post a message, quote or change status', async () => {
    expect((await h.admin.post(`/api/jobs/${jobId}/quotes/${quoteB}/accept`)).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'admin' })).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${jobId}/quotes`, quoteBody(h))).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${jobId}/status`, { status: 'cancelled' })).status).toBe(403);
  });

  it("reading a thread as admin does not mark it read for the client", async () => {
    const before = await clientA.client.getJson(`/api/jobs/${jobId}`);
    const unreadA = before.vendors.find((v: { id: string }) => v.id === vendorA.id).unread;
    expect(unreadA).toBeGreaterThan(0);
    await h.admin.post(`/api/jobs/${jobId}/threads/${vendorA.id}/read`);
    const after = await clientA.client.getJson(`/api/jobs/${jobId}`);
    expect(after.vendors.find((v: { id: string }) => v.id === vendorA.id).unread).toBe(unreadA);
  });
});

describe('the vendor directory', () => {
  it('shows clients approved shops only', async () => {
    const list = await clientA.client.getJson<Array<{ id: string }>>('/api/vendors');
    const ids = list.map((v) => v.id);
    expect(ids).toEqual(expect.arrayContaining([vendorA.id, vendorB.id, vendorC.id]));
    expect(ids).not.toContain(pendingVendor.id);
  });

  it('is closed to vendors', async () => {
    expect((await vendorA.client.get('/api/vendors')).status).toBe(403);
  });

  it('a job cannot be sent to a shop that is not approved', async () => {
    const draft = await makeJob(h, clientA, 'Second part');
    const res = await clientA.client.post(`/api/jobs/${draft}/send`, { vendorIds: [pendingVendor.id] });
    expect(res.status).toBe(400);
    expect(((await res.json()) as { error: string }).error).toBe('vendor_unavailable');
    expect((await pendingVendor.client.get(`/api/jobs/${draft}`)).status).toBe(403);
  });
});

describe('after the award, losing shops still see only themselves', () => {
  it("vendor B learns it was not selected, not who won", async () => {
    const current = (await clientA.client.getJson(`/api/jobs/${jobId}`)).quotes.find(
      (q: { vendorId: string; status: string }) => q.vendorId === vendorA.id && q.status === 'submitted',
    );
    await clientA.client.postOk(`/api/jobs/${jobId}/quotes/${current.id}/accept`);
    const view = await vendorB.client.getJson(`/api/jobs/${jobId}`);
    expect(view.myStatus).toBe('not_selected');
    expect(view.job.awardedToMe).toBe(false);
    const text = JSON.stringify(view);
    expect(text).not.toContain(vendorA.id);
    expect(text).not.toContain('Vendor A');
    const winner = await vendorA.client.getJson(`/api/jobs/${jobId}`);
    expect(winner.myStatus).toBe('awarded');
    expect(winner.job.awardedToMe).toBe(true);
    expect(JSON.stringify(winner)).not.toContain(vendorB.id);
  });
});
