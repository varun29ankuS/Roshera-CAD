// Form checks run in the browser before anything is sent. They follow the server's rules
// (server/src/validation.ts) so people see problems next to the field; the server checks again.

import type { Process } from '../types';

export type Errors = Record<string, string>;

export const PASSWORD_MIN = 10;
export const PASSWORD_MAX = 200;
export const MAX_FILE_MB = 100;
export const ALLOWED_EXTENSIONS = ['step', 'stp', 'iges', 'igs', 'stl', 'pdf', 'dxf', 'dwg', 'png', 'jpg', 'jpeg'];
export const CURRENCIES = ['INR', 'USD', 'EUR', 'GBP', 'AED', 'SGD'] as const;

export const PROCESS_LABELS: Record<Process, string> = {
  cnc_milling: 'CNC milling',
  cnc_turning: 'CNC turning',
  sheet_metal: 'Sheet metal',
  '3d_printing': '3D printing',
  casting: 'Casting',
  injection_moulding: 'Injection moulding',
  fabrication: 'Fabrication',
  other: 'Other',
};
export const PROCESSES = Object.keys(PROCESS_LABELS) as Process[];

const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const PHONE = /^\+?[0-9 ()-]{6,30}$/;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const CONTROL = /[\u0000-\u001f\u007f]/;

function line(errors: Errors, key: string, value: string, max: number, label = 'This'): void {
  const v = value.trim();
  if (v === '') errors[key] = `${label} is required.`;
  else if (v.length > max) errors[key] = `At most ${max} characters.`;
  else if (CONTROL.test(v)) errors[key] = 'Use a single line of plain text.';
}

export function isRealDate(s: string): boolean {
  if (!DATE.test(s)) return false;
  const d = new Date(`${s}T00:00:00Z`);
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === s;
}

export function todayUtc(now: Date = new Date()): string {
  return now.toISOString().slice(0, 10);
}

export function validateEmail(email: string): string | null {
  const e = email.trim();
  if (e === '') return 'Email is required.';
  if (e.length > 254 || !EMAIL.test(e)) return 'Enter an email address like name@company.com.';
  return null;
}

export function validatePassword(password: string): string | null {
  if (password.length < PASSWORD_MIN) return `At least ${PASSWORD_MIN} characters.`;
  if (password.length > PASSWORD_MAX) return `At most ${PASSWORD_MAX} characters.`;
  return null;
}

/** "Steel, aluminium 6061 ,  , brass" -> ["Steel", "aluminium 6061", "brass"] */
export function splitList(text: string): string[] {
  return [...new Set(text.split(/[,\n]/).map((s) => s.trim()).filter((s) => s !== ''))];
}

export interface VendorForm {
  processes: Process[];
  materials: string;
  city: string;
  capabilityNote: string;
}

export function validateVendor(v: VendorForm, errors: Errors = {}): Errors {
  if (v.processes.length === 0) errors.processes = 'Choose at least one process.';
  const materials = splitList(v.materials);
  if (materials.length > 30) errors.materials = 'At most 30 materials.';
  else if (materials.some((m) => m.length > 60)) errors.materials = 'Each material at most 60 characters.';
  line(errors, 'city', v.city, 80, 'City');
  if (v.capabilityNote.length > 1000) errors.capabilityNote = 'At most 1000 characters.';
  return errors;
}

export interface ProfileForm {
  fullName: string;
  company: string;
  phone: string;
}

export function validateProfile(p: ProfileForm, errors: Errors = {}): Errors {
  line(errors, 'fullName', p.fullName, 120, 'Your name');
  line(errors, 'company', p.company, 120, 'Company');
  const phone = p.phone.trim();
  if (phone === '') errors.phone = 'Phone is required.';
  else if (!PHONE.test(phone) || (phone.match(/[0-9]/g) ?? []).length < 6) {
    errors.phone = 'Enter a phone number: digits, spaces, + ( ) - only.';
  }
  return errors;
}

export interface SignupForm extends ProfileForm {
  email: string;
  password: string;
  confirm: string;
  role: 'client' | 'vendor' | '';
  vendor: VendorForm;
}

