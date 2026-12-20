import { Hono } from 'hono';
import { bodyLimit } from 'hono/body-limit';
import { getCookie } from 'hono/cookie';
import { secureHeaders } from 'hono/secure-headers';
import { resolveSession } from './auth/sessions.js';
import { loadActor } from './authz.js';
import type { AppEnv, Deps } from './context.js';
import { AppError } from './lib/errors.js';
import { clearSessionCookie, sessionCookieName } from './lib/http.js';
import { adminRoutes } from './routes/admin.js';
import { authRoutes } from './routes/auth.js';
import { eventRoutes } from './routes/events.js';
import { jobRoutes } from './routes/jobs.js';
import { serveWebApp } from './routes/static.js';

const STATE_CHANGING = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);
/** JSON bodies are small; file uploads have their own streamed limit. */
const JSON_BODY_LIMIT = 256 * 1024;

export function createApp(deps: Deps): Hono<AppEnv> {
  const app = new Hono<AppEnv>();

  // Registered first so it runs last: a file download keeps its own, stricter policy instead of
  // the page policy that secureHeaders writes over every response.
  app.use('*', async (c, next) => {
    await next();
    if (c.res.headers.get('content-disposition')?.startsWith('attachment') === true) {
      c.res.headers.set('Content-Security-Policy', "default-src 'none'; sandbox");
    }
  });

  app.use(
    '*',
    secureHeaders({
      contentSecurityPolicy: {
        defaultSrc: ["'self'"],
        scriptSrc: ["'self'"],
        styleSrc: ["'self'", 'https://fonts.googleapis.com'],
        fontSrc: ["'self'", 'https://fonts.gstatic.com'],
        imgSrc: ["'self'", 'data:'],
        connectSrc: ["'self'"],
        frameAncestors: ["'none'"],
        baseUri: ["'none'"],
        formAction: ["'self'"],
        objectSrc: ["'none'"],
      },
      referrerPolicy: 'same-origin',
      xFrameOptions: 'DENY',
      strictTransportSecurity: deps.config.cookieSecure ? 'max-age=31536000' : false,
      crossOriginResourcePolicy: 'same-origin',
      crossOriginOpenerPolicy: 'same-origin',
    }),
  );

  app.use('/api/*', async (c, next) => {
    c.header('Cache-Control', 'no-store');
    // Cross-site request forgery: a state-changing request must come from the portal's own pages.
    if (STATE_CHANGING.has(c.req.method)) {
      const origin = c.req.header('origin');
      if (origin === undefined || !deps.config.allowedOrigins.has(origin)) {
        throw new AppError(403, 'bad_origin', 'This request did not come from the portal.');
      }
    }
    // Who is asking: the session cookie, checked against the database on every request.
    const token = getCookie(c, sessionCookieName(deps)) ?? null;
    c.set('sessionToken', token);
    c.set('actor', null);
    if (token !== null && token.length <= 100) {
      const session = resolveSession(deps.db, token, deps.now());
      if (session === null) {
        clearSessionCookie(c, deps);
      } else {
        c.set('actor', loadActor(deps.db, session.userId));
      }
    }
    await next();
  });

  // Uploads stream their own bodies with a per-file limit; everything else is small JSON.
  app.use('/api/*', async (c, next) => {
    const isUpload = c.req.method === 'PUT' || /\/attachments$/.test(c.req.path);
    if (isUpload) return next();
    return bodyLimit({
      maxSize: JSON_BODY_LIMIT,
      onError: () => {
        throw new AppError(413, 'body_too_large', 'Request too large.');
      },
    })(c, next);
  });

  app.route('/api', authRoutes(deps));
  app.route('/api', jobRoutes(deps));
  app.route('/api', adminRoutes(deps));
  app.route('/api', eventRoutes(deps));
  app.all('/api/*', () => {
    throw new AppError(404, 'not_found', 'No such API route.');
  });

  serveWebApp(app, deps);

  app.onError((err, c) => {
    if (err instanceof AppError) {
      return c.json({ error: err.code, message: err.message, ...(err.fields ? { fields: err.fields } : {}) }, err.status);
    }
    deps.log.error('unhandled error', {
      method: c.req.method,
      path: c.req.path,
      error: err instanceof Error ? (err.stack ?? err.message) : String(err),
    });
    return c.json({ error: 'internal', message: 'Something went wrong on the server.' }, 500);
  });

  return app;
}
