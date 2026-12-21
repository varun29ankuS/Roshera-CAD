import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { migrate } from 'drizzle-orm/better-sqlite3/migrator';
import { describe, expect, it } from 'vitest';
import { openDatabase, runMigrations } from '../src/db/client.js';
import { MIGRATIONS_DIR } from '../src/paths.js';

// Every migration must carry existing data forward. Start a database at the first migration,
// fill it, then apply the rest and read the data back.

describe('migrations', () => {
  it('0001 (optional quote expiry) keeps existing quotes', () => {
    const dir = mkdtempSync(join(tmpdir(), 'portal-mig-'));
    const first = join(dir, 'first');
    cpSync(MIGRATIONS_DIR, first, { recursive: true });
    const journalPath = join(first, 'meta', '_journal.json');
    const journal = JSON.parse(readFileSync(journalPath, 'utf8')) as { entries: unknown[] };
    journal.entries = journal.entries.slice(0, 1);
    writeFileSync(journalPath, JSON.stringify(journal));

    const database = openDatabase(join(dir, 'portal.sqlite'));
    try {
      migrate(database.db, { migrationsFolder: first });
      const s = database.sqlite;
      s.prepare("insert into users values ('u1','c@x.test','h',1,1)").run();
      s.prepare("insert into users values ('u2','v@x.test','h',1,1)").run();
      s.prepare("insert into profiles values ('u1','client','approved','C','C Ltd','123456',1,1)").run();
      s.prepare("insert into profiles values ('u2','vendor','approved','V','V Ltd','123456',1,1)").run();
      s.prepare("insert into jobs values ('j1','u1','Part','Steel',1,null,'','open',null,1,1)").run();
      s.prepare("insert into job_vendors values ('j1','u2','quoted',1,1)").run();
      s.prepare("insert into quotes values ('q1','j1','u2',12345,'INR',7,'2027-01-31','note','submitted',1,1)").run();

      runMigrations(database.db);
      const row = s.prepare('select * from quotes').get() as Record<string, unknown>;
      expect(row).toMatchObject({ id: 'q1', price_minor: 12345, valid_until: '2027-01-31', status: 'submitted' });
      s.prepare("insert into quotes values ('q2','j1','u2',100,'INR',7,null,'','submitted',2,2)").run();
      expect((s.prepare("select valid_until from quotes where id='q2'").get() as { valid_until: unknown }).valid_until).toBeNull();
      expect(s.prepare('pragma foreign_key_check').all()).toEqual([]);
    } finally {
      database.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it('0002 (invitations, job creator) keeps every job and marks it created by its client', () => {
    const dir = mkdtempSync(join(tmpdir(), 'portal-mig-'));
    const first = join(dir, 'first');
    cpSync(MIGRATIONS_DIR, first, { recursive: true });
    const journalPath = join(first, 'meta', '_journal.json');
    const journal = JSON.parse(readFileSync(journalPath, 'utf8')) as { entries: unknown[] };
    journal.entries = journal.entries.slice(0, 2);
    writeFileSync(journalPath, JSON.stringify(journal));

    const database = openDatabase(join(dir, 'portal.sqlite'));
    try {
      migrate(database.db, { migrationsFolder: first });
      const s = database.sqlite;
      s.prepare("insert into users values ('u1','c@x.test','h',1,1)").run();
      s.prepare("insert into profiles values ('u1','client','approved','C','C Ltd','123456',1,1)").run();
      s.prepare("insert into jobs values ('j1','u1','Part','Steel',1,null,'','open',null,1,1)").run();
      s.prepare("insert into jobs values ('j2','u1','Part 2','Brass',3,'2027-01-31','n','draft',null,2,2)").run();
      s.prepare("insert into tokens values ('hash1','u1','verify_email',1,99,null)").run();

      runMigrations(database.db);
      expect(s.prepare('select id, client_id, created_by, title, quantity from jobs order by id').all()).toEqual([
        { id: 'j1', client_id: 'u1', created_by: 'u1', title: 'Part', quantity: 1 },
        { id: 'j2', client_id: 'u1', created_by: 'u1', title: 'Part 2', quantity: 3 },
      ]);
      expect(s.prepare("select invited_by, status from profiles where id='u1'").get()).toEqual({ invited_by: null, status: 'approved' });
      expect(s.prepare('select count(*) as n from tokens').get()).toEqual({ n: 1 });
      expect(s.prepare('pragma foreign_key_check').all()).toEqual([]);
    } finally {
      database.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
