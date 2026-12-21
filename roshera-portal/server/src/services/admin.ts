import { and, desc, eq, type SQL } from 'drizzle-orm';
import { destroyUserSessions } from '../auth/sessions.js';
import type { Actor, Deps } from '../context.js';
import { profiles, users, vendors, type AccountStatus, type Role } from '../db/schema.js';
import { AppError, conflict, notFound } from '../lib/errors.js';
import { mails } from '../mail/templates.js';
import { accountView, type AccountView } from './accounts.js';

export interface UserListItem {
  id: string;
  email: string;
  emailVerified: boolean;
  role: Role;
  status: AccountStatus;
  fullName: string;
  company: string;
  phone: string;
  city: string | null;
  createdAt: string;
  /** Added by an admin rather than signed up. */
  invited: boolean;
  /** Has set a password. An invited person who has not is "invited, not joined yet". */
  joined: boolean;
}

/** Every account, newest first, optionally filtered. Admin only (checked by the route). */
export function listUsers(deps: Deps, filter: { status?: AccountStatus; role?: Role }): UserListItem[] {
  const where: SQL[] = [];
  if (filter.status !== undefined) where.push(eq(profiles.status, filter.status));
  if (filter.role !== undefined) where.push(eq(profiles.role, filter.role));
  const rows = deps.db
    .select({ user: users, profile: profiles, city: vendors.city })
    .from(profiles)
    .innerJoin(users, eq(users.id, profiles.id))
    .leftJoin(vendors, eq(vendors.profileId, profiles.id))
    .where(where.length > 0 ? and(...where) : undefined)
    .orderBy(desc(profiles.createdAt))
    .all();
  return rows.map((r) => ({
    id: r.user.id,
    email: r.user.email,
    emailVerified: r.user.emailVerifiedAt !== null,
    role: r.profile.role,
    status: r.profile.status,
    fullName: r.profile.fullName,
    company: r.profile.company,
    phone: r.profile.phone,
    city: r.city,
    createdAt: new Date(r.profile.createdAt).toISOString(),
    invited: r.profile.invitedBy !== null,
    joined: r.user.passwordHash !== '',
  }));
}

export function getUser(deps: Deps, userId: string): AccountView {
  const view = accountView(deps, userId);
  if (view === null) throw notFound('Account not found.');
  return view;
}

/**
 * Approve a pending or suspended account. The email must be confirmed first, so an approved
 * account always belongs to someone who controls its mailbox.
 */
export function approveUser(deps: Deps, admin: Actor, userId: string): void {
  const view = getUser(deps, userId);
  if (view.role === 'admin') throw conflict('admin_account', 'Admin accounts are managed from the command line.');
  if (view.status === 'approved') throw conflict('already_approved', 'This account is already approved.');
  // An invited person who has not joined yet confirms their email when they set a password.
  if (!view.emailVerified && !(view.invited && !view.joined)) {
    throw conflict('email_unverified', 'This person has not confirmed their email address yet.');
  }
  deps.db.update(profiles).set({ status: 'approved', updatedAt: deps.now() }).where(eq(profiles.id, userId)).run();
  deps.log.info('account approved', { userId, by: admin.id });
  deps.mailer.send(mails.accountApproved(view.email, new URL('/', deps.config.portalUrl).toString()));
  deps.hub.publish([userId], { kind: 'account' });
  deps.hub.publishToAdmins({ kind: 'accounts' });
}

/** Suspend an account: it keeps its data but sees nothing, and every session is signed out. */
export function suspendUser(deps: Deps, admin: Actor, userId: string): void {
  if (userId === admin.id) throw conflict('self', 'You cannot suspend your own account.');
  const view = getUser(deps, userId);
  if (view.role === 'admin') throw conflict('admin_account', 'Admin accounts are managed from the command line.');
  if (view.status === 'suspended') throw conflict('already_suspended', 'This account is already suspended.');
  deps.db.transaction((tx) => {
    tx.update(profiles).set({ status: 'suspended', updatedAt: deps.now() }).where(eq(profiles.id, userId)).run();
    destroyUserSessions(tx, userId);
  });
  deps.log.info('account suspended', { userId, by: admin.id });
  deps.hub.publish([userId], { kind: 'account' });
  deps.hub.publishToAdmins({ kind: 'accounts' });
}

export function assertEditable(view: AccountView): void {
  if (view.role === 'admin') throw new AppError(409, 'admin_account', 'Admin accounts are managed from the command line.');
}
