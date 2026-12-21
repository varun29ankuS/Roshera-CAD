import { Hono } from 'hono';
import {
  approvedActor,
  attachmentAccess,
  jobFileAccess,
  requireApproved,
  requireClientJob,
  requireDirectoryAccess,
  requireJobAccess,
  requirePosterJob,
  requireRole,
  requireThreadAccess,
  requireVendorJob,
} from '../authz.js';
import type { AppEnv, Deps } from '../context.js';
import { PROCESSES, type Process } from '../db/schema.js';
import { badRequest, forbidden, notFound } from '../lib/errors.js';
import {
  addJobFile,
  changeStatus,
  createJob,
  deleteJobFile,
  jobView,
  listDirectory,
  listJobs,
  sendJob,
  updateJob,
} from '../services/jobs.js';
import { listThread, markThreadRead, postAttachment, postMessage } from '../services/messages.js';
import { acceptQuote, declineJob, submitQuote, withdrawQuote } from '../services/quotes.js';
import { downloadResponse, receiveUpload } from '../services/storage.js';
import {
  jobInputSchema,
  jobStatusSchema,
  messageSchema,
  parseBody,
  quoteInputSchema,
  sendJobSchema,
} from '../validation.js';
import { jsonBody } from './auth.js';

export function jobRoutes(deps: Deps): Hono<AppEnv> {
  const r = new Hono<AppEnv>();
  const { db } = deps;

  r.use('/vendors', requireApproved);
  r.use('/jobs', requireApproved);
  r.use('/jobs/*', requireApproved);
  r.use('/files/*', requireApproved);
  r.use('/messages/*', requireApproved);

  // ── Directory ──
  r.get('/vendors', (c) => {
    const actor = approvedActor(c);
    requireDirectoryAccess(actor);
    const process = c.req.query('process');
    if (process !== undefined && process !== '' && !(PROCESSES as readonly string[]).includes(process)) {
      throw badRequest('invalid_input', 'Unknown process.');
    }
    const city = c.req.query('city');
    return c.json(
      listDirectory(deps, {
        ...(process !== undefined && process !== '' ? { process: process as Process } : {}),
        ...(city !== undefined ? { city } : {}),
      }),
    );
  });

  // ── Jobs ──
  r.get('/jobs', (c) => c.json(listJobs(deps, approvedActor(c))));

  r.post('/jobs', async (c) => {
    const actor = approvedActor(c);
    requireRole(actor, 'client');
    const input = parseBody(jobInputSchema, await jsonBody(c));
    return c.json(createJob(deps, actor, input), 201);
  });

  r.get('/jobs/:id', (c) => {
    const access = requireJobAccess(db, approvedActor(c), c.req.param('id'));
    return c.json(jobView(deps, access));
  });

  r.patch('/jobs/:id', async (c) => {
    const access = requirePosterJob(db, approvedActor(c), c.req.param('id'));
    updateJob(deps, access, parseBody(jobInputSchema, await jsonBody(c)));
    return c.json(jobView(deps, requireJobAccess(db, access.actor, access.job.id)));
  });

  r.post('/jobs/:id/send', async (c) => {
    const access = requirePosterJob(db, approvedActor(c), c.req.param('id'));
    const { vendorIds } = parseBody(sendJobSchema, await jsonBody(c));
    return c.json(sendJob(deps, access, vendorIds));
  });

  r.post('/jobs/:id/status', async (c) => {
    const access = requireJobAccess(db, approvedActor(c), c.req.param('id'));
    const { status } = parseBody(jobStatusSchema, await jsonBody(c));
    changeStatus(deps, access, status);
    return c.json({ ok: true });
  });

  // ── Job files ──
  r.put('/jobs/:id/files', async (c) => {
    const access = requirePosterJob(db, approvedActor(c), c.req.param('id'));
    const upload = await receiveUpload(deps.config, c.req.query('name'), c.req.header('content-length'), c.req.raw.body);
    return c.json(await addJobFile(deps, access, upload), 201);
  });

  r.delete('/jobs/:id/files/:fileId', async (c) => {
    const access = requirePosterJob(db, approvedActor(c), c.req.param('id'));
    await deleteJobFile(deps, access, c.req.param('fileId'));
    return c.json({ ok: true });
  });

  r.get('/files/:fileId', async (c) => {
    const found = jobFileAccess(db, approvedActor(c), c.req.param('fileId'));
    if (found === null) throw notFound('File not found.');
    return downloadResponse(deps.config, found.file.storageName, found.file.fileName);
  });

  // ── Quotes ──
  r.post('/jobs/:id/quotes', async (c) => {
    const access = requireVendorJob(db, approvedActor(c), c.req.param('id'));
    const input = parseBody(quoteInputSchema, await jsonBody(c));
    return c.json(submitQuote(deps, access, input), 201);
  });

  r.post('/jobs/:id/quotes/:quoteId/withdraw', (c) => {
    const access = requireVendorJob(db, approvedActor(c), c.req.param('id'));
    withdrawQuote(deps, access, c.req.param('quoteId'));
    return c.json({ ok: true });
  });

  r.post('/jobs/:id/quotes/:quoteId/accept', (c) => {
    const access = requireClientJob(db, approvedActor(c), c.req.param('id'));
    acceptQuote(deps, access, c.req.param('quoteId'));
    return c.json({ ok: true });
  });

  r.post('/jobs/:id/decline', (c) => {
    const access = requireVendorJob(db, approvedActor(c), c.req.param('id'));
    declineJob(deps, access);
    return c.json({ ok: true });
  });

  // ── Threads ──
  r.get('/jobs/:id/threads/:vendorId/messages', (c) => {
    const access = requireThreadAccess(db, approvedActor(c), c.req.param('id'), c.req.param('vendorId'));
    return c.json(listThread(deps, access));
  });

  r.post('/jobs/:id/threads/:vendorId/messages', async (c) => {
    const access = requireThreadAccess(db, approvedActor(c), c.req.param('id'), c.req.param('vendorId'));
    if (!access.canWrite) throw forbidden('Admins can read conversations but not write in them.');
    const { body } = parseBody(messageSchema, await jsonBody(c));
    return c.json(postMessage(deps, access, body), 201);
  });

  r.post('/jobs/:id/threads/:vendorId/attachments', async (c) => {
    const access = requireThreadAccess(db, approvedActor(c), c.req.param('id'), c.req.param('vendorId'));
    if (!access.canWrite) throw forbidden('Admins can read conversations but not write in them.');
    const upload = await receiveUpload(deps.config, c.req.query('name'), c.req.header('content-length'), c.req.raw.body);
    return c.json(await postAttachment(deps, access, upload), 201);
  });

  r.post('/jobs/:id/threads/:vendorId/read', (c) => {
    const access = requireThreadAccess(db, approvedActor(c), c.req.param('id'), c.req.param('vendorId'));
    markThreadRead(deps, access);
    return c.json({ ok: true });
  });

  r.get('/messages/:messageId/attachment', async (c) => {
    const message = attachmentAccess(db, approvedActor(c), c.req.param('messageId'));
    if (message === null || message.attachmentStorageName === null || message.attachmentFileName === null) {
      throw notFound('File not found.');
    }
    return downloadResponse(deps.config, message.attachmentStorageName, message.attachmentFileName);
  });

  return r;
}
