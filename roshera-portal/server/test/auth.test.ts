import { readdirSync } from 'node:fs';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { SESSION_IDLE_MS } from '../src/auth/sessions.js';
import { TOKEN_TTL_MS } from '../src/auth/tokens.js';
import { loadConfig } from '../src/config.js';
import { makeUser, ORIGIN, PASSWORD, startPortal, tokenFrom, type Harness } from './helpers.js';

const HOUR = 60 * 60 * 1000;

function signupBody(email: string, role: 'client' | 'vendor' = 'client'): Record<string, unknown> {
  return {
    email,
    password: PASSWORD,
    fullName: 'Asha Rao',
    company: 'Rao Engineering',
    phone: '+91 98765 43210',
    role,
    ...(role === 'vendor'
      ? { vendor: { processes: ['cnc_turning'], materials: ['EN8'], city: 'Coimbatore', capabilityNote: '' } }
      : {}),
  };
}

let h: Harness;
beforeAll(async () => {
  h = await startPortal();
});
afterAll(async () => {
  await h.close();
});

describe('sign-up and email confirmation', () => {
  it('creates a pending account and mails a single-use confirmation link', async () => {
    const c = h.client();
    const res = await c.post('/api/auth/signup', signupBody('asha@rao.test'));
    expect(res.status).toBe(202);
    await h.deps.mailer.flush();
    const token = tokenFrom(h.mail, 'asha@rao.test', '/verify-email');
    expect((await c.post('/api/auth/verify-email', { token })).status).toBe(200);
    const again = await c.post('/api/auth/verify-email', { token });
    expect(again.status).toBe(400);
    expect(((await again.json()) as { error: string }).error).toBe('token_used');

    expect((await c.login('asha@rao.test', PASSWORD)).status).toBe(200);
    const me = await c.getJson('/api/me');
    expect(me).toMatchObject({ email: 'asha@rao.test', role: 'client', status: 'pending', emailVerified: true });
  });

  it('answers the same for an email that already has an account, and mails its owner instead', async () => {
    h.mail.clear();
    const res = await h.client().post('/api/auth/signup', signupBody('asha@rao.test'));
    expect(res.status).toBe(202);
    await h.deps.mailer.flush();
    const sent = h.mail.to('asha@rao.test');
    expect(sent).toHaveLength(1);
    expect(sent[0]?.subject).toMatch(/already have/);
  });

  it('refuses an expired confirmation link', async () => {
    const c = h.client();
    await c.post('/api/auth/signup', signupBody('late@rao.test'));
    await h.deps.mailer.flush();
    const token = tokenFrom(h.mail, 'late@rao.test', '/verify-email');
    h.clock.advance(TOKEN_TTL_MS.verify_email + 1000);
    const res = await c.post('/api/auth/verify-email', { token });
    expect(res.status).toBe(400);
    expect(((await res.json()) as { error: string }).error).toBe('token_expired');
  });

  it('refuses a link it never issued', async () => {
    const res = await h.client().post('/api/auth/verify-email', { token: 'x'.repeat(43) });
    expect(((await res.json()) as { error: string }).error).toBe('token_invalid');
  });

  it('checks the fields and asks shops for their capabilities', async () => {
    const bad = await h.client().post('/api/auth/signup', { ...signupBody('x@y.test'), password: 'short', phone: 'abc' });
    expect(bad.status).toBe(400);
    const body = (await bad.json()) as { error: string; fields: Record<string, string> };
    expect(body.error).toBe('invalid_input');
    expect(Object.keys(body.fields)).toEqual(expect.arrayContaining(['password', 'phone']));
    const shop = await h.client().post('/api/auth/signup', { ...signupBody('shop@y.test'), role: 'vendor' });
    expect(shop.status).toBe(400);
    expect(((await shop.json()) as { fields: Record<string, string> }).fields).toHaveProperty('vendor');
  });

  it('an admin cannot approve an account whose email is not confirmed', async () => {
    await h.client().post('/api/auth/signup', signupBody('unconfirmed@rao.test'));
    const users = await h.admin.getJson<Array<{ id: string; email: string }>>('/api/admin/users?status=pending');
    const id = users.find((u) => u.email === 'unconfirmed@rao.test')?.id;
    const res = await h.admin.post(`/api/admin/users/${id}/approve`);
    expect(res.status).toBe(409);
    expect(((await res.json()) as { error: string }).error).toBe('email_unverified');
  });

  it('approval mails the person and opens the portal to them', async () => {
    const shop = await makeUser(h, 'vendor', { approve: false });
    expect((await shop.client.get('/api/jobs')).status).toBe(403);
    await h.admin.postOk(`/api/admin/users/${shop.id}/approve`);
    await h.deps.mailer.flush();
    expect(h.mail.to(shop.email).some((m) => /approved/.test(m.subject))).toBe(true);
    expect((await shop.client.get('/api/jobs')).status).toBe(200);
  });
});

