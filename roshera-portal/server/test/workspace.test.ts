// The workspace rail: each person's job list with its latest activity, and the links mails carry
// into the workspace. The privacy rule here: a shop's activity times come only from its own rows,
// so a competing shop quoting or writing on the same job never shows up in them.

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { makeJob, makeUser, quoteBody, readEvents, startPortal, type Harness, type Person } from './helpers.js';

let h: Harness;
let client: Person;
let vendorA: Person;
let vendorB: Person;
let shared: string; // sent to vendor A and vendor B
let onlyA: string; // sent to vendor A only, after `shared`

interface RailItem {
  id: string;
  title: string;
  material: string;
  quantity: number;
  status: string;
  myStatus?: string;
  updatedAt: string;
  lastActivityAt: string;
  quoteCount?: number;
  unread: number;
}

const rail = (p: Person): Promise<RailItem[]> => p.client.getJson<RailItem[]>('/api/jobs');
const step = (): void => h.clock.advance(60_000);

beforeAll(async () => {
  h = await startPortal();
  client = await makeUser(h, 'client', { name: 'Asha' });
  vendorA = await makeUser(h, 'vendor', { name: 'Shop A' });
  vendorB = await makeUser(h, 'vendor', { name: 'Shop B' });
  shared = await makeJob(h, client, 'Gear housing');
  await client.client.postOk(`/api/jobs/${shared}/send`, { vendorIds: [vendorA.id, vendorB.id] });
  step();
  onlyA = await makeJob(h, client, 'Spacer plate');
  await client.client.postOk(`/api/jobs/${onlyA}/send`, { vendorIds: [vendorA.id] });
  step();
});

afterAll(async () => {
  await h.close();
});

describe("a shop's rail moves only with what that shop can see", () => {
  it('another shop quoting and writing on the same job changes nothing for vendor A', async () => {
    const before = await rail(vendorA);
    expect(before.map((j) => j.id)).toEqual([onlyA, shared]);
    const viewBefore = await vendorA.client.getJson<{ job: { updatedAt: string } }>(`/api/jobs/${shared}`);

    step();
    await vendorB.client.postOk(`/api/jobs/${shared}/quotes`, quoteBody(h, '8000'));
    step();
    await vendorB.client.postOk(`/api/jobs/${shared}/threads/${vendorB.id}/messages`, { body: 'B asks a question' });
    step();
    await client.client.postOk(`/api/jobs/${shared}/threads/${vendorB.id}/messages`, { body: 'Answer for B only' });

    const after = await rail(vendorA);
    expect(after.map((j) => [j.id, j.lastActivityAt, j.updatedAt])).toEqual(before.map((j) => [j.id, j.lastActivityAt, j.updatedAt]));
    const viewAfter = await vendorA.client.getJson<{ job: { updatedAt: string } }>(`/api/jobs/${shared}`);
    expect(viewAfter.job.updatedAt).toBe(viewBefore.job.updatedAt);
  });

  it("the client's own message to vendor A moves that job to the top of A's rail", async () => {
    const before = (await rail(vendorA)).find((j) => j.id === shared);
    step();
    await client.client.postOk(`/api/jobs/${shared}/threads/${vendorA.id}/messages`, { body: 'Hello A' });
    const list = await rail(vendorA);
    expect(list.map((j) => j.id)).toEqual([shared, onlyA]);
    expect((list[0]?.lastActivityAt ?? '') > (before?.lastActivityAt ?? '')).toBe(true);
    expect(list[0]?.unread).toBe(1);
  });

  it('a change every shop sees (the client edits the job) moves it for each shop', async () => {
    step();
    const res = await client.client.patch(`/api/jobs/${onlyA}`, {
      title: 'Spacer plate, rev B',
      material: 'Steel S355',
      quantity: 40,
      neededBy: null,
      notes: '',
    });
    expect(res.status).toBe(200);
    const list = await rail(vendorA);
    expect(list.map((j) => j.id)).toEqual([onlyA, shared]);
    expect(list[0]).toMatchObject({ title: 'Spacer plate, rev B', material: 'Steel S355', quantity: 40 });
  });

  it('opening a new request marks it viewed without moving it', async () => {
    const before = await rail(vendorB);
    const item = before.find((j) => j.id === shared);
    expect(item?.myStatus).toBe('quoted');
    const third = await makeJob(h, client, 'Clamp jaw');
    await client.client.postOk(`/api/jobs/${third}/send`, { vendorIds: [vendorB.id] });
    const sent = (await rail(vendorB)).find((j) => j.id === third);
    expect(sent?.myStatus).toBe('invited');
    step();
    await vendorB.client.getJson(`/api/jobs/${third}`);
    const opened = (await rail(vendorB)).find((j) => j.id === third);
    expect(opened?.myStatus).toBe('viewed');
    expect(opened?.lastActivityAt).toBe(sent?.lastActivityAt);
  });
});

