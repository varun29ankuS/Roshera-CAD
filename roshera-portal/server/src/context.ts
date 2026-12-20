import type { RateLimiter } from './auth/rateLimit.js';
import type { Config } from './config.js';
import type { Db } from './db/client.js';
import type { AccountStatus, Role } from './db/schema.js';
import type { EventHub } from './events.js';
import type { Logger } from './lib/log.js';
import type { Mailer } from './mail/mailer.js';

export interface Limiters {
  /** Failed sign-ins per email address. */
  loginPerEmail: RateLimiter;
  /** Failed sign-ins per client address. */
  loginPerIp: RateLimiter;
  /** Sign-ups, password-reset and verification mails per client address. */
  mailPerIp: RateLimiter;
}

/** Everything a route or service needs, passed in so tests can run the real thing on temp folders. */
export interface Deps {
  config: Config;
  db: Db;
  mailer: Mailer;
  hub: EventHub;
  log: Logger;
  /** Unix ms. Injected so expiry rules can be tested without waiting. */
  now: () => number;
  limiters: Limiters;
}

/** The signed-in person making a request. */
export interface Actor {
  id: string;
  email: string;
  emailVerified: boolean;
  role: Role;
  status: AccountStatus;
  fullName: string;
  company: string;
}

export type AppEnv = {
  Variables: {
    actor: Actor | null;
    sessionToken: string | null;
  };
};
