import { index, integer, primaryKey, sqliteTable, text } from 'drizzle-orm/sqlite-core';

// Times are Unix milliseconds (UTC). Calendar dates (needed by, valid until) are YYYY-MM-DD text.
// Ids are random UUIDs. Lists (vendor processes and materials) are JSON text: SQLite has no
// array type; on Postgres these become text[] with the same Drizzle field names.

export const ROLES = ['client', 'vendor', 'admin'] as const;
export type Role = (typeof ROLES)[number];

export const ACCOUNT_STATUSES = ['pending', 'approved', 'suspended'] as const;
export type AccountStatus = (typeof ACCOUNT_STATUSES)[number];

export const PROCESSES = [
  'cnc_milling',
  'cnc_turning',
  'sheet_metal',
  '3d_printing',
  'casting',
  'injection_moulding',
  'fabrication',
  'other',
] as const;
export type Process = (typeof PROCESSES)[number];

export const JOB_STATUSES = [
  'draft',
  'open',
  'awarded',
  'in_production',
  'delivered',
  'closed',
  'cancelled',
] as const;
export type JobStatus = (typeof JOB_STATUSES)[number];

export const FILE_KINDS = ['model', 'drawing', 'image'] as const;
export type FileKind = (typeof FILE_KINDS)[number];

export const JOB_VENDOR_STATUSES = ['invited', 'viewed', 'quoted', 'declined', 'awarded', 'not_selected'] as const;
export type JobVendorStatus = (typeof JOB_VENDOR_STATUSES)[number];

export const QUOTE_STATUSES = ['submitted', 'withdrawn', 'accepted', 'rejected'] as const;
export type QuoteStatus = (typeof QUOTE_STATUSES)[number];

export const TOKEN_PURPOSES = ['verify_email', 'reset_password', 'invite'] as const;
export type TokenPurpose = (typeof TOKEN_PURPOSES)[number];

export const users = sqliteTable('users', {
  id: text('id').primaryKey(),
  /** Stored lower-cased and trimmed. */
  email: text('email').notNull().unique(),
  /** Empty for a person who was invited and has not set a password yet: nobody can sign in as them. */
  passwordHash: text('password_hash').notNull(),
  emailVerifiedAt: integer('email_verified_at'),
  createdAt: integer('created_at').notNull(),
});

