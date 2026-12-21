import { Hono } from 'hono';
import { approvedActor, requireApproved, requireRole } from '../authz.js';
import type { AppEnv, Deps } from '../context.js';
import { ACCOUNT_STATUSES, ROLES, type AccountStatus, type Role } from '../db/schema.js';
import { badRequest } from '../lib/errors.js';
import { inviteAccount, reissueInvite, writeProfile } from '../services/accounts.js';
import { approveUser, assertEditable, getUser, listUsers, suspendUser } from '../services/admin.js';
import { createJobForClient } from '../services/jobs.js';
import { adminOverview } from '../services/overview.js';
import { adminJobSchema, inviteSchema, parseBody, profileUpdateSchema, reissueInviteSchema } from '../validation.js';
import { jsonBody } from './auth.js';

export function adminRoutes(deps: Deps): Hono<AppEnv> {
  const r = new Hono<AppEnv>();
  /** Whether mail really goes out (SMTP set), or only into the local outbox folder. */
  const mailLeavesServer = (): boolean => deps.config.smtp !== null;

  r.use('/admin/*', requireApproved, async (c, next) => {
    requireRole(approvedActor(c), 'admin');
    await next();
  });

  r.get('/admin/users', (c) => {
    const status = c.req.query('status');
    const role = c.req.query('role');
    if (status !== undefined && !(ACCOUNT_STATUSES as readonly string[]).includes(status)) {
      throw badRequest('invalid_input', 'Unknown status.');
    }
    if (role !== undefined && !(ROLES as readonly string[]).includes(role)) {
      throw badRequest('invalid_input', 'Unknown role.');
    }
    return c.json(
      listUsers(deps, {
        ...(status !== undefined ? { status: status as AccountStatus } : {}),
        ...(role !== undefined ? { role: role as Role } : {}),
      }),
    );
  });

  // Add a client or a shop; they join from the invitation link (also returned, to pass on by hand).
  r.post('/admin/users', async (c) => {
    const input = parseBody(inviteSchema, await jsonBody(c));
    const { id, link } = inviteAccount(deps, approvedActor(c), input);
    return c.json({ account: getUser(deps, id), link, emailed: mailLeavesServer() }, 201);
  });

  // A new invitation link for someone not joined yet; the earlier ones stop working.
  r.post('/admin/users/:id/invite', async (c) => {
    const { mail } = parseBody(reissueInviteSchema, await jsonBody(c));
    return c.json({ ...reissueInvite(deps, approvedActor(c), c.req.param('id'), mail), emailed: mail && mailLeavesServer() });
  });

  // The experiment's figures and the latest activity.
  r.get('/admin/overview', (c) => c.json(adminOverview(deps)));

  // A job in a client's name, created by the admin (for a drawing that came another way).
  r.post('/admin/jobs', async (c) => {
    const { clientId, ...input } = parseBody(adminJobSchema, await jsonBody(c));
    return c.json(createJobForClient(deps, approvedActor(c), clientId, input), 201);
  });

  r.get('/admin/users/:id', (c) => c.json(getUser(deps, c.req.param('id'))));

  r.patch('/admin/users/:id', async (c) => {
    const id = c.req.param('id');
    assertEditable(getUser(deps, id));
    writeProfile(deps, id, parseBody(profileUpdateSchema, await jsonBody(c)));
    return c.json(getUser(deps, id));
  });

  r.post('/admin/users/:id/approve', (c) => {
    approveUser(deps, approvedActor(c), c.req.param('id'));
    return c.json(getUser(deps, c.req.param('id')));
  });

  r.post('/admin/users/:id/suspend', (c) => {
    suspendUser(deps, approvedActor(c), c.req.param('id'));
    return c.json(getUser(deps, c.req.param('id')));
  });

  return r;
}
