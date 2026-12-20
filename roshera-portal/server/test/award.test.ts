// The job's life: draft -> sent to shops -> quotes (with revisions and a decline) -> award ->
// production -> delivery -> closed, with the role and state checks at each step.

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { futureDate, makeJob, makeUser, quoteBody, startPortal, type Harness, type Person } from './helpers.js';

let h: Harness;
let client: Person;
let v1: Person;
let v2: Person;
let v3: Person;

beforeAll(async () => {
  h = await startPortal();
  client = await makeUser(h, 'client', { name: 'Buyer' });
  v1 = await makeUser(h, 'vendor', { name: 'Shop One', city: 'Pune', processes: ['cnc_milling'] });
  v2 = await makeUser(h, 'vendor', { name: 'Shop Two', city: 'Chennai', processes: ['cnc_turning', 'cnc_milling'] });
  v3 = await makeUser(h, 'vendor', { name: 'Shop Three', city: 'Pune', processes: ['sheet_metal'] });
});
afterAll(async () => {
  await h.close();
});

const vendorStatus = async (jobId: string): Promise<Record<string, string>> => {
  const view = await client.client.getJson(`/api/jobs/${jobId}`);
  return Object.fromEntries(view.vendors.map((v: { id: string; status: string }) => [v.id, v.status]));
};

describe('the directory filters', () => {
  it('by process and by city', async () => {
    const milling = await client.client.getJson<Array<{ id: string }>>('/api/vendors?process=cnc_milling');
    expect(milling.map((v) => v.id).sort()).toEqual([v1.id, v2.id].sort());
    const pune = await client.client.getJson<Array<{ id: string }>>('/api/vendors?city=pun');
    expect(pune.map((v) => v.id).sort()).toEqual([v1.id, v3.id].sort());
    expect((await client.client.get('/api/vendors?process=welding')).status).toBe(400);
  });
});

