# Roshera parts portal

Clients who need parts made and machine shops who make them deal directly here: a client starts a
job with STEP files or drawings, sends it to shops chosen from an approved directory, compares
their quotes side by side, messages each shop, and awards the job. A Roshera admin approves every
account before it can see anything.

It is one Node.js process with a SQLite database and a folder of uploaded files. It runs on any
machine: a laptop today, a server later.

- `server/`: the API and the web server (TypeScript, Hono, SQLite through Drizzle).
- `web/`: the browser app (React). After `npm run build`, the server serves it too.

## Run it on this machine

You need **Node.js 20.12 or newer** (22 LTS recommended): <https://nodejs.org>. Check with
`node --version`.

Open a terminal in this `roshera-portal` folder and run:

```sh
npm install          # once; downloads the libraries (about 300 MB in node_modules)
npm run build        # builds the web app and the server
npm run migrate      # creates the database in ./data (safe to run again)
npm run create-admin # asks for your email, name and a password (typed twice, hidden)
npm start            # starts the portal
```

On Windows, run `create-admin` in PowerShell or Windows Terminal: it hides the password as you type,
which needs a real console (Git Bash's window is not one).

Open <http://localhost:8787> and sign in with the admin account you just made. Stop the portal
with `Ctrl+C`; start it again with `npm start`.

Settings are optional. To change any, copy `.env.example` to `.env` in this folder and edit it
(port, data folder, upload limit, email). `npm start` reads `.env` by itself.

### Email on a local machine

With no `SMTP_HOST` set, the portal does not send email; it writes every mail as an `.eml` file
into `data/outbox/` and logs a line for each. Open the file with any mail program (or a text
editor) to click the link inside. This is how you confirm a test sign-up or reset a password
locally. To send real email, set `SMTP_HOST`, `SMTP_PORT`, `SMTP_USER`, `SMTP_PASS` and `MAIL_FROM`
in `.env` (any SMTP provider works) and restart.

### Trying the whole flow alone

1. Sign up as a shop in one browser (choose "Make parts"), and as a client in a private window.
2. Open each confirmation mail from `data/outbox/` and click its link.
3. As admin, go to **Accounts**, approve both.
4. As the client: **New job**, add files, choose the shop, send.
5. As the shop: open the job, send a quote, write a message.
6. As the client: compare quotes, accept one.

## Who sees what

- A **client** sees only its own jobs.
- A **shop** sees only jobs sent to it, and on each job only its own quote and its own conversation
  with the client. It never sees which other shops were asked, their quotes or their messages.
- An **admin** sees every account and every job, and changes nothing inside a job.
- **Pending** and **suspended** accounts see only a waiting screen.
- Files are stored under `data/files/` with random names, outside the web folder, and are sent only
  to people allowed to see their job (attachments: only the two people in that conversation).

These rules live in one file, `server/src/authz.ts`, and every API route goes through it.

## Day-to-day

- **Back up** with `npm run backup -w server -- D:/portal-backups` (any folder). It is safe while
  the portal runs: it writes the database with SQLite's online backup and copies the uploaded files.
  A plain copy of the `data/` folder is only consistent while the portal is stopped.
- **Restore**: stop the portal; delete `data/portal.sqlite-wal` and `data/portal.sqlite-shm` if
  they exist (SQLite would otherwise replay them onto the restored database); put `portal.sqlite`
  and `files/` from the backup into `data/`; start it.
- **Update** after pulling new code: `npm install`, `npm run build`, `npm run migrate`, restart.
- **Logs** go to the terminal: sign-ups, approvals, mail sent or failed, server errors.

## Tests

```sh
npm test             # server (real HTTP against a temp database) and web
npm run typecheck
```

The server tests start the real app on a random port with a temporary database and data folder;
mail goes to a recorder. They cover every privacy rule above, sign-in and its limits, tokens,
sessions, the Origin check, upload limits and the award flow.

## Developing

- Change the database schema in `server/src/db/schema.ts`, then `npm run db:generate -w server` to
  write a new migration into `server/drizzle/`. Commit the migration with the change.
- The web app talks to the API on the same address, so build it (`npm run build`) and run the
  server to try a change.

## Hosting it later (short version)

The same process runs on a server: install Node, copy this folder, set `PORTAL_URL` to the public
`https://` address, keep `HOST=127.0.0.1`, and put a reverse proxy that handles HTTPS in front of
port 8787. With an `https://` `PORTAL_URL` the session cookie becomes `Secure` and HSTS is sent.
Keep the process running with a service manager, and back up `data/` daily. Two things to change
for a public server: set up SMTP, and note that the limits counted per client address (failed
sign-ins, and 10 sign-up / reset / confirmation mails an hour) see every visitor as the proxy's
single address, so they act portal-wide until the server is taught to read the proxy's
forwarded address. The per-email sign-in limit still applies.
