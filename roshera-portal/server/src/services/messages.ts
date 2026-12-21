import { randomUUID } from 'node:crypto';
import { and, asc, eq, gte, isNull, lt, ne } from 'drizzle-orm';
import { threadParties, type ThreadAccess } from '../authz.js';
import type { Deps } from '../context.js';
import { emailLog, messages, profiles, users } from '../db/schema.js';
import { forbidden } from '../lib/errors.js';
import { mails } from '../mail/templates.js';
import { jobLink, jobParticipants } from './jobs.js';
import { removeStored, type StoredUpload } from './storage.js';

/** A busy thread mails each party at most once in this window while they have not read it. */
export const MESSAGE_MAIL_WINDOW_MS = 10 * 60 * 1000;

export interface MessageView {
  id: string;
  senderId: string;
  senderName: string;
  mine: boolean;
  body: string;
  attachment: { fileName: string; sizeBytes: number } | null;
  createdAt: string;
  readAt: string | null;
}

export function listThread(deps: Deps, access: ThreadAccess): MessageView[] {
  const rows = deps.db
    .select({ m: messages, senderName: profiles.fullName })
    .from(messages)
    .innerJoin(profiles, eq(profiles.id, messages.senderId))
    .where(and(eq(messages.jobId, access.job.job.id), eq(messages.vendorId, access.vendorId)))
    .orderBy(asc(messages.createdAt))
    .all();
  const me = access.job.actor.id;
  return rows.map(({ m, senderName }) => ({
    id: m.id,
    senderId: m.senderId,
    senderName,
    mine: m.senderId === me,
    body: m.body,
    attachment:
      m.attachmentStorageName === null || m.attachmentFileName === null
        ? null
        : { fileName: m.attachmentFileName, sizeBytes: m.attachmentSizeBytes ?? 0 },
    createdAt: new Date(m.createdAt).toISOString(),
    readAt: m.readAt === null ? null : new Date(m.readAt).toISOString(),
  }));
}

/** Mark everything the other party wrote in this thread as read by the caller. */
export function markThreadRead(deps: Deps, access: ThreadAccess): void {
  if (!access.canWrite) return; // admins look without changing anyone's unread state
  const changed = deps.db
    .update(messages)
    .set({ readAt: deps.now() })
    .where(
      and(
        eq(messages.jobId, access.job.job.id),
        eq(messages.vendorId, access.vendorId),
        ne(messages.senderId, access.job.actor.id),
        isNull(messages.readAt),
      ),
    )
    .run();
  if (changed.changes > 0) {
    deps.hub.publish(jobParticipants(deps.db, access.job.job), { kind: 'message', jobId: access.job.job.id, vendorId: access.vendorId });
  }
}

function insertMessage(
  deps: Deps,
  access: ThreadAccess,
  body: string,
  attachment: StoredUpload | null,
): { id: string; createdAt: number } {
  if (!access.canWrite) throw forbidden('Admins can read conversations but not write in them.');
  const id = randomUUID();
  const now = deps.now();
  deps.db
    .insert(messages)
    .values({
      id,
      jobId: access.job.job.id,
      vendorId: access.vendorId,
      senderId: access.job.actor.id,
      body,
      attachmentStorageName: attachment?.storageName ?? null,
      attachmentFileName: attachment?.fileName ?? null,
      attachmentSizeBytes: attachment?.sizeBytes ?? null,
      createdAt: now,
      readAt: null,
    })
    .run();
  notifyRecipient(deps, access, now);
  deps.hub.publish(jobParticipants(deps.db, access.job.job), { kind: 'message', jobId: access.job.job.id, vendorId: access.vendorId });
  return { id, createdAt: now };
}

export function postMessage(deps: Deps, access: ThreadAccess, body: string): { id: string } {
  return { id: insertMessage(deps, access, body, null).id };
}

export async function postAttachment(deps: Deps, access: ThreadAccess, upload: StoredUpload): Promise<{ id: string }> {
  try {
    return { id: insertMessage(deps, access, '', upload).id };
  } catch (err) {
    await removeStored(deps.config, upload.storageName);
    throw err;
  }
}

/**
 * Mail the other party about a new message, unless they were mailed about this thread in the
 * last 10 minutes and still have unread messages from before this one (they already know).
 */
function notifyRecipient(deps: Deps, access: ThreadAccess, sentAt: number): void {
  const { clientId, vendorId } = threadParties(access.job.job, access.vendorId);
  const recipientId = access.job.actor.id === clientId ? vendorId : clientId;
  const jobId = access.job.job.id;

  const recentMail = deps.db
    .select({ id: emailLog.id })
    .from(emailLog)
    .where(
      and(
        eq(emailLog.jobId, jobId),
        eq(emailLog.vendorId, access.vendorId),
        eq(emailLog.recipientId, recipientId),
        gte(emailLog.sentAt, sentAt - MESSAGE_MAIL_WINDOW_MS),
      ),
    )
    .get();
  if (recentMail !== undefined) {
    const olderUnread = deps.db
      .select({ id: messages.id })
      .from(messages)
      .where(
        and(
          eq(messages.jobId, jobId),
          eq(messages.vendorId, access.vendorId),
          ne(messages.senderId, recipientId),
          isNull(messages.readAt),
          lt(messages.createdAt, sentAt),
        ),
      )
      .get();
    if (olderUnread !== undefined) return;
  }

  const recipient = deps.db
    .select({ email: users.email, status: profiles.status })
    .from(users)
    .innerJoin(profiles, eq(profiles.id, users.id))
    .where(eq(users.id, recipientId))
    .get();
  if (recipient === undefined || recipient.status !== 'approved') return;
  deps.db.insert(emailLog).values({ jobId, vendorId: access.vendorId, recipientId, sentAt }).run();
  // The client has one conversation per shop, so the client's link opens this one; a shop has one.
  const link = recipientId === clientId ? jobLink(deps, jobId, access.vendorId) : jobLink(deps, jobId);
  deps.mailer.send(mails.newMessage(recipient.email, access.job.job.title, link));
}
