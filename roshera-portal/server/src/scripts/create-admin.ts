import { stdin, stdout } from 'node:process';
import { createInterface } from 'node:readline/promises';
import { loadConfig, loadEnvFile } from '../config.js';
import { openDatabase, runMigrations } from '../db/client.js';
import { AppError } from '../lib/errors.js';
import { createAdmin } from '../services/accounts.js';
import { emailSchema, passwordSchema } from '../validation.js';

// npm run create-admin -w server
// Asks for an email, a name and a password (typed twice, not shown) and creates an approved admin.

async function askHidden(question: string): Promise<string> {
  stdout.write(question);
  stdin.setRawMode(true);
  stdin.resume();
  stdin.setEncoding('utf8');
  return new Promise((resolve, reject) => {
    let value = '';
    const onData = (chunk: string): void => {
      for (const ch of chunk) {
        if (ch === '\r' || ch === '\n') {
          stdin.setRawMode(false);
          stdin.pause();
          stdin.off('data', onData);
          stdout.write('\n');
          resolve(value);
          return;
        }
        if (ch === '\u0003') {
          stdin.setRawMode(false);
          stdout.write('\n');
          reject(new Error('Cancelled.'));
          return;
        }
        if (ch === '\u007f' || ch === '\b') value = value.slice(0, -1);
        else value += ch;
      }
    };
    stdin.on('data', onData);
  });
}

async function main(): Promise<void> {
  if (!stdin.isTTY) {
    throw new Error('Run this in a terminal (PowerShell or Windows Terminal on Windows): the password is typed, hidden, not piped.');
  }
  loadEnvFile();
  const config = loadConfig();
  const rl = createInterface({ input: stdin, output: stdout });
  const email = emailSchema.safeParse(await rl.question('Admin email: '));
  if (!email.success) throw new Error(email.error.issues[0]?.message ?? 'Not an email address.');
  const fullName = (await rl.question('Full name: ')).trim();
  if (fullName === '') throw new Error('A name is required.');
  rl.close();
  const password = await askHidden('Password (at least 10 characters): ');
  const checked = passwordSchema.safeParse(password);
  if (!checked.success) throw new Error(checked.error.issues[0]?.message ?? 'Password not accepted.');
  if ((await askHidden('Same password again: ')) !== password) throw new Error('The passwords do not match.');

  const database = openDatabase(config.databasePath);
  try {
    runMigrations(database.db);
    await createAdmin(database.db, { email: email.data, password, fullName }, Date.now());
  } finally {
    database.close();
  }
  console.log(`Admin ${email.data} created. Start the portal (npm start) and sign in at ${config.portalUrl.origin}.`);
}

main().catch((err: unknown) => {
  console.error(err instanceof AppError || err instanceof Error ? err.message : String(err));
  process.exit(1);
});
