// The admin runs the experiment: adds shops and clients (invitations), posts a job in a client's
// name, and reads the portal's figures. Each rule through real HTTP, including who may NOT do it.

import { eq } from 'drizzle-orm';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { issueToken } from '../src/auth/tokens.js';
import { jobs, tokens } from '../src/db/schema.js';
import { futureDate, makeJob, makeUser, quoteBody, readEvents, startPortal, tokenFrom, type Harness, type Person } from './helpers.js';

const NEW_PASSWORD = 'a fresh password 42';

let h: Harness;
let client: Person;
let otherClient: Person;
let vendorA: Person;
let vendorB: Person;
let n = 0;

function shopBody(email: string): Record<string, unknown> {
  return {
    role: 'vendor',
    email,
    fullName: 'Ravi Kumar',
    company: `Invited Works ${++n}`,
    phone: '+91 90000 00000',
    vendor: { processes: ['cnc_turning'], materials: ['EN8'], city: 'Coimbatore', capabilityNote: 'Lathes up to 300 mm.' },
  };
}

function clientBody(email: string): Record<string, unknown> {
  return { role: 'client', email, fullName: 'Asha Rao', company: `Invited Client ${++n}`, phone: '+91 91111 11111' };
}

const tokenOf = (link: string): string => new URL(link).searchParams.get('token') ?? '';

async function invite(body: Record<string, unknown>): Promise<{ id: string; link: string }> {
  const res = await h.admin.post('/api/admin/users', body);
  expect(res.status).toBe(201);
  const out = (await res.json()) as { account: { id: string }; link: string };
  return { id: out.account.id, link: out.link };
}

beforeAll(async () => {
  h = await startPortal();
  client = await makeUser(h, 'client', { name: 'Own Client' });
  otherClient = await makeUser(h, 'client', { name: 'Other Client' });
  vendorA = await makeUser(h, 'vendor', { name: 'Shop A' });
  vendorB = await makeUser(h, 'vendor', { name: 'Shop B' });
});

afterAll(async () => {
  await h.close();
});

