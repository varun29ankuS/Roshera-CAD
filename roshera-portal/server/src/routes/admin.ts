import { Hono } from 'hono';
import { approvedActor, requireApproved, requireRole } from '../authz.js';
import type { AppEnv, Deps } from '../context.js';
import { ACCOUNT_STATUSES, ROLES, type AccountStatus, type Role } from '../db/schema.js';
import { badRequest } from '../lib/errors.js';
import { writeProfile } from '../services/accounts.js';
import { approveUser, assertEditable, getUser, listUsers, suspendUser } from '../services/admin.js';
import { parseBody, profileUpdateSchema } from '../validation.js';
import { jsonBody } from './auth.js';

export function adminRoutes(deps: Deps): Hono<AppEnv> {
  const r = new Hono<AppEnv>();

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
