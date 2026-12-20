import { RateLimiter } from './auth/rateLimit.js';
import type { Config } from './config.js';
import type { Deps, Limiters } from './context.js';
import type { Db } from './db/client.js';
import { EventHub } from './events.js';
import type { Logger } from './lib/log.js';
import { Mailer, OutboxTransport, SmtpTransport, type MailTransport } from './mail/mailer.js';

const MINUTE = 60 * 1000;

export function createLimiters(): Limiters {
  return {
    loginPerEmail: new RateLimiter(5, 15 * MINUTE),
    loginPerIp: new RateLimiter(30, 15 * MINUTE),
    mailPerIp: new RateLimiter(10, 60 * MINUTE),
  };
}

/** SMTP when SMTP_HOST is set; otherwise .eml files in DATA_DIR/outbox. */
export function defaultTransport(config: Config): MailTransport {
  return config.smtp !== null ? new SmtpTransport(config.smtp) : new OutboxTransport(config.outboxDir);
}

export function createDeps(opts: {
  config: Config;
  db: Db;
  log: Logger;
  transport?: MailTransport;
  now?: () => number;
  limiters?: Limiters;
}): Deps {
  const transport = opts.transport ?? defaultTransport(opts.config);
  return {
    config: opts.config,
    db: opts.db,
    log: opts.log,
    mailer: new Mailer(transport, opts.config.mailFrom, opts.log),
    hub: new EventHub(),
    now: opts.now ?? Date.now,
    limiters: opts.limiters ?? createLimiters(),
  };
}
