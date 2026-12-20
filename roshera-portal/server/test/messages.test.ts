import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { MESSAGE_MAIL_WINDOW_MS } from '../src/services/messages.js';
import { makeJob, makeUser, readEvents, startPortal, type Harness, type Person } from './helpers.js';

let h: Harness;
let client: Person;
let vendor: Person;
let jobId: string;
let thread: string;

beforeAll(async () => {
  h = await startPortal();
  client = await makeUser(h, 'client', { name: 'Meera' });
  vendor = await makeUser(h, 'vendor', { name: 'Kiran' });
  jobId = await makeJob(h, client, 'Shaft, EN8');
  await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [vendor.id] });
  thread = `/api/jobs/${jobId}/threads/${vendor.id}`;
});
afterAll(async () => {
  await h.close();
});

const unreadFor = async (p: Person): Promise<number> =>
  (await p.client.getJson<Array<{ id: string; unread: number }>>('/api/jobs')).find((j) => j.id === jobId)?.unread ?? -1;

describe('one thread per job and shop', () => {
  it('both sides write and read; messages are in order with sender names', async () => {
    await vendor.client.postOk(`${thread}/messages`, { body: 'Is the 25 h7 fit on the bearing seat?' });
    await client.client.postOk(`${thread}/messages`, { body: 'Yes, 25 h7. Drawing rev B attached next.' });
    const seenByVendor = await vendor.client.getJson(`${thread}/messages`);
    expect(seenByVendor.map((m: { body: string; mine: boolean; senderName: string }) => [m.senderName, m.mine])).toEqual([
      ['Kiran', true],
      ['Meera', false],
    ]);
  });

  it('refuses an empty or oversize message', async () => {
    expect((await client.client.post(`${thread}/messages`, { body: '   ' })).status).toBe(400);
    expect((await client.client.post(`${thread}/messages`, { body: 'x'.repeat(5001) })).status).toBe(400);
  });

  it('counts unread for each side and clears them on read', async () => {
    expect(await unreadFor(client)).toBe(1);
    expect(await unreadFor(vendor)).toBe(1);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.vendors[0].unread).toBe(1);
    await client.client.postOk(`${thread}/read`);
    expect(await unreadFor(client)).toBe(0);
    expect(await unreadFor(vendor)).toBe(1);
    const messages = await vendor.client.getJson(`${thread}/messages`);
    expect(messages[0].readAt).not.toBeNull();
    expect(messages[1].readAt).toBeNull();
    await vendor.client.postOk(`${thread}/read`);
    expect(await unreadFor(vendor)).toBe(0);
  });

  it('attachments arrive as messages and download only inside the thread', async () => {
    const res = await client.client.upload(`${thread}/attachments`, 'shaft rev B.pdf', '%PDF rev B', 'POST');
    expect(res.status).toBe(201);
    const { id } = (await res.json()) as { id: string };
    const list = await vendor.client.getJson(`${thread}/messages`);
    const msg = list.find((m: { id: string }) => m.id === id);
    expect(msg.attachment).toEqual({ fileName: 'shaft rev B.pdf', sizeBytes: 10 });
    const dl = await vendor.client.get(`/api/messages/${id}/attachment`);
    expect(dl.status).toBe(200);
    expect(await dl.text()).toBe('%PDF rev B');
    expect((await vendor.client.get(`/api/messages/${list[0].id}/attachment`)).status).toBe(404); // no attachment
  });
});

describe('message mails: at most one per thread per 10 minutes while unread', () => {
  it('mails the other party once, holds back while unread, mails again after a read or 10 minutes', async () => {
    await vendor.client.postOk(`${thread}/read`);
    await client.client.postOk(`${thread}/read`);
    h.mail.clear();
    h.clock.advance(MESSAGE_MAIL_WINDOW_MS + 1000);

    await client.client.postOk(`${thread}/messages`, { body: 'one' });
    h.clock.advance(1000);
    await client.client.postOk(`${thread}/messages`, { body: 'two' });
    h.clock.advance(1000);
    await client.client.postOk(`${thread}/messages`, { body: 'three' });
    await h.deps.mailer.flush();
    expect(h.mail.to(vendor.email).map((m) => m.subject)).toEqual(['New message about: Shaft, EN8']);
    expect(h.mail.to(client.email)).toHaveLength(0);

    // The vendor reads; the next message is news again.
    await vendor.client.postOk(`${thread}/read`);
    h.clock.advance(1000);
    await client.client.postOk(`${thread}/messages`, { body: 'four' });
    await h.deps.mailer.flush();
    expect(h.mail.to(vendor.email)).toHaveLength(2);

    // Unread, but 10 minutes on: mailed again.
    h.clock.advance(MESSAGE_MAIL_WINDOW_MS + 1000);
    await client.client.postOk(`${thread}/messages`, { body: 'five' });
    await h.deps.mailer.flush();
    expect(h.mail.to(vendor.email)).toHaveLength(3);
  });

  it('a mail failure never fails the message', async () => {
    const failing = {
      description: 'failing',
      deliver: () => Promise.reject(new Error('SMTP down')),
    };
    const { Mailer } = await import('../src/mail/mailer.js');
    const original = h.deps.mailer;
    h.deps.mailer = new Mailer(failing, 'x@y.test', h.deps.log);
    try {
      h.clock.advance(MESSAGE_MAIL_WINDOW_MS + 1000);
      await vendor.client.postOk(`${thread}/read`);
      const res = await client.client.post(`${thread}/messages`, { body: 'still delivered' });
      expect(res.status).toBe(201);
      await h.deps.mailer.flush();
    } finally {
      h.deps.mailer = original;
    }
    const list = await vendor.client.getJson(`${thread}/messages`);
    expect(list.at(-1).body).toBe('still delivered');
  });
});

describe('live updates', () => {
  it('the other party hears of a new message at once', async () => {
    const stream = await vendor.client.get('/api/events');
    expect(stream.headers.get('content-type')).toMatch(/text\/event-stream/);
    const pending = readEvents(stream, 2000, 2);
    await client.client.postOk(`${thread}/messages`, { body: 'live' });
    const events = await pending;
    expect(events.map((e) => e.event)).toEqual(['ready', 'message']);
    expect(JSON.parse(events[1]?.data ?? '{}')).toEqual({ kind: 'message', jobId, vendorId: vendor.id });
  });

  it('a stream needs a session', async () => {
    expect((await h.client().get('/api/events')).status).toBe(401);
  });
});
