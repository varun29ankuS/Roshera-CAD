import { getConnInfo } from '@hono/node-server/conninfo';
import type { Context } from 'hono';
import { deleteCookie, setCookie } from 'hono/cookie';
import type { AppEnv, Deps } from '../context.js';

export function sessionCookieName(deps: Deps): string {
  // The __Host- prefix makes browsers refuse the cookie unless it is Secure, host-only and path=/.
  return deps.config.cookieSecure ? '__Host-roshera_session' : 'roshera_session';
}

export function setSessionCookie(c: Context<AppEnv>, deps: Deps, token: string, expiresAt: number): void {
  setCookie(c, sessionCookieName(deps), token, {
    httpOnly: true,
    secure: deps.config.cookieSecure,
    sameSite: 'Lax',
    path: '/',
    expires: new Date(expiresAt),
  });
}

export function clearSessionCookie(c: Context<AppEnv>, deps: Deps): void {
  deleteCookie(c, sessionCookieName(deps), { path: '/', secure: deps.config.cookieSecure });
}

export function clientIp(c: Context<AppEnv>): string {
  try {
    return getConnInfo(c).remote.address ?? 'unknown';
  } catch {
    return 'unknown';
  }
}