describe('sign-in', () => {
  it('rejects a wrong password and an unknown email with the same answer', async () => {
    const wrong = await h.client().login('asha@rao.test', 'not the password');
    const unknown = await h.client().login('nobody@rao.test', 'not the password');
    expect(wrong.status).toBe(401);
    expect(unknown.status).toBe(401);
    expect(await wrong.json()).toEqual(await unknown.json());
  });

  it('sets an httpOnly, SameSite=Lax session cookie (Secure only over https)', async () => {
    const c = h.client();
    await c.login('asha@rao.test', PASSWORD);
    expect(c.lastSetCookie).toMatch(/HttpOnly/i);
    expect(c.lastSetCookie).toMatch(/SameSite=Lax/i);
    expect(c.lastSetCookie).toMatch(/Path=\//);
    expect(c.lastSetCookie).not.toMatch(/Secure/i);
    const https = loadConfig({ PORTAL_URL: 'https://app.example.com' });
    expect(https.cookieSecure).toBe(true);
  });

  it('locks an email after 5 wrong passwords for 15 minutes, even with the right one', async () => {
    const shop = await makeUser(h, 'client');
    const c = h.client();
    for (let i = 0; i < 5; i++) expect((await c.login(shop.email, 'wrong password!')).status).toBe(401);
    const locked = await c.login(shop.email, PASSWORD);
    expect(locked.status).toBe(429);
    expect(((await locked.json()) as { error: string }).error).toBe('rate_limited');
    h.clock.advance(15 * 60 * 1000 + 1000);
    expect((await c.login(shop.email, PASSWORD)).status).toBe(200);
  });

  it('signing out ends the session on the server', async () => {
    const c = h.client();
    await c.login('asha@rao.test', PASSWORD);
    const stolen = c.cookie;
    expect((await c.post('/api/auth/logout')).status).toBe(200);
    const replay = h.client();
    replay.cookie = stolen;
    expect((await replay.get('/api/me')).status).toBe(401);
  });

  it('a session ends after 14 days without use', async () => {
    const c = h.client();
    await c.login('asha@rao.test', PASSWORD);
    h.clock.advance(SESSION_IDLE_MS - HOUR);
    expect((await c.get('/api/me')).status).toBe(200);
    h.clock.advance(SESSION_IDLE_MS + HOUR);
    expect((await c.get('/api/me')).status).toBe(401);
  });

  it('a session in use is extended, but never past 60 days', async () => {
    const c = h.client();
    await c.login('asha@rao.test', PASSWORD);
    for (let day = 7; day <= 56; day += 7) {
      h.clock.advance(7 * 24 * HOUR);
      expect((await c.get('/api/me')).status, `day ${day}`).toBe(200);
    }
    h.clock.advance(7 * 24 * HOUR); // day 63
    expect((await c.get('/api/me')).status).toBe(401);
  });
});

describe('the Origin check on every state-changing request', () => {
  it('refuses a write without an Origin header or from another site', async () => {
    const c = h.client();
    await c.login('asha@rao.test', PASSWORD);
    for (const origin of [null, 'https://evil.example', 'http://localhost:9999']) {
      const res = await c.request('POST', '/api/auth/logout', { origin });
      expect(res.status, String(origin)).toBe(403);
      expect(((await res.json()) as { error: string }).error).toBe('bad_origin');
    }
    const login = await h.client().request('POST', '/api/auth/login', {
      json: { email: 'asha@rao.test', password: PASSWORD },
      origin: 'https://evil.example',
    });
    expect(login.status).toBe(403);
    // The other loopback spelling of the same local portal is the same site.
    expect((await c.request('POST', '/api/auth/logout', { origin: 'http://127.0.0.1:8787' })).status).toBe(200);
    expect(ORIGIN).toBe('http://localhost:8787');
  });
});

describe('password reset', () => {
  it('mails a link only to existing accounts, and answers the same either way', async () => {
    h.mail.clear();
    const known = await h.client().post('/api/auth/forgot-password', { email: 'asha@rao.test' });
    const unknown = await h.client().post('/api/auth/forgot-password', { email: 'ghost@rao.test' });
    expect(known.status).toBe(202);
    expect(unknown.status).toBe(202);
    expect(await known.json()).toEqual(await unknown.json());
    await h.deps.mailer.flush();
    expect(h.mail.to('asha@rao.test')).toHaveLength(1);
    expect(h.mail.to('ghost@rao.test')).toHaveLength(0);
  });

  it('sets a new password once, signs out every session, and the old password stops working', async () => {
    const other = h.client();
    await other.login('asha@rao.test', PASSWORD);
    await h.client().post('/api/auth/forgot-password', { email: 'asha@rao.test' });
    await h.deps.mailer.flush();
    const token = tokenFrom(h.mail, 'asha@rao.test', '/reset-password');
    const c = h.client();
    expect((await c.post('/api/auth/reset-password', { token, password: 'a brand new password' })).status).toBe(200);
    expect((await other.get('/api/me')).status).toBe(401);
    expect((await h.client().login('asha@rao.test', PASSWORD)).status).toBe(401);
    expect((await h.client().login('asha@rao.test', 'a brand new password')).status).toBe(200);
    const reuse = await c.post('/api/auth/reset-password', { token, password: 'yet another password' });
    expect(((await reuse.json()) as { error: string }).error).toBe('token_used');
  });

  it('a reset link expires after an hour, and a newer link replaces an older one', async () => {
    await h.client().post('/api/auth/forgot-password', { email: 'asha@rao.test' });
    await h.deps.mailer.flush();
    const first = tokenFrom(h.mail, 'asha@rao.test', '/reset-password');
    await h.client().post('/api/auth/forgot-password', { email: 'asha@rao.test' });
    await h.deps.mailer.flush();
    const second = tokenFrom(h.mail, 'asha@rao.test', '/reset-password');
    expect(second).not.toBe(first);
    const old = await h.client().post('/api/auth/reset-password', { token: first, password: 'some new password' });
    expect(((await old.json()) as { error: string }).error).toBe('token_used');
    h.clock.advance(TOKEN_TTL_MS.reset_password + 1000);
    const late = await h.client().post('/api/auth/reset-password', { token: second, password: 'some new password' });
    expect(((await late.json()) as { error: string }).error).toBe('token_expired');
  });

  it('a verification token cannot be used as a reset token', async () => {
    await h.client().post('/api/auth/signup', signupBody('cross@rao.test'));
    await h.deps.mailer.flush();
    const token = tokenFrom(h.mail, 'cross@rao.test', '/verify-email');
    const res = await h.client().post('/api/auth/reset-password', { token, password: 'some new password' });
    expect(((await res.json()) as { error: string }).error).toBe('token_invalid');
  });
});

describe('mail rate limits (production limits)', () => {
  it('limits sign-up and reset mails to 10 an hour from one address', async () => {
    const p = await startPortal({}, { productionLimits: true });
    try {
      for (let i = 0; i < 10; i++) {
        expect((await p.client().post('/api/auth/forgot-password', { email: `n${i}@x.test` })).status).toBe(202);
      }
      expect((await p.client().post('/api/auth/forgot-password', { email: 'n11@x.test' })).status).toBe(429);
      expect((await p.client().post('/api/auth/signup', signupBody('n12@x.test'))).status).toBe(429);
    } finally {
      await p.close();
    }
  });
});

describe('local mail without SMTP', () => {
  it('writes each mail as an .eml file into DATA_DIR/outbox', async () => {
    const { OutboxTransport, Mailer } = await import('../src/mail/mailer.js');
    const transport = new OutboxTransport(h.config.outboxDir);
    const mailer = new Mailer(transport, h.config.mailFrom, h.deps.log);
    mailer.send({ to: 'someone@example.test', subject: 'Hello', text: 'Open http://localhost:8787/x?token=abc' });
    await mailer.flush();
    const files = readdirSync(h.config.outboxDir).filter((f) => f.endsWith('.eml'));
    expect(files).toHaveLength(1);
    const { readFileSync } = await import('node:fs');
    const raw = readFileSync(`${h.config.outboxDir}/${files[0]}`, 'utf8');
    expect(raw).toMatch(/^To: someone@example\.test/m);
    expect(raw).toMatch(/^Subject: Hello/m);
  });

  it('is the transport chosen when SMTP_HOST is not set', async () => {
    const { defaultTransport } = await import('../src/deps.js');
    expect(defaultTransport(h.config).description).toMatch(/^outbox folder/);
    const withSmtp = loadConfig({ SMTP_HOST: 'smtp.example.com', SMTP_PORT: '587', SMTP_USER: 'u', SMTP_PASS: 'p' });
    expect(defaultTransport(withSmtp).description).toBe('SMTP smtp.example.com:587');
  });
});
