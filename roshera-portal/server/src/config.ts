import { existsSync } from 'node:fs';
import { isAbsolute, join, resolve } from 'node:path';
import { ENV_FILE, PORTAL_ROOT, WEB_DIST_DIR } from './paths.js';

export interface SmtpConfig {
  host: string;
  port: number;
  /** true = TLS from the first byte (port 465); false = STARTTLS when the server offers it. */
  secure: boolean;
  user: string | null;
  pass: string | null;
}

export interface Config {
  port: number;
  host: string;
  dataDir: string;
  databasePath: string;
  filesDir: string;
  outboxDir: string;
  portalUrl: URL;
  /** Origins accepted on state-changing requests. */
  allowedOrigins: ReadonlySet<string>;
  /** Secure cookies need HTTPS; a local http://localhost portal sends them without the flag. */
  cookieSecure: boolean;
  maxFileBytes: number;
  smtp: SmtpConfig | null;
  mailFrom: string;
  /** Built web app to serve, or null when it has not been built. */
  webDistDir: string | null;
}

export const DEFAULT_PORT = 8787;
export const MAX_FILE_BYTES = 100 * 1024 * 1024;

export class ConfigError extends Error {
  override name = 'ConfigError';
}

/** Load roshera-portal/.env into process.env when it exists (variables already set win). */
export function loadEnvFile(path: string = ENV_FILE): void {
  if (existsSync(path)) process.loadEnvFile(path);
}

function intFrom(env: NodeJS.ProcessEnv, key: string, fallback: number, min: number, max: number): number {
  const raw = env[key]?.trim();
  if (raw === undefined || raw === '') return fallback;
  if (!/^\d+$/.test(raw)) throw new ConfigError(`${key} must be a whole number, got "${raw}"`);
  const n = Number(raw);
  if (n < min || n > max) throw new ConfigError(`${key} must be between ${min} and ${max}, got ${n}`);
  return n;
}

function str(env: NodeJS.ProcessEnv, key: string): string | null {
  const v = env[key]?.trim();
  return v === undefined || v === '' ? null : v;
}

const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);

export function loadConfig(env: NodeJS.ProcessEnv = process.env): Config {
  const port = intFrom(env, 'PORT', DEFAULT_PORT, 1, 65535);
  const host = str(env, 'HOST') ?? '127.0.0.1';

  const dataDirRaw = str(env, 'DATA_DIR') ?? join(PORTAL_ROOT, 'data');
  const dataDir = isAbsolute(dataDirRaw) ? dataDirRaw : resolve(PORTAL_ROOT, dataDirRaw);
  const dbRaw = str(env, 'DATABASE_PATH') ?? join(dataDir, 'portal.sqlite');
  const databasePath = isAbsolute(dbRaw) ? dbRaw : resolve(PORTAL_ROOT, dbRaw);

  const urlRaw = str(env, 'PORTAL_URL') ?? `http://localhost:${port}`;
  let portalUrl: URL;
  try {
    portalUrl = new URL(urlRaw);
  } catch {
    throw new ConfigError(`PORTAL_URL is not a URL: "${urlRaw}"`);
  }
  if (portalUrl.protocol !== 'http:' && portalUrl.protocol !== 'https:') {
    throw new ConfigError('PORTAL_URL must start with http:// or https://');
  }
  if (portalUrl.pathname !== '/' || portalUrl.search !== '' || portalUrl.hash !== '') {
    throw new ConfigError('PORTAL_URL must be an origin only, such as http://localhost:8787');
  }

  // On this machine people type localhost and 127.0.0.1 interchangeably; both name the same
  // server, so both are accepted when PORTAL_URL is a loopback address.
  const allowedOrigins = new Set<string>([portalUrl.origin]);
  if (LOOPBACK.has(portalUrl.hostname)) {
    const portPart = portalUrl.port === '' ? '' : `:${portalUrl.port}`;
    for (const h of LOOPBACK) allowedOrigins.add(`${portalUrl.protocol}//${h}${portPart}`);
  }

  const maxFileMb = intFrom(env, 'MAX_FILE_MB', MAX_FILE_BYTES / (1024 * 1024), 1, 100);

  const smtpHost = str(env, 'SMTP_HOST');
  let smtp: SmtpConfig | null = null;
  if (smtpHost !== null) {
    const smtpPort = intFrom(env, 'SMTP_PORT', 587, 1, 65535);
    const user = str(env, 'SMTP_USER');
    const pass = str(env, 'SMTP_PASS');
    if ((user === null) !== (pass === null)) {
      throw new ConfigError('Set both SMTP_USER and SMTP_PASS, or neither');
    }
    smtp = { host: smtpHost, port: smtpPort, secure: smtpPort === 465, user, pass };
  }
  const mailFrom = str(env, 'MAIL_FROM') ?? 'Roshera Portal <portal@localhost>';

  return {
    port,
    host,
    dataDir,
    databasePath,
    filesDir: join(dataDir, 'files'),
    outboxDir: join(dataDir, 'outbox'),
    portalUrl,
    allowedOrigins,
    cookieSecure: portalUrl.protocol === 'https:',
    maxFileBytes: maxFileMb * 1024 * 1024,
    smtp,
    mailFrom,
    webDistDir: existsSync(join(WEB_DIST_DIR, 'index.html')) ? WEB_DIST_DIR : null,
  };
}