export function validateSignup(f: SignupForm): Errors {
  const errors: Errors = {};
  const email = validateEmail(f.email);
  if (email !== null) errors.email = email;
  const pw = validatePassword(f.password);
  if (pw !== null) errors.password = pw;
  else if (f.confirm !== f.password) errors.confirm = 'The passwords do not match.';
  validateProfile(f, errors);
  if (f.role === '') errors.role = 'Choose one.';
  if (f.role === 'vendor') validateVendor(f.vendor, errors);
  return errors;
}

/** The admin adds a client or a shop: what sign-up asks, without a password. */
export interface InviteForm extends ProfileForm {
  email: string;
  vendor: VendorForm;
}

export function validateInvite(f: InviteForm, as: 'vendor' | 'client'): Errors {
  const errors = validateProfile(f);
  const email = validateEmail(f.email);
  if (email !== null) errors.email = email;
  if (as === 'vendor') validateVendor(f.vendor, errors);
  return errors;
}

export interface JobForm {
  title: string;
  material: string;
  quantity: string;
  neededBy: string;
  notes: string;
}

export function validateJob(f: JobForm, today: string): Errors {
  const errors: Errors = {};
  line(errors, 'title', f.title, 160, 'A title');
  line(errors, 'material', f.material, 120, 'Material');
  const q = f.quantity.trim();
  if (!/^\d+$/.test(q)) errors.quantity = 'Enter a whole number.';
  else if (Number(q) < 1) errors.quantity = 'At least 1.';
  else if (Number(q) > 1_000_000) errors.quantity = 'At most 1,000,000.';
  if (f.neededBy !== '') {
    if (!isRealDate(f.neededBy)) errors.neededBy = 'Use a real date.';
    else if (f.neededBy < today) errors.neededBy = 'This date has passed.';
  }
  if (f.notes.length > 5000) errors.notes = 'At most 5000 characters.';
  return errors;
}

export interface QuoteForm {
  price: string;
  currency: string;
  leadTimeDays: string;
  validUntil: string;
  notes: string;
}

export function validateQuote(f: QuoteForm, today: string): Errors {
  const errors: Errors = {};
  const price = f.price.trim().replace(/,/g, '');
  if (!/^\d{1,10}(\.\d{1,2})?$/.test(price)) errors.price = 'Enter an amount like 12500 or 12500.50.';
  else if (!/[1-9]/.test(price)) errors.price = 'Must be more than zero.';
  if (!(CURRENCIES as readonly string[]).includes(f.currency)) errors.currency = 'Choose a currency.';
  const days = f.leadTimeDays.trim();
  if (!/^\d+$/.test(days)) errors.leadTimeDays = 'Enter a whole number of days.';
  else if (Number(days) < 1 || Number(days) > 3650) errors.leadTimeDays = 'Between 1 and 3650 days.';
  // Optional: empty means the quote does not expire.
  if (f.validUntil !== '') {
    if (!isRealDate(f.validUntil)) errors.validUntil = 'Choose a date, or leave it empty.';
    else if (f.validUntil < today) errors.validUntil = 'Must be today or later.';
  }
  if (f.notes.length > 4000) errors.notes = 'At most 4000 characters.';
  return errors;
}

/** Why a file cannot be uploaded, or null when it can. */
export function fileProblem(name: string, sizeBytes: number, maxMb = MAX_FILE_MB): string | null {
  const dot = name.lastIndexOf('.');
  const ext = dot > 0 ? name.slice(dot + 1).toLowerCase() : '';
  if (!ALLOWED_EXTENSIONS.includes(ext)) {
    return `${name}: this file type is not accepted (use ${ALLOWED_EXTENSIONS.map((e) => `.${e}`).join(' ')}).`;
  }
  if (sizeBytes === 0) return `${name}: the file is empty.`;
  if (sizeBytes > maxMb * 1024 * 1024) return `${name}: larger than ${maxMb} MB.`;
  return null;
}

export function hasErrors(errors: Errors): boolean {
  return Object.keys(errors).length > 0;
}
