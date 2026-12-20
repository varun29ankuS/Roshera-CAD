import { mkdirSync } from 'node:fs';
import { serve } from '@hono/node-server';
import { createApp } from './app.js';
import { pruneExpiredSessions } from './auth/sessions.js';
import { ConfigError, loadConfig, loadEnvFile } from './config.js';
import { openDatabase, runMigrations } from './db/client.js';
import { createDeps } from './deps.js';
import { consoleLogger as log } from './lib/log.js';

function main(): void {
  loadEnvFile();
  const config = loadConfig();
  mkdirSync(config.filesDir, { recursive: true });
  const database = openDatabase(config.databasePath);
  runMigrations(database.db);
  const deps = createDeps({ config, db: database.db, log });
  const app = createApp(deps);

  pruneExpiredSessions(database.db, Date.now());
  const pruner = setInterval(() => pruneExpiredSessions(database.db, Date.now()), 60 * 60 * 1000);
  pruner.unref();

  const server = serve({ fetch: app.fetch, port: config.port, hostname: config.host }, (info) => {
    log.info('Roshera parts portal is running', {
      url: config.portalUrl.origin,
      listening: `${info.address}:${info.port}`,
      database: config.databasePath,
      files: config.filesDir,
      mail: deps.mailer.description,
      webApp: config.webDistDir ?? 'not built (run npm run build)',
    });
  });

  let stopping = false;
  const stop = (signal: string): void => {
    if (stopping) return;
    stopping = true;
    log.info('stopping', { signal });
    server.close();
    void deps.mailer.flush().finally(() => {
      database.close();
      process.exit(0);
    });
    setTimeout(() => process.exit(0), 10_000).unref();
  };
  process.on('SIGINT', () => stop('SIGINT'));
  process.on('SIGTERM', () => stop('SIGTERM'));
}

try {
  main();
} catch (err) {
  if (err instanceof ConfigError) {
    log.error(`configuration: ${err.message}`);
    process.exit(1);
  }
  throw err;
}
