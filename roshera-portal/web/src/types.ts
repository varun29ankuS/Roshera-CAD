// Shapes of the portal API's answers (server/src/services/*). The server decides what each person
// may see; these types describe what arrives.

export type Role = 'client' | 'vendor' | 'admin';
export type AccountStatus = 'pending' | 'approved' | 'suspended';
export type Process =
  | 'cnc_milling'
  | 'cnc_turning'
  | 'sheet_metal'
  | '3d_printing'
  | 'casting'
  | 'injection_moulding'
  | 'fabrication'
  | 'other';
export type JobStatus = 'draft' | 'open' | 'awarded' | 'in_production' | 'delivered' | 'closed' | 'cancelled';
export type JobVendorStatus = 'invited' | 'viewed' | 'quoted' | 'declined' | 'awarded' | 'not_selected';
export type QuoteStatus = 'submitted' | 'withdrawn' | 'accepted' | 'rejected';
export type FileKind = 'model' | 'drawing' | 'image';
export type JobAction =
  | 'edit'
  | 'upload'
  | 'delete_file'
  | 'send'
  | 'accept_quote'
  | 'cancel'
  | 'close'
  | 'quote'
  | 'decline'
  | 'withdraw_quote'
  | 'start_production'
  | 'mark_delivered'
  | 'message';

export interface VendorDetails {
  processes: Process[];
  materials: string[];
  city: string;
  capabilityNote: string;
}

export interface Account {
  id: string;
  email: string;
  emailVerified: boolean;
  role: Role;
  status: AccountStatus;
  fullName: string;
  company: string;
  phone: string;
  createdAt: string;
  /** Added by an admin rather than signed up. */
  invited: boolean;
  /** Has set a password; an invited person who has not is "invited, not joined yet". */
  joined: boolean;
  vendor: VendorDetails | null;
}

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
  invited: boolean;
  joined: boolean;
}

export interface DirectoryVendor {
  id: string;
  fullName: string;
  company: string;
  city: string;
  processes: Process[];
  materials: string[];
  capabilityNote: string;
}

export interface FileView {
  id: string;
  fileName: string;
  sizeBytes: number;
  kind: FileKind;
  createdAt: string;
}

export interface QuoteView {
  id: string;
  vendorId: string;
  price: string;
  currency: string;
  leadTimeDays: number;
  /** Null when the shop set no expiry. */
  validUntil: string | null;
  notes: string;
  status: QuoteStatus;
  createdAt: string;
}

export interface JobCore {
  id: string;
  title: string;
  material: string;
  quantity: number;
  neededBy: string | null;
  notes: string;
  status: JobStatus;
  createdAt: string;
  updatedAt: string;
}

export interface JobVendorView {
  id: string;
  fullName: string;
  company: string;
  city: string;
  status: JobVendorStatus;
  invitedAt: string;
  unread: number;
}

export interface OwnerJobView {
  access: 'client' | 'admin';
  job: JobCore & { awardedVendorId: string | null; postedByRoshera: boolean };
  client: { id: string; fullName: string; company: string };
  files: FileView[];
  vendors: JobVendorView[];
  quotes: QuoteView[];
  actions: JobAction[];
}

export interface VendorJobView {
  access: 'vendor';
  job: JobCore & { awardedToMe: boolean };
  client: { fullName: string; company: string };
  files: FileView[];
  myStatus: JobVendorStatus;
  quotes: QuoteView[];
  unread: number;
  actions: JobAction[];
}

export type JobView = OwnerJobView | VendorJobView;

export interface OwnerJobListItem {
  access: 'client' | 'admin';
  id: string;
  title: string;
  material: string;
  quantity: number;
  status: JobStatus;
  neededBy: string | null;
  /** When the job was created. */
  createdAt: string;
  updatedAt: string;
  /** The latest change this person can see on the job; the rail is ordered by it. */
  lastActivityAt: string;
  clientCompany: string;
  /** An admin posted it in the client's name. */
  postedByRoshera: boolean;
  vendorCount: number;
  quoteCount: number;
  unread: number;
}

export interface VendorJobListItem {
  access: 'vendor';
  id: string;
  title: string;
  material: string;
  quantity: number;
  status: JobStatus;
  neededBy: string | null;
  /** When the job was sent to this shop. */
  createdAt: string;
  updatedAt: string;
  /** The latest change this person can see on the job; the rail is ordered by it. */
  lastActivityAt: string;
  clientCompany: string;
  myStatus: JobVendorStatus;
  unread: number;
}

export type JobListItem = OwnerJobListItem | VendorJobListItem;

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

export type PortalEvent =
  | { kind: 'message'; jobId: string; vendorId: string }
  | { kind: 'quote'; jobId: string; vendorId: string }
  | { kind: 'job'; jobId: string }
  /** Our own account changed (approved, suspended). */
  | { kind: 'account' }
  /** The account list changed: admins only. */
  | { kind: 'accounts' };

/** Who an invitation link is for. */
export interface InviteInfo {
  email: string;
  fullName: string;
  company: string;
  role: Role;
}

export interface PeopleCount {
  joined: number;
  invited: number;
  waiting: number;
}

export type ActivityItem =
  | { kind: 'signup' | 'invited' | 'joined'; at: string; accountId: string; role: 'client' | 'vendor'; company: string }
  | { kind: 'job_posted'; at: string; jobId: string; title: string; clientCompany: string; byRoshera: boolean }
  | { kind: 'job_sent'; at: string; jobId: string; title: string; clientCompany: string; shops: number }
  | { kind: 'quote'; at: string; jobId: string; title: string; vendorId: string; vendorCompany: string }
  | { kind: 'award'; at: string; jobId: string; title: string; vendorId: string; vendorCompany: string };

/** The admin's home: the experiment's figures, from the server's rows. */
export interface AdminOverview {
  shops: PeopleCount;
  clients: PeopleCount;
  jobs: { total: number; byStatus: Record<JobStatus, number>; sent: number; awarded: number };
  /** One per shop per job; a revised quote is not counted again. */
  quotesLast7Days: number;
  medianHoursToFirstQuote: number | null;
  jobsWithAQuote: number;
  activity: ActivityItem[];
  signupLinks: { vendor: string; client: string };
}