describe('adding people (invitations)', () => {
  it('creates an approved shop with no password and mails a single-use link', async () => {
    const email = 'turner@invited.test';
    const { id, link } = await invite(shopBody(email));
    expect(link).toMatch(/^http:\/\/localhost:8787\/accept-invite\?token=/);
    const account = await h.admin.getJson(`/api/admin/users/${id}`);
    expect(account).toMatchObject({ role: 'vendor', status: 'approved', invited: true, joined: false, emailVerified: false });
    expect(account.vendor).toMatchObject({ city: 'Coimbatore', processes: ['cnc_turning'] });
    await h.deps.mailer.flush();
    expect(tokenFrom(h.mail, email, '/accept-invite')).toBe(tokenOf(link));
    const listed = (await h.admin.getJson<Array<{ id: string; invited: boolean; joined: boolean }>>('/api/admin/users')).find((u) => u.id === id);
    expect(listed).toMatchObject({ invited: true, joined: false });
  });

  it('nobody can sign in as an invited person before they set a password', async () => {
    const email = 'nopass@invited.test';
    await invite(clientBody(email));
    for (const password of ['', ' ', 'anything at all']) {
      const res = await h.client().login(email, password);
      expect([400, 401]).toContain(res.status);
    }
    const res = await h.client().login(email, 'anything at all');
    expect(res.status).toBe(401);
  });

  it('the link says who it is for without spending it, then sets the password once and signs in', async () => {
    const email = 'joiner@invited.test';
    const { id, link } = await invite(shopBody(email));
    const token = tokenOf(link);
    const visitor = h.client();
    expect(await visitor.postOk('/api/auth/invite', { token })).toMatchObject({ email, role: 'vendor', fullName: 'Ravi Kumar' });
    expect(await visitor.postOk('/api/auth/invite', { token })).toMatchObject({ email });

    const accept = await visitor.post('/api/auth/accept-invite', { token, password: NEW_PASSWORD });
    expect(accept.status).toBe(200);
    const me = await visitor.getJson('/api/me');
    expect(me).toMatchObject({ id, status: 'approved', emailVerified: true, joined: true, invited: true });

    const again = await h.client().post('/api/auth/accept-invite', { token, password: 'someone else 12345' });
    expect(again.status).toBe(400);
    expect(((await again.json()) as { error: string }).error).toBe('token_used');
    expect((await h.client().login(email, NEW_PASSWORD)).status).toBe(200);
    expect((await h.client().login(email, 'someone else 12345')).status).toBe(401);
    expect((await h.client().post('/api/auth/invite', { token })).status).toBe(400);
  });

  it('accepting signs out whoever was signed in on that browser', async () => {
    const { link } = await invite(clientBody('switch@invited.test'));
    const browser = h.client();
    expect((await browser.login(vendorA.email, 'correct horse battery')).status).toBe(200);
    const res = await browser.post('/api/auth/accept-invite', { token: tokenOf(link), password: NEW_PASSWORD });
    expect(res.status).toBe(200);
    expect((await browser.getJson('/api/me')).email).toBe('switch@invited.test');
  });

  it('an invitation expires after 7 days', async () => {
    const { link } = await invite(clientBody('late@invited.test'));
    h.clock.advance(7 * 24 * 60 * 60 * 1000 + 1000);
    const res = await h.client().post('/api/auth/accept-invite', { token: tokenOf(link), password: NEW_PASSWORD });
    expect(res.status).toBe(400);
    expect(((await res.json()) as { error: string }).error).toBe('token_expired');
  });

  it('a new link (copied or mailed again) stops the earlier one', async () => {
    const email = 'relink@invited.test';
    const { id, link: first } = await invite(clientBody(email));
    const { link: second } = await h.admin.postOk<{ link: string }>(`/api/admin/users/${id}/invite`, { mail: false });
    expect(second).not.toBe(first);
    h.mail.clear();
    const { link: third } = await h.admin.postOk<{ link: string }>(`/api/admin/users/${id}/invite`, { mail: true });
    await h.deps.mailer.flush();
    expect(tokenFrom(h.mail, email, '/accept-invite')).toBe(tokenOf(third));
    for (const old of [first, second]) {
      const res = await h.client().post('/api/auth/accept-invite', { token: tokenOf(old), password: NEW_PASSWORD });
      expect(res.status).toBe(400);
      const info = await h.client().post('/api/auth/invite', { token: tokenOf(old) });
      expect(((await info.json()) as { error: string }).error).toBe('token_replaced');
    }
    expect((await h.client().post('/api/auth/accept-invite', { token: tokenOf(third), password: NEW_PASSWORD })).status).toBe(200);
    const after = await h.admin.post(`/api/admin/users/${id}/invite`, { mail: false });
    expect(after.status).toBe(409);
  });

  it('a password set through "forgot password" ends the invitation', async () => {
    const email = 'forgot@invited.test';
    const { id, link } = await invite(shopBody(email));
    await h.client().post('/api/auth/forgot-password', { email });
    await h.deps.mailer.flush();
    const reset = await h.client().post('/api/auth/reset-password', { token: tokenFrom(h.mail, email, '/reset-password'), password: NEW_PASSWORD });
    expect(reset.status).toBe(200);
    const row = h.deps.db.select().from(tokens).all().find((t) => t.userId === id && t.purpose === 'invite');
    expect(row?.usedAt).not.toBeNull();
    const res = await h.client().post('/api/auth/accept-invite', { token: tokenOf(link), password: 'taken over 123456' });
    expect(res.status).toBe(400);
    expect((await h.client().login(email, NEW_PASSWORD)).status).toBe(200);
  });

  it('an invitation link never replaces a password the person already has', async () => {
    const email = 'has-pass@invited.test';
    const { id, link } = await invite(clientBody(email));
    await h.client().post('/api/auth/accept-invite', { token: tokenOf(link), password: NEW_PASSWORD });
    // A stray unused invite token (as a race could leave) must still not set a new password.
    const stray = issueToken(h.deps.db, id, 'invite', h.clock.now());
    const res = await h.client().post('/api/auth/accept-invite', { token: stray, password: 'taken over 123456' });
    expect(res.status).toBe(400);
    expect((await h.client().login(email, NEW_PASSWORD)).status).toBe(200);
    expect((await h.client().login(email, 'taken over 123456')).status).toBe(401);
  });

  it('refuses an email that already has an account, and a shop without its details', async () => {
    const dup = await h.admin.post('/api/admin/users', clientBody(client.email));
    expect(dup.status).toBe(409);
    const noDetails = await h.admin.post('/api/admin/users', { ...shopBody('x@invited.test'), vendor: undefined });
    expect(noDetails.status).toBe(400);
  });

  it('only admins can add people, make invite links or read the figures', async () => {
    const { id } = await invite(clientBody('target@invited.test'));
    for (const p of [client, vendorA]) {
      expect((await p.client.post('/api/admin/users', clientBody(`sneak${p.id}@x.test`))).status).toBe(403);
      expect((await p.client.post(`/api/admin/users/${id}/invite`, { mail: false })).status).toBe(403);
      expect((await p.client.get('/api/admin/overview')).status).toBe(403);
    }
    expect((await h.client().get('/api/admin/overview')).status).toBe(401);
    expect((await h.client().post('/api/admin/users', clientBody('anon@x.test'))).status).toBe(401);
  });
});