describe('a job from draft to closed', () => {
  let jobId: string;

  it('a draft is only the client\'s until it is sent', async () => {
    jobId = await makeJob(h, client, 'Flange DN50');
    const list = await client.client.getJson<Array<{ id: string; status: string }>>('/api/jobs');
    expect(list.find((j) => j.id === jobId)?.status).toBe('draft');
    expect((await v1.client.get(`/api/jobs/${jobId}`)).status).toBe(404);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.actions).toEqual(expect.arrayContaining(['edit', 'upload', 'send', 'cancel', 'delete_file']));
    expect(view.actions).not.toContain('message');
  });

  it('only clients create jobs, and the fields are checked', async () => {
    expect((await v1.client.post('/api/jobs', { title: 'x', material: 'x', quantity: 1, neededBy: null, notes: '' })).status).toBe(403);
    const bad = await client.client.post('/api/jobs', { title: '', material: 'Steel', quantity: 0, neededBy: '2020-01-01', notes: '' });
    expect(bad.status).toBe(400);
    const past = await client.client.post('/api/jobs', { title: 'Old', material: 'Steel', quantity: 1, neededBy: '2020-01-01', notes: '' });
    expect(((await past.json()) as { fields: Record<string, string> }).fields).toHaveProperty('neededBy');
  });

  it('sending opens the job, invites the shops and mails them', async () => {
    h.mail.clear();
    const res = await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id, v2.id, v3.id] });
    expect(res.added.sort()).toEqual([v1.id, v2.id, v3.id].sort());
    await h.deps.mailer.flush();
    for (const v of [v1, v2, v3]) expect(h.mail.to(v.email).map((m) => m.subject)).toEqual(['New job to quote: Flange DN50']);
    expect(Object.values(await vendorStatus(jobId))).toEqual(['invited', 'invited', 'invited']);
    // Sending again to the same shops adds nobody and mails nobody.
    h.mail.clear();
    expect((await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id] })).added).toEqual([]);
    await h.deps.mailer.flush();
    expect(h.mail.sent).toHaveLength(0);
  });

  it('a shop opening the job marks it viewed', async () => {
    const view = await v1.client.getJson(`/api/jobs/${jobId}`);
    expect(view.myStatus).toBe('viewed');
    expect(view.client).toEqual({ fullName: 'Buyer', company: 'Buyer Ltd' });
    expect((await vendorStatus(jobId))[v1.id]).toBe('viewed');
  });

  it('a quote is checked, stored exactly and mailed to the client', async () => {
    const bad = await v1.client.post(`/api/jobs/${jobId}/quotes`, { ...quoteBody(h), price: '12.345' });
    expect(bad.status).toBe(400);
    const zero = await v1.client.post(`/api/jobs/${jobId}/quotes`, { ...quoteBody(h), price: '0.00' });
    expect(zero.status).toBe(400);
    const expired = await v1.client.post(`/api/jobs/${jobId}/quotes`, { ...quoteBody(h), validUntil: '2020-01-01' });
    expect(expired.status).toBe(400);
    h.mail.clear();
    await v1.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '48000.5'));
    await h.deps.mailer.flush();
    expect(h.mail.to(client.email).map((m) => m.subject)).toEqual(['New quote on: Flange DN50']);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.quotes).toHaveLength(1);
    expect(view.quotes[0]).toMatchObject({ vendorId: v1.id, price: '48000.50', currency: 'INR', leadTimeDays: 14, status: 'submitted' });
    expect((await vendorStatus(jobId))[v1.id]).toBe('quoted');
  });

  it('a revised quote replaces the earlier one', async () => {
    await v1.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '46000'));
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const mine = view.quotes.filter((q: { vendorId: string }) => q.vendorId === v1.id);
    expect(mine.map((q: { price: string; status: string }) => [q.price, q.status])).toEqual([
      ['46000.00', 'submitted'],
      ['48000.50', 'withdrawn'],
    ]);
  });

  it('a shop can decline, and its quote goes with it', async () => {
    await v3.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '51000'));
    await v3.client.postOk(`/api/jobs/${jobId}/decline`);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const q3 = view.quotes.filter((q: { vendorId: string }) => q.vendorId === v3.id);
    expect(q3.map((q: { status: string }) => q.status)).toEqual(['withdrawn']);
    expect((await vendorStatus(jobId))[v3.id]).toBe('declined');
  });

  it('an expired quote cannot be accepted', async () => {
    await v2.client.postOk(`/api/jobs/${jobId}/quotes`, { ...quoteBody(h, '39000'), validUntil: futureDate(1, h.clock) });
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const q2 = view.quotes.find((q: { vendorId: string; status: string }) => q.vendorId === v2.id && q.status === 'submitted');
    h.clock.advance(3 * 24 * 60 * 60 * 1000);
    const res = await client.client.post(`/api/jobs/${jobId}/quotes/${q2.id}/accept`);
    expect(res.status).toBe(409);
    expect(((await res.json()) as { error: string }).error).toBe('quote_expired');
    // The shop revises with a fresh validity.
    await v2.client.postOk(`/api/jobs/${jobId}/quotes`, quoteBody(h, '39500'));
  });

  it('a shop cannot accept, and a client cannot quote', async () => {
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const q = view.quotes.find((x: { status: string }) => x.status === 'submitted');
    expect((await v1.client.post(`/api/jobs/${jobId}/quotes/${q.id}/accept`)).status).toBe(403);
    expect((await client.client.post(`/api/jobs/${jobId}/quotes`, quoteBody(h))).status).toBe(403);
  });

  it('accepting awards the job in one step: winner awarded, others not selected, mails sent', async () => {
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const winning = view.quotes.find((q: { vendorId: string; status: string }) => q.vendorId === v2.id && q.status === 'submitted');
    h.mail.clear();
    await client.client.postOk(`/api/jobs/${jobId}/quotes/${winning.id}/accept`);
    await h.deps.mailer.flush();

    const after = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(after.job.status).toBe('awarded');
    expect(after.job.awardedVendorId).toBe(v2.id);
    expect(await vendorStatus(jobId)).toEqual({ [v1.id]: 'not_selected', [v2.id]: 'awarded', [v3.id]: 'declined' });
    const statuses = Object.fromEntries(
      after.quotes
        .filter((q: { status: string }) => q.status !== 'withdrawn')
        .map((q: { vendorId: string; status: string }) => [q.vendorId, q.status]),
    );
    expect(statuses).toEqual({ [v1.id]: 'rejected', [v2.id]: 'accepted' });
    expect(h.mail.to(v2.email).map((m) => m.subject)).toEqual(['Your quote was accepted: Flange DN50']);
    expect(h.mail.to(v1.email).map((m) => m.subject)).toEqual(['Job awarded to another shop: Flange DN50']);
    expect(h.mail.to(v3.email)).toHaveLength(0);
  });

  it('after the award: no second award, no more quotes, no edits, no new shops', async () => {
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const rejected = view.quotes.find((q: { status: string }) => q.status === 'rejected');
    expect((await client.client.post(`/api/jobs/${jobId}/quotes/${rejected.id}/accept`)).status).toBe(409);
    expect((await v1.client.post(`/api/jobs/${jobId}/quotes`, quoteBody(h))).status).toBe(409);
    expect((await client.client.patch(`/api/jobs/${jobId}`, { title: 'New', material: 'x', quantity: 1, neededBy: null, notes: '' })).status).toBe(409);
    expect((await client.client.post(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id] })).status).toBe(409);
    expect((await client.client.upload(`/api/jobs/${jobId}/files`, 'late.step', 'x')).status).toBe(409);
  });

  it('only the winning shop moves the job through production and delivery', async () => {
    expect((await v1.client.post(`/api/jobs/${jobId}/status`, { status: 'in_production' })).status).toBe(403);
    expect((await client.client.post(`/api/jobs/${jobId}/status`, { status: 'in_production' })).status).toBe(403);
    expect((await v2.client.post(`/api/jobs/${jobId}/status`, { status: 'delivered' })).status).toBe(409);
    const winner = await v2.client.getJson(`/api/jobs/${jobId}`);
    expect(winner.actions).toContain('start_production');
    await v2.client.postOk(`/api/jobs/${jobId}/status`, { status: 'in_production' });
    expect((await client.client.post(`/api/jobs/${jobId}/status`, { status: 'cancelled' })).status).toBe(409);
    await v2.client.postOk(`/api/jobs/${jobId}/status`, { status: 'delivered' });
    expect((await v2.client.post(`/api/jobs/${jobId}/status`, { status: 'closed' })).status).toBe(403);
    await client.client.postOk(`/api/jobs/${jobId}/status`, { status: 'closed' });
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.job.status).toBe('closed');
    expect(view.actions).toEqual(['message']);
  });
});