describe("the client's rail", () => {
  it('lists every job of the client, latest activity first, with quote and unread counts', async () => {
    step();
    await vendorB.client.postOk(`/api/jobs/${shared}/threads/${vendorB.id}/messages`, { body: 'One more from B' });
    const list = await rail(client);
    expect(list[0]?.id).toBe(shared);
    expect(list[0]).toMatchObject({ title: 'Gear housing', quoteCount: 1, unread: 2 });
    const times = list.map((j) => j.lastActivityAt);
    expect([...times].sort().reverse()).toEqual(times);
  });
});

describe('mails link into the workspace', () => {
  it('a job sent to a shop links to /?job=<id>', async () => {
    h.mail.clear();
    const job = await makeJob(h, client, 'Pulley');
    await client.client.postOk(`/api/jobs/${job}/send`, { vendorIds: [vendorA.id] });
    await h.deps.mailer.flush();
    const text = h.mail.to(vendorA.email).at(-1)?.text ?? '';
    expect(text).toContain(new URL(`/?job=${job}`, h.config.portalUrl).toString());
    expect(text).not.toContain('/jobs/');
  });

  it("a message mail opens the client on that shop's conversation; the shop's mail opens its job", async () => {
    const job = await makeJob(h, client, 'Hub');
    await client.client.postOk(`/api/jobs/${job}/send`, { vendorIds: [vendorB.id] });
    h.mail.clear();
    await vendorB.client.postOk(`/api/jobs/${job}/threads/${vendorB.id}/messages`, { body: 'Question' });
    await client.client.postOk(`/api/jobs/${job}/threads/${vendorB.id}/messages`, { body: 'Reply' });
    await h.deps.mailer.flush();
    expect(h.mail.to(client.email).at(-1)?.text).toContain(`/?job=${job}&thread=${vendorB.id}`);
    const shopMail = h.mail.to(vendorB.email).at(-1)?.text ?? '';
    expect(shopMail).toContain(`/?job=${job}`);
    expect(shopMail).not.toContain('thread=');
  });
});

describe('the admin workspace is live; nobody else hears about accounts or other jobs', () => {
  it("the admin's stream hears sign-ups and activity on any job", async () => {
    const stream = await h.admin.get('/api/events');
    const pending = readEvents(stream, 3000, 4); // ready, sign-up, email confirmed, message
    await makeUser(h, 'vendor', { name: 'Newcomer', approve: false });
    await vendorA.client.postOk(`/api/jobs/${onlyA}/threads/${vendorA.id}/messages`, { body: 'Admin may watch this' });
    const kinds = (await pending).map((e) => e.event);
    expect(kinds[0]).toBe('ready');
    // One for the sign-up (a new account waits), one for the confirmed email (it can now be approved).
    expect(kinds.filter((k) => k === 'accounts')).toHaveLength(2);
    expect(kinds).toContain('message');
  });

  it('a shop and a client hear nothing of a sign-up, an approval, or a job they are not on', async () => {
    const outsider = await makeJob(h, client, 'Only vendor B');
    await client.client.postOk(`/api/jobs/${outsider}/send`, { vendorIds: [vendorB.id] });
    const other = await makeUser(h, 'client', { name: 'Other client' });
    const theirs = await makeJob(h, other, 'Not Asha');
    await other.client.postOk(`/api/jobs/${theirs}/send`, { vendorIds: [vendorB.id] });

    const shopStream = await vendorA.client.get('/api/events');
    const clientStream = await client.client.get('/api/events');
    const shopHeard = readEvents(shopStream, 1500);
    const clientHeard = readEvents(clientStream, 1500);
    const late = await makeUser(h, 'client', { name: 'Late joiner', approve: false });
    await h.admin.postOk(`/api/admin/users/${late.id}/approve`);
    await vendorB.client.postOk(`/api/jobs/${outsider}/quotes`, quoteBody(h, '5000'));
    await vendorB.client.postOk(`/api/jobs/${theirs}/threads/${vendorB.id}/messages`, { body: 'for the other client' });
    expect((await shopHeard).map((e) => e.event)).toEqual(['ready']);
    // The client owns `outsider`, so it hears that quote -- and nothing about accounts or the other client's job.
    const clientEvents = (await clientHeard).map((e) => JSON.parse(e.data || '{}') as { kind?: string; jobId?: string });
    expect(clientEvents.filter((e) => e.kind === 'accounts')).toEqual([]);
    expect(clientEvents.filter((e) => e.jobId === theirs)).toEqual([]);
    expect(clientEvents.some((e) => e.kind === 'quote' && e.jobId === outsider)).toBe(true);
  });
});