describe('a job posted by Roshera for a client', () => {
  let jobId: string;

  it('is created in the client\'s name, recorded as made by the admin, and reaches the client live', async () => {
    const stream = await client.client.get('/api/events');
    const heard = readEvents(stream, 1500, 2);
    const res = await h.admin.post('/api/admin/jobs', {
      clientId: client.id,
      title: 'Flange, from WhatsApp',
      material: 'SS304',
      quantity: 40,
      neededBy: futureDate(20, h.clock),
      notes: 'Drawing came by phone.',
    });
    expect(res.status).toBe(201);
    jobId = ((await res.json()) as { id: string }).id;
    expect((await heard).map((e) => e.event)).toContain('job');

    const row = h.deps.db.select().from(jobs).where(eq(jobs.id, jobId)).get();
    const adminId = (await h.admin.getJson<{ id: string }>('/api/me')).id;
    expect(row).toMatchObject({ clientId: client.id, createdBy: adminId, status: 'draft' });

    const list = await client.client.getJson<Array<{ id: string; postedByRoshera: boolean }>>('/api/jobs');
    expect(list.find((j) => j.id === jobId)).toMatchObject({ postedByRoshera: true });
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view).toMatchObject({ access: 'client', job: { postedByRoshera: true } });
    expect(view.actions).toEqual(expect.arrayContaining(['edit', 'upload', 'send', 'cancel']));
  });

  it('the admin adds the files and sends it; each shop sees only itself', async () => {
    const up = await h.admin.upload(`/api/jobs/${jobId}/files`, 'flange.step', 'ISO-10303-21; flange');
    expect(up.status).toBe(201);
    const adminView = await h.admin.getJson(`/api/jobs/${jobId}`);
    expect(adminView.actions).toEqual(expect.arrayContaining(['edit', 'upload', 'send', 'delete_file']));
    expect(adminView.actions).not.toContain('accept_quote');
    await h.admin.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [vendorA.id, vendorB.id] });

    const a = await vendorA.client.getJson(`/api/jobs/${jobId}`);
    expect(a.client.company).toBe('Own Client Ltd');
    const text = JSON.stringify(a);
    expect(text).not.toContain(vendorB.id);
    expect(text).not.toContain('Shop B');
    expect(a).not.toHaveProperty('vendors');
    expect(JSON.stringify(await vendorA.client.getJson('/api/jobs'))).not.toContain('Shop B');
    expect((await vendorA.client.get('/api/admin/overview')).status).toBe(403);
  });

  it('quotes come in, the client awards; the admin never accepts, cancels or writes', async () => {
    const qa = await vendorA.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h, '5000'));
    await vendorB.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '6000'));
    expect((await h.admin.post(`/api/jobs/${jobId}/quotes/${qa.id}/accept`)).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${jobId}/status`, { status: 'cancelled' })).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${jobId}/threads/${vendorA.id}/messages`, { body: 'hello' })).status).toBe(403);
    await client.client.postOk(`/api/jobs/${jobId}/quotes/${qa.id}/accept`);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.job.status).toBe('awarded');
    expect((await h.admin.patch(`/api/jobs/${jobId}`, { title: 'Late edit', material: 'SS304', quantity: 1, neededBy: null, notes: '' })).status).toBe(409);
  });

  it('another client sees nothing of it', async () => {
    expect((await otherClient.client.get(`/api/jobs/${jobId}`)).status).toBe(404);
    expect(JSON.stringify(await otherClient.client.getJson('/api/jobs'))).not.toContain(jobId);
  });

  it('the admin cannot change or send a job the client posted themselves', async () => {
    const own = await makeJob(h, client, 'Client own bracket');
    expect((await h.admin.patch(`/api/jobs/${own}`, { title: 'Hijack', material: 'x', quantity: 1, neededBy: null, notes: '' })).status).toBe(403);
    expect((await h.admin.post(`/api/jobs/${own}/send`, { vendorIds: [vendorA.id] })).status).toBe(403);
    expect((await h.admin.upload(`/api/jobs/${own}/files`, 'x.step', 'ISO-10303-21;')).status).toBe(403);
    const view = await h.admin.getJson(`/api/jobs/${own}`);
    expect(view.actions).toEqual([]);
    expect(view.job.postedByRoshera).toBe(false);
  });

  it('only for an approved client, and only by an admin', async () => {
    const body = { title: 'X', material: 'Y', quantity: 1, neededBy: null, notes: '' };
    expect((await h.admin.post('/api/admin/jobs', { ...body, clientId: vendorA.id })).status).toBe(400);
    const pending = await makeUser(h, 'client', { name: 'Not Yet', approve: false });
    expect((await h.admin.post('/api/admin/jobs', { ...body, clientId: pending.id })).status).toBe(400);
    expect((await client.client.post('/api/admin/jobs', { ...body, clientId: client.id })).status).toBe(403);
    expect((await vendorA.client.post('/api/admin/jobs', { ...body, clientId: client.id })).status).toBe(403);
  });
});

