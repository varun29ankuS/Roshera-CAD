import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import nodemailer, { type Transporter } from 'nodemailer';
import { randomStorageName } from '../auth/crypto.js';
import type { SmtpConfig } from '../config.js';
import type { Logger } from '../lib/log.js';

export interface Mail {
  to: string;
  subject: string;
  text: string;
}

/** Where mail goes: an SMTP server, or the local outbox folder when no SMTP server is set. */
export interface MailTransport {
  readonly description: string;
  deliver(from: string, mail: Mail): Promise<void>;
}

export class SmtpTransport implements MailTransport {
  readonly description: string;
  private readonly transporter: Transporter;

  constructor(smtp: SmtpConfig) {
    this.description = `SMTP ${smtp.host}:${smtp.port}`;
    this.transporter = nodemailer.createTransport({
      host: smtp.host,
      port: smtp.port,
      secure: smtp.secure,
      requireTLS: !smtp.secure && smtp.port === 587,
      auth: smtp.user !== null && smtp.pass !== null ? { user: smtp.user, pass: smtp.pass } : undefined,
    });
  }

  async deliver(from: string, mail: Mail): Promise<void> {
    await this.transporter.sendMail({ from, to: mail.to, subject: mail.subject, text: mail.text });
  }
}

/**
 * Writes each mail as a standard .eml file (open it in any mail program) into the outbox folder.
 * Used on a local machine without SMTP, so sign-up, reset and notifications still work end to end.
 */
export class OutboxTransport implements MailTransport {
  readonly description: string;
  private readonly transporter: Transporter;

  constructor(private readonly dir: string) {
    this.description = `outbox folder ${dir}`;
    mkdirSync(dir, { recursive: true });
    this.transporter = nodemailer.createTransport({ streamTransport: true, buffer: true, newline: 'windows' });
  }

  async deliver(from: string, mail: Mail): Promise<void> {
    const info = await this.transporter.sendMail({
      from,
      to: mail.to,
      subject: mail.subject,
      text: mail.text,
    });
    const raw: unknown = info.message;
    if (!Buffer.isBuffer(raw)) throw new Error('The mail could not be rendered.');
    const stamp = new Date().toISOString().replace(/[:.]/g, '-');
    writeFileSync(join(this.dir, `${stamp}-${randomStorageName().slice(0, 8)}.eml`), raw);
  }
}

/**
 * Sends mail without holding up the request that caused it: a failure is logged, never thrown.
 * `flush()` waits for everything in flight (used on shutdown and in tests).
 */
export class Mailer {
  private readonly inFlight = new Set<Promise<void>>();

  constructor(
    private readonly transport: MailTransport,
    private readonly from: string,
    private readonly log: Logger,
  ) {}

  get description(): string {
    return this.transport.description;
  }

  send(mail: Mail): void {
    const p = this.transport
      .deliver(this.from, mail)
      .then(() => {
        this.log.info('mail sent', { to: mail.to, subject: mail.subject, via: this.transport.description });
      })
      .catch((err: unknown) => {
        this.log.error('mail failed', {
          to: mail.to,
          subject: mail.subject,
          via: this.transport.description,
          error: err instanceof Error ? err.message : String(err),
        });
      })
      .finally(() => {
        this.inFlight.delete(p);
      });
    this.inFlight.add(p);
  }

  async flush(): Promise<void> {
    while (this.inFlight.size > 0) await Promise.all([...this.inFlight]);
  }
}
