import { Hono, type Context } from 'hono';
import { clearSessionCookie, clientIp, setSessionCookie } from '../lib/http.js';
import { approvedActor, requireApproved, requireSignedIn } from '../authz.js';
import type { AppEnv, Deps } from '../context.js';
import { AppError } from '../lib/errors.js';
import {
  acceptInvite,
  accountView,
  changePassword,
  forgotPassword,
  inviteInfo,
  login,
  logout,
  resendVerification,
  resetPassword,
  signup,
  verifyEmail,
  writeProfile,
} from '../services/accounts.js';
import {
  changePasswordSchema,
  forgotSchema,
  loginSchema,
  parseBody,
  profileUpdateSchema,
  resetSchema,
  signupSchema,
  tokenSchema,
} from '../validation.js';

export async function jsonBody(c: Context<AppEnv>): Promise<unknown> {
  const type = c.req.header('content-type') ?? '';
  if (!type.toLowerCase().startsWith('application/json')) {
    throw new AppError(415, 'json_required', 'Send JSON.');
  }
  try {
    return await c.req.json();
  } catch {
    throw new AppError(400, 'bad_json', 'The request body is not valid JSON.');
  }
}

export function authRoutes(deps: Deps): Hono<AppEnv> {
  const r = new Hono<AppEnv>();

  r.post('/auth/signup', async (c) => {
    const input = parseBody(signupSchema, await jsonBody(c));
    await signup(deps, input, clientIp(c));
    return c.json({ ok: true, message: 'Check your email for a link to confirm your address.' }, 202);
  });

  r.post('/auth/verify-email', async (c) => {
    const { token } = parseBody(tokenSchema, await jsonBody(c));
    verifyEmail(deps, token);
    return c.json({ ok: true });
  });

  r.post('/auth/resend-verification', requireSignedIn, async (c) => {
    const actor = c.get('actor');
    if (actor === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
    resendVerification(deps, actor, clientIp(c));
    return c.json({ ok: true });
  });

  r.post('/auth/login', async (c) => {
    const { email, password } = parseBody(loginSchema, await jsonBody(c));
    const session = await login(deps, email, password, clientIp(c));
    setSessionCookie(c, deps, session.token, session.expiresAt);
    return c.json({ ok: true });
  });

  r.post('/auth/logout', async (c) => {
    const token = c.get('sessionToken');
    if (token !== null) logout(deps, token);
    clearSessionCookie(c, deps);
    return c.json({ ok: true });
  });

  r.post('/auth/forgot-password', async (c) => {
    const { email } = parseBody(forgotSchema, await jsonBody(c));
    forgotPassword(deps, email, clientIp(c));
    return c.json({ ok: true, message: 'If an account uses this address, a reset link is on its way.' }, 202);
  });

  r.post('/auth/reset-password', async (c) => {
    const { token, password } = parseBody(resetSchema, await jsonBody(c));
    await resetPassword(deps, token, password);
    clearSessionCookie(c, deps);
    return c.json({ ok: true });
  });

  /** The signed-in account, whatever its status: pending and suspended users see their state. */
  /** Who an invitation link is for (the link is not spent). */
  r.post('/auth/invite', async (c) => {
    const { token } = parseBody(tokenSchema, await jsonBody(c));
    return c.json(inviteInfo(deps, token));
  });

  /** Set the first password from an invitation link, and sign in (replacing whoever was signed in here). */
  r.post('/auth/accept-invite', async (c) => {
    const { token, password } = parseBody(resetSchema, await jsonBody(c));
    const previous = c.get('sessionToken');
    const session = await acceptInvite(deps, token, password);
    if (previous !== null) logout(deps, previous);
    setSessionCookie(c, deps, session.token, session.expiresAt);
    return c.json({ ok: true });
  });

  r.get('/me', requireSignedIn, (c) => {
    const actor = c.get('actor');
    if (actor === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
    const view = accountView(deps, actor.id);
    if (view === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
    return c.json(view);
  });

  r.patch('/me', requireApproved, async (c) => {
    const actor = approvedActor(c);
    const update = parseBody(profileUpdateSchema, await jsonBody(c));
    writeProfile(deps, actor.id, update);
    return c.json(accountView(deps, actor.id));
  });

  r.post('/me/password', requireSignedIn, async (c) => {
    const actor = c.get('actor');
    if (actor === null) throw new AppError(401, 'not_signed_in', 'Sign in first.');
    const { currentPassword, newPassword } = parseBody(changePasswordSchema, await jsonBody(c));
    const session = await changePassword(deps, actor, currentPassword, newPassword);
    setSessionCookie(c, deps, session.token, session.expiresAt);
    return c.json({ ok: true });
  });

  return r;
}