describe('the figures', () => {
  it('counts people, jobs, quotes and the wait for a first quote from the rows', async () => {
    const p = await startPortal();
    try {
      const shop1 = await makeUser(p, 'vendor', { name: 'F Shop 1' });
      const shop2 = await makeUser(p, 'vendor', { name: 'F Shop 2' });
      await makeUser(p, 'vendor', { name: 'F Waiting', approve: false });
      const buyer = await makeUser(p, 'client', { name: 'F Client' });
      const invited = await p.admin.postOk<{ account: { id: string } }>('/api/admin/users', clientBody('f-invited@x.test'));

      let o = await p.admin.getJson('/api/admin/overview');
      expect(o.shops).toEqual({ joined: 2, invited: 0, waiting: 1 });
      expect(o.clients).toEqual({ joined: 1, invited: 1, waiting: 0 });
      expect(o.jobs).toMatchObject({ total: 0, sent: 0, awarded: 0 });
      expect(o.medianHoursToFirstQuote).toBeNull();
      expect(o.signupLinks).toEqual({ vendor: 'http://localhost:8787/signup?as=vendor', client: 'http://localhost:8787/signup?as=client' });
      expect(o.activity[0]).toMatchObject({ kind: 'invited', accountId: invited.account.id });

      // Job 1: first quote 3 h after sending; a revision does not count as another quote.
      const j1 = await makeJob(p, buyer, 'F one');
      await buyer.client.postOk(`/api/jobs/${j1}/send`, { vendorIds: [shop1.id, shop2.id] });
      p.clock.advance(3 * 3600_000);
      await shop1.client.postOk(`/api/jobs/${j1}/quotes`, quoteBody(p, '100'));
      await shop1.client.postOk(`/api/jobs/${j1}/quotes`, quoteBody(p, '90'));
      p.clock.advance(1 * 3600_000);
      const q2 = await shop2.client.postOk<{ id: string }>(`/api/jobs/${j1}/quotes`, quoteBody(p, '95'));
      // Job 2: first quote 6 h after sending. Job 3: a draft.
      const j2 = await makeJob(p, buyer, 'F two');
      await buyer.client.postOk(`/api/jobs/${j2}/send`, { vendorIds: [shop2.id] });
      p.clock.advance(6 * 3600_000);
      await shop2.client.postOk(`/api/jobs/${j2}/quotes`, quoteBody(p, '50'));
      await makeJob(p, buyer, 'F three');
      await buyer.client.postOk(`/api/jobs/${j1}/quotes/${q2.id}/accept`);

      o = await p.admin.getJson('/api/admin/overview');
      expect(o.jobs.byStatus).toMatchObject({ draft: 1, open: 1, awarded: 1 });
      expect(o.jobs).toMatchObject({ total: 3, sent: 2, awarded: 1 });
      expect(o.quotesLast7Days).toBe(3);
      expect(o.medianHoursToFirstQuote).toBe(4.5);
      expect(o.jobsWithAQuote).toBe(2);
      expect(o.activity[0]).toMatchObject({ kind: 'award', jobId: j1, vendorCompany: 'F Shop 2 Ltd' });
      expect(o.activity.map((a: { kind: string }) => a.kind)).toEqual(expect.arrayContaining(['job_sent', 'quote', 'job_posted', 'signup']));

      p.clock.advance(8 * 24 * 3600_000);
      expect((await p.admin.getJson('/api/admin/overview')).quotesLast7Days).toBe(0);
    } finally {
      await p.close();
    }
  });
});