export const profiles = sqliteTable(
  'profiles',
  {
    id: text('id')
      .primaryKey()
      .references(() => users.id, { onDelete: 'cascade' }),
    role: text('role', { enum: ROLES }).notNull(),
    status: text('status', { enum: ACCOUNT_STATUSES }).notNull(),
    fullName: text('full_name').notNull(),
    company: text('company').notNull(),
    phone: text('phone').notNull(),
    /** The admin who added this person (they joined from an invitation), or null for a self sign-up. */
    invitedBy: text('invited_by'),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [index('profiles_role_status').on(t.role, t.status)],
);

export const vendors = sqliteTable(
  'vendors',
  {
    profileId: text('profile_id')
      .primaryKey()
      .references(() => profiles.id, { onDelete: 'cascade' }),
    processes: text('processes', { mode: 'json' }).$type<Process[]>().notNull(),
    materials: text('materials', { mode: 'json' }).$type<string[]>().notNull(),
    city: text('city').notNull(),
    capabilityNote: text('capability_note').notNull(),
  },
  (t) => [index('vendors_city').on(t.city)],
);

export const sessions = sqliteTable(
  'sessions',
  {
    /** SHA-256 of the cookie token; the token itself is never stored. */
    id: text('id').primaryKey(),
    userId: text('user_id')
      .notNull()
      .references(() => users.id, { onDelete: 'cascade' }),
    createdAt: integer('created_at').notNull(),
    expiresAt: integer('expires_at').notNull(),
  },
  (t) => [index('sessions_user').on(t.userId)],
);

export const tokens = sqliteTable(
  'tokens',
  {
    /** SHA-256 of the emailed token. */
    hash: text('hash').primaryKey(),
    userId: text('user_id')
      .notNull()
      .references(() => users.id, { onDelete: 'cascade' }),
    purpose: text('purpose', { enum: TOKEN_PURPOSES }).notNull(),
    createdAt: integer('created_at').notNull(),
    expiresAt: integer('expires_at').notNull(),
    usedAt: integer('used_at'),
  },
  (t) => [index('tokens_user_purpose').on(t.userId, t.purpose)],
);

export const jobs = sqliteTable(
  'jobs',
  {
    id: text('id').primaryKey(),
    clientId: text('client_id')
      .notNull()
      .references(() => profiles.id),
    title: text('title').notNull(),
    material: text('material').notNull(),
    quantity: integer('quantity').notNull(),
    neededBy: text('needed_by'),
    notes: text('notes').notNull(),
    status: text('status', { enum: JOB_STATUSES }).notNull(),
    awardedVendorId: text('awarded_vendor_id').references(() => profiles.id),
    /**
     * Who created the job: the client, or the admin who posted it in the client's name. Null only
     * for rows from before this column, which migration 0002 fills with the client.
     */
    createdBy: text('created_by'),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [index('jobs_client').on(t.clientId), index('jobs_status').on(t.status)],
);

export const jobFiles = sqliteTable(
  'job_files',
  {
    id: text('id').primaryKey(),
    jobId: text('job_id')
      .notNull()
      .references(() => jobs.id, { onDelete: 'cascade' }),
    /** Random name of the file under DATA_DIR/files; never derived from the uploaded name. */
    storageName: text('storage_name').notNull().unique(),
    fileName: text('file_name').notNull(),
    sizeBytes: integer('size_bytes').notNull(),
    kind: text('kind', { enum: FILE_KINDS }).notNull(),
    uploadedBy: text('uploaded_by')
      .notNull()
      .references(() => profiles.id),
    createdAt: integer('created_at').notNull(),
  },
  (t) => [index('job_files_job').on(t.jobId)],
);

export const jobVendors = sqliteTable(
  'job_vendors',
  {
    jobId: text('job_id')
      .notNull()
      .references(() => jobs.id, { onDelete: 'cascade' }),
    vendorId: text('vendor_id')
      .notNull()
      .references(() => profiles.id),
    status: text('status', { enum: JOB_VENDOR_STATUSES }).notNull(),
    invitedAt: integer('invited_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [primaryKey({ columns: [t.jobId, t.vendorId] }), index('job_vendors_vendor').on(t.vendorId)],
);

export const quotes = sqliteTable(
  'quotes',
  {
    id: text('id').primaryKey(),
    jobId: text('job_id')
      .notNull()
      .references(() => jobs.id, { onDelete: 'cascade' }),
    vendorId: text('vendor_id')
      .notNull()
      .references(() => profiles.id),
    /** Price in minor units (paise, cents): exact, no floating point. */
    priceMinor: integer('price_minor').notNull(),
    currency: text('currency').notNull().default('INR'),
    leadTimeDays: integer('lead_time_days').notNull(),
    /** Last day the offer holds, or null when the shop set no expiry. */
    validUntil: text('valid_until'),
    notes: text('notes').notNull(),
    status: text('status', { enum: QUOTE_STATUSES }).notNull(),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [index('quotes_job_vendor').on(t.jobId, t.vendorId)],
);

export const messages = sqliteTable(
  'messages',
  {
    id: text('id').primaryKey(),
    jobId: text('job_id')
      .notNull()
      .references(() => jobs.id, { onDelete: 'cascade' }),
    /** The thread: one per (job, vendor). */
    vendorId: text('vendor_id')
      .notNull()
      .references(() => profiles.id),
    senderId: text('sender_id')
      .notNull()
      .references(() => profiles.id),
    body: text('body').notNull(),
    attachmentStorageName: text('attachment_storage_name').unique(),
    attachmentFileName: text('attachment_file_name'),
    attachmentSizeBytes: integer('attachment_size_bytes'),
    createdAt: integer('created_at').notNull(),
    /** When the other party of the thread read it. */
    readAt: integer('read_at'),
  },
  (t) => [index('messages_thread').on(t.jobId, t.vendorId, t.createdAt)],
);

/** Mails sent about a thread, so a busy thread mails each party at most once per 10 minutes. */
export const emailLog = sqliteTable(
  'email_log',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    jobId: text('job_id')
      .notNull()
      .references(() => jobs.id, { onDelete: 'cascade' }),
    vendorId: text('vendor_id').notNull(),
    recipientId: text('recipient_id').notNull(),
    sentAt: integer('sent_at').notNull(),
  },
  (t) => [index('email_log_thread').on(t.jobId, t.vendorId, t.recipientId, t.sentAt)],
);

export const schema = { users, profiles, vendors, sessions, tokens, jobs, jobFiles, jobVendors, quotes, messages, emailLog };

export type UserRow = typeof users.$inferSelect;
export type ProfileRow = typeof profiles.$inferSelect;
export type VendorRow = typeof vendors.$inferSelect;
export type JobRow = typeof jobs.$inferSelect;
export type JobFileRow = typeof jobFiles.$inferSelect;
export type JobVendorRow = typeof jobVendors.$inferSelect;
export type QuoteRow = typeof quotes.$inferSelect;
export type MessageRow = typeof messages.$inferSelect;