describe('withdrawing and cancelling', () => {
  it('a shop withdraws its quote; the client cancels an open job', async () => {
    const jobId = await makeJob(h, client, 'Spacer');
    await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id] });
    const { id } = await v1.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h));
    await v1.client.postOk(`/api/jobs/${jobId}/quotes/${id}/withdraw`);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.quotes[0].status).toBe('withdrawn');
    expect((await client.client.post(`/api/jobs/${jobId}/quotes/${id}/accept`)).status).toBe(409);
    await client.client.postOk(`/api/jobs/${jobId}/status`, { status: 'cancelled' });
    expect((await v1.client.getJson(`/api/jobs/${jobId}`)).job.status).toBe('cancelled');
    expect((await v1.client.post(`/api/jobs/${jobId}/quotes`, quoteBody(h))).status).toBe(409);
  });

  it('two accepts at once award the job once', async () => {
    const jobId = await makeJob(h, client, 'Race');
    await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id, v2.id] });
    const a = await v1.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h, '100'));
    const b = await v2.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, quoteBody(h, '200'));
    const results = await Promise.all([
      client.client.post(`/api/jobs/${jobId}/quotes/${a.id}/accept`),
      client.client.post(`/api/jobs/${jobId}/quotes/${b.id}/accept`),
    ]);
    expect(results.map((r) => r.status).sort()).toEqual([200, 409]);
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    expect(view.quotes.filter((q: { status: string }) => q.status === 'accepted')).toHaveLength(1);
  });
});

describe('a quote without an expiry date', () => {
  it('is accepted, shown with no date, and can be awarded at any time', async () => {
    const jobId = await makeJob(h, client, 'Open-ended');
    await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id] });
    const { validUntil: _omit, ...body } = quoteBody(h, '500');
    void _omit;
    const { id } = await v1.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, body);
    const both = await v1.client.postOk<{ id: string }>(`/api/jobs/${jobId}/quotes`, { ...body, validUntil: null });
    const view = await client.client.getJson(`/api/jobs/${jobId}`);
    const current = view.quotes.find((q: { id: string }) => q.id === both.id);
    expect(current.validUntil).toBeNull();
    expect(view.quotes.find((q: { id: string }) => q.id === id).validUntil).toBeNull();
    expect((await v1.client.getJson(`/api/jobs/${jobId}`)).quotes[0].validUntil).toBeNull();
    // Well past the 10 days an ordinary test quote is valid for (sessions stay alive under 14 idle days).
    h.clock.advance(13 * 24 * 60 * 60 * 1000);
    await client.client.postOk(`/api/jobs/${jobId}/quotes/${both.id}/accept`);
  });

  it('a typed date that is not a real date is refused with a clear message', async () => {
    const jobId = await makeJob(h, client, 'Bad date');
    await client.client.postOk(`/api/jobs/${jobId}/send`, { vendorIds: [v1.id] });
    for (const validUntil of ['2027-02-30', 'soon', '']) {
      const res = await v1.client.post(`/api/jobs/${jobId}/quotes`, { ...quoteBody(h), validUntil });
      expect(res.status, validUntil).toBe(400);
      expect(((await res.json()) as { fields: Record<string, string> }).fields.validUntil).toBe('Choose a date, or leave it empty.');
    }
  });
});
