// Test harness: the real app, served over real HTTP on a random port, with a temporary SQLite file
// and data folder. Nothing of ours is mocked. Mail goes to a recording transport (the one stand-in
// the brief allows), and time comes from a clock the tests can move forward.

import { mkdtempSync, rmSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { serve, type ServerType } from '@hono/node-server';
import { createApp } from '../src/app.js';
import { loadConfig, type Config } from '../src/config.js';
import type { Deps } from '../src/context.js';
import { openDatabase, runMigrations, type OpenDatabase } from '../src/db/client.js';
import { RateLimiter } from '../src/auth/rateLimit.js';
import { createDeps, createLimiters } from '../src/deps.js';
import type { Logger } from '../src/lib/log.js';
import type { Mail, MailTransport } from '../src/mail/mailer.js';
import { createAdmin } from '../src/services/accounts.js';

export const ORIGIN = 'http://localhost:8787';
export const PASSWORD = 'correct horse battery';

export class TestClock {
  private offset = 0;
  readonly now = (): number => Date.now() + this.offset;
  advance(ms: number): void {
    this.offset += ms;
  }
}

export class RecordingTransport implements MailTransport {
  readonly description = 'recording (tests)';
  readonly sent: Mail[] = [];
  deliver(_from: string, mail: Mail): Promise<void> {
    this.sent.push(mail);
    return Promise.resolve();
  }
  to(address: string): Mail[] {
    return this.sent.filter((m) => m.to === address);
  }
  clear(): void {
    this.sent.length = 0;
  }
}

export const silentLog: Logger & { errors: string[] } = {
  errors: [],
  info: () => undefined,
  warn: () => undefined,
  error(message) {
    this.errors.push(message);
  },
};

export interface Harness {
  baseUrl: string;
  deps: Deps;
  config: Config;
  clock: TestClock;
  mail: RecordingTransport;
  dataDir: string;
  database: OpenDatabase;
  client(): Client;
  /** A signed-in admin client. */
  admin: Client;
  close(): Promise<void>;
}

/**
 * Start a portal. Sign-up mails are limited per address, and every test user signs up from
 * 127.0.0.1, so the mail limit is raised unless a test asks for the production limits.
 */
export async function startPortal(
  env: Record<string, string> = {},
  opts: { productionLimits?: boolean; webDistDir?: string } = {},
): Promise<Harness> {
  const dataDir = mkdtempSync(join(tmpdir(), 'roshera-portal-test-'));
  const config: Config = {
    ...loadConfig({ DATA_DIR: dataDir, PORTAL_URL: ORIGIN, MAX_FILE_MB: '1', ...env }),
    webDistDir: opts.webDistDir ?? null,
  };
  const database = openDatabase(config.databasePath);
  runMigrations(database.db);
  const clock = new TestClock();
  const mail = new RecordingTransport();
  const limiters = createLimiters();
  if (opts.productionLimits !== true) limiters.mailPerIp = new RateLimiter(10_000, 60 * 60 * 1000);
  const deps = createDeps({ config, db: database.db, log: silentLog, transport: mail, now: clock.now, limiters });
  const app = createApp(deps);
  const server: ServerType = await new Promise((resolve) => {
    const s = serve({ fetch: app.fetch, port: 0, hostname: '127.0.0.1' }, () => resolve(s));
  });
  const { port } = server.address() as AddressInfo;
  const baseUrl = `http://127.0.0.1:${port}`;

  await createAdmin(database.db, { email: 'admin@roshera.test', password: PASSWORD, fullName: 'Portal Admin' }, clock.now());
  const admin = new Client(baseUrl);
  await admin.login('admin@roshera.test', PASSWORD);

  return {
    baseUrl,
    deps,
    config,
    clock,
    mail,
    dataDir,
    database,
    admin,
    client: () => new Client(baseUrl),
    async close() {
      const s = server as unknown as { closeAllConnections?: () => void; close: (cb: () => void) => void };
      s.closeAllConnections?.();
      await new Promise<void>((resolve) => s.close(() => resolve()));
      await deps.mailer.flush();
      database.close();
      rmSync(dataDir, { recursive: true, force: true });
    },
  };
}

type RequestBody = NonNullable<RequestInit['body']>;

export interface RequestOptions {
  json?: unknown;
  body?: RequestBody;
  headers?: Record<string, string>;
  /** Origin header to send; null sends none. Defaults to the portal's own origin. */
  origin?: string | null;
  signal?: AbortSignal;
}

/** A browser stand-in: keeps the session cookie and sends the portal's Origin on writes. */
export class Client {
  cookie: string | null = null;
  lastSetCookie: string | null = null;

  constructor(readonly baseUrl: string) {}

  async request(method: string, path: string, opts: RequestOptions = {}): Promise<Response> {
    const headers: Record<string, string> = { ...opts.headers };
    if (this.cookie !== null) headers.cookie = this.cookie;
    const origin = opts.origin === undefined ? ORIGIN : opts.origin;
    if (origin !== null && method !== 'GET') headers.origin = origin;
    let body: RequestBody | undefined = opts.body;
    if (opts.json !== undefined) {
      headers['content-type'] = 'application/json';
      body = JSON.stringify(opts.json);
    }
    const init: RequestInit & { duplex?: 'half' } = { method, headers };
    if (body !== undefined) init.body = body;
    if (body instanceof ReadableStream) init.duplex = 'half';
    if (opts.signal !== undefined) init.signal = opts.signal;
    const res = await fetch(this.baseUrl + path, init);
    // Apply every Set-Cookie in order, as a browser does (a stale cookie may be cleared and a new
    // one set in the same response).
    for (const set of res.headers.getSetCookie()) {
      this.lastSetCookie = set;
      const pair = set.split(';')[0] ?? '';
      const value = pair.slice(pair.indexOf('=') + 1);
      const expired = /max-age=0/i.test(set) || value === '';
      this.cookie = expired ? null : pair;
    }
    return res;
  }

  get(path: string, opts?: RequestOptions): Promise<Response> {
    return this.request('GET', path, opts);
  }
  post(path: string, json?: unknown, opts: RequestOptions = {}): Promise<Response> {
    return this.request('POST', path, { ...opts, json: json ?? {} });
  }
  patch(path: string, json: unknown, opts: RequestOptions = {}): Promise<Response> {
    return this.request('PATCH', path, { ...opts, json });
  }

  async getJson<T = any>(path: string): Promise<T> {
    const res = await this.get(path);
    if (res.status !== 200) throw new Error(`GET ${path} -> ${res.status} ${await res.text()}`);
    return (await res.json()) as T;
  }

  async postOk<T = any>(path: string, json?: unknown): Promise<T> {
    const res = await this.post(path, json);
    if (res.status >= 300) throw new Error(`POST ${path} -> ${res.status} ${await res.text()}`);
    return (await res.json()) as T;
  }

  async login(email: string, password: string): Promise<Response> {
    const res = await this.post('/api/auth/login', { email, password });
    return res;
  }

  async upload(path: string, name: string, data: Uint8Array | string, method = 'PUT'): Promise<Response> {
    const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data;
    return this.request(method, `${path}?name=${encodeURIComponent(name)}`, {
      body: bytes,
      headers: { 'content-type': 'application/octet-stream' },
    });
  }
}

/** The token in the last link of the last mail sent to `address`. */
export function tokenFrom(mail: RecordingTransport, address: string, path: string): string {
  const mails = mail.to(address);
  for (let i = mails.length - 1; i >= 0; i--) {
    const m = mails[i]?.text.match(new RegExp(`${path}\\?token=([A-Za-z0-9_-]+)`));
    if (m?.[1] !== undefined) return m[1];
  }
  throw new Error(`no ${path} token mailed to ${address}`);
}

export interface Person {
  id: string;
  email: string;
  client: Client;
}

let counter = 0;

/** Sign up, confirm the email, and (unless `approve` is false) have the admin approve. */
export async function makeUser(
  h: Harness,
  role: 'client' | 'vendor',
  opts: { name?: string; city?: string; processes?: string[]; approve?: boolean } = {},
): Promise<Person> {
  counter += 1;
  const name = opts.name ?? `${role} ${counter}`;
  const email = `${role}${counter}-${Math.random().toString(36).slice(2, 8)}@example.test`;
  const c = h.client();
  const body: Record<string, unknown> = {
    email,
    password: PASSWORD,
    fullName: name,
    company: `${name} Ltd`,
    phone: '+91 98765 43210',
    role,
  };
  if (role === 'vendor') {
    body.vendor = {
      processes: opts.processes ?? ['cnc_milling'],
      materials: ['Aluminium 6061'],
      city: opts.city ?? 'Pune',
      capabilityNote: '3-axis milling up to 600 mm.',
    };
  }
  const signup = await c.post('/api/auth/signup', body);
  if (signup.status !== 202) throw new Error(`signup -> ${signup.status} ${await signup.text()}`);
  await h.deps.mailer.flush();
  const verify = await c.post('/api/auth/verify-email', { token: tokenFrom(h.mail, email, '/verify-email') });
  if (verify.status !== 200) throw new Error(`verify -> ${verify.status} ${await verify.text()}`);
  const users = await h.admin.getJson<Array<{ id: string; email: string }>>('/api/admin/users');
  const id = users.find((u) => u.email === email)?.id;
  if (id === undefined) throw new Error('new user not listed');
  if (opts.approve !== false) await h.admin.postOk(`/api/admin/users/${id}/approve`);
  const login = await c.login(email, PASSWORD);
  if (login.status !== 200) throw new Error(`login -> ${login.status}`);
  return { id, email, client: c };
}

export function futureDate(days: number, clock: TestClock): string {
  return new Date(clock.now() + days * 86_400_000).toISOString().slice(0, 10);
}

export async function makeJob(h: Harness, owner: Person, title = 'Bracket, 6061'): Promise<string> {
  const { id } = await owner.client.postOk<{ id: string }>('/api/jobs', {
    title,
    material: 'Aluminium 6061-T6',
    quantity: 25,
    neededBy: futureDate(30, h.clock),
    notes: 'Anodise clear. Break all edges.',
  });
  return id;
}

export function quoteBody(h: Harness, price = '12500.50'): Record<string, unknown> {
  return { price, currency: 'INR', leadTimeDays: 14, validUntil: futureDate(10, h.clock), notes: 'Includes anodising.' };
}

/** Read an SSE stream until `count` events (not keep-alives) arrive or `ms` pass. */
export async function readEvents(res: Response, ms: number, count = Infinity): Promise<Array<{ event: string; data: string }>> {
  const reader = res.body?.getReader();
  if (reader === undefined) throw new Error('no stream');
  const decoder = new TextDecoder();
  const events: Array<{ event: string; data: string }> = [];
  let buffer = '';
  const deadline = Date.now() + ms;
  while (Date.now() < deadline && events.length < count) {
    const chunk = await Promise.race([
      reader.read(),
      new Promise<null>((resolve) => setTimeout(() => resolve(null), Math.max(1, deadline - Date.now()))),
    ]);
    if (chunk === null || chunk.done) break;
    buffer += decoder.decode(chunk.value, { stream: true });
    let idx: number;
    while ((idx = buffer.indexOf('\n\n')) >= 0) {
      const block = buffer.slice(0, idx);
      buffer = buffer.slice(idx + 2);
      const event = /^event: ?(.*)$/m.exec(block)?.[1];
      const data = /^data: ?(.*)$/m.exec(block)?.[1];
      if (event !== undefined) events.push({ event, data: data ?? '' });
    }
  }
  await reader.cancel().catch(() => undefined);
  return events;
}
