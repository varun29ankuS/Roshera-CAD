import { cpSync, existsSync, mkdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { loadConfig, loadEnvFile } from '../config.js';
import { openDatabase } from '../db/client.js';

// npm run backup -w server -- <folder>
// Copies a consistent snapshot of the database (SQLite's online backup, safe while the portal
// runs) and every uploaded file into <folder>/portal-backup-<time>.

loadEnvFile();
const target = process.argv[2];
if (target === undefined || target.trim() === '') {
  console.error('Usage: npm run backup -w server -- <folder to write the backup into>');
  process.exit(1);
}
const config = loadConfig();
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const dest = join(resolve(target), `portal-backup-${stamp}`);
mkdirSync(dest, { recursive: true });

const database = openDatabase(config.databasePath);
try {
  await database.sqlite.backup(join(dest, 'portal.sqlite'));
} finally {
  database.close();
}
if (existsSync(config.filesDir)) cpSync(config.filesDir, join(dest, 'files'), { recursive: true });
console.log(`Backup written to ${dest}`);
