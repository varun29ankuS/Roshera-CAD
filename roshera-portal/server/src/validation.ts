import { z } from 'zod';
import { PASSWORD_MAX, PASSWORD_MIN } from './auth/password.js';
import { PROCESSES } from './db/schema.js';
import { AppError } from './lib/errors.js';

// Input rules for every JSON body. The web app checks the same limits in its forms first.

const CONTROL = /[\u0000-\u001f\u007f]/;
const CONTROL_EXCEPT_NEWLINE_TAB = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/;

const oneLine = (max: number) =>
  z
    .string()
    .trim()
    .min(1, 'Required.')
    .max(max, `At most ${max} characters.`)
    .refine((s) => !CONTROL.test(s), 'Use a single line of plain text.');

const longText = (max: number) =>
  z
    .string()
    .max(max, `At most ${max} characters.`)
    .transform((s) => s.replace(/\r\n/g, '\n').trim())
    .refine((s) => !CONTROL_EXCEPT_NEWLINE_TAB.test(s), 'Contains control characters.');

export const emailSchema = z
  .string()
  .trim()
  .toLowerCase()
  .max(254, 'At most 254 characters.')
  .regex(/^[^\s@]+@[^\s@]+\.[^\s@]+$/, 'Enter an email address like name@company.com.');

export const passwordSchema = z
  .string()
  .min(PASSWORD_MIN, `At least ${PASSWORD_MIN} characters.`)
  .max(PASSWORD_MAX, `At most ${PASSWORD_MAX} characters.`);

const phoneSchema = z
  .string()
  .trim()
  .regex(/^\+?[0-9 ()-]{6,30}$/, 'Enter a phone number: digits, spaces, + ( ) - only.')
  .refine((s) => (s.match(/[0-9]/g) ?? []).length >= 6, 'Enter at least 6 digits.');

export function isRealDate(s: string): boolean {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(s)) return false;
  const d = new Date(`${s}T00:00:00Z`);
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === s;
}

const dateString = z.string().refine(isRealDate, 'Use a real date like 2027-01-31.');

const materialsSchema = z
  .array(oneLine(60))
  .max(30, 'At most 30 materials.')
  .transform((list) => [...new Set(list)]);

export const vendorDetailsSchema = z.object({
  processes: z
    .array(z.enum(PROCESSES))
    .min(1, 'Choose at least one process.')
    .transform((list) => [...new Set(list)]),
  materials: materialsSchema,
  city: oneLine(80),
  capabilityNote: longText(1000),
});

export const signupSchema = z
  .object({
    email: emailSchema,
    password: passwordSchema,
    fullName: oneLine(120),
    company: oneLine(120),
    phone: phoneSchema,
    role: z.enum(['client', 'vendor']),
    vendor: vendorDetailsSchema.optional(),
  })
  .superRefine((v, ctx) => {
    if (v.role === 'vendor' && v.vendor === undefined) {
      ctx.addIssue({ code: 'custom', path: ['vendor'], message: 'Shops must give their processes and city.' });
    }
  });

/** An admin adds a client or a shop: what sign-up asks, without a password. */
export const inviteSchema = z
  .object({
    email: emailSchema,
    fullName: oneLine(120),
    company: oneLine(120),
    phone: phoneSchema,
    role: z.enum(['client', 'vendor']),
    vendor: vendorDetailsSchema.optional(),
  })
  .superRefine((v, ctx) => {
    if (v.role === 'vendor' && v.vendor === undefined) {
      ctx.addIssue({ code: 'custom', path: ['vendor'], message: 'Shops must give their processes and city.' });
    }
    if (v.role === 'client' && v.vendor !== undefined) {
      ctx.addIssue({ code: 'custom', path: ['vendor'], message: 'Only shops have processes and materials.' });
    }
  });

export const reissueInviteSchema = z.object({ mail: z.boolean().default(false) });

export const loginSchema = z.object({ email: emailSchema, password: z.string().min(1).max(PASSWORD_MAX) });
export const tokenSchema = z.object({ token: z.string().min(1).max(200) });
export const forgotSchema = z.object({ email: emailSchema });
export const resetSchema = z.object({ token: z.string().min(1).max(200), password: passwordSchema });
export const changePasswordSchema = z.object({
  currentPassword: z.string().min(1).max(PASSWORD_MAX),
  newPassword: passwordSchema,
});

export const profileUpdateSchema = z.object({
  fullName: oneLine(120),
  company: oneLine(120),
  phone: phoneSchema,
  vendor: vendorDetailsSchema.optional(),
});

export const jobInputSchema = z.object({
  title: oneLine(160),
  material: oneLine(120),
  quantity: z.number().int('A whole number.').min(1, 'At least 1.').max(1_000_000, 'At most 1,000,000.'),
  neededBy: dateString.nullable(),
  notes: longText(5000),
});

/** An admin posts a job in a client's name. */
export const adminJobSchema = jobInputSchema.extend({ clientId: z.string().uuid('Choose a client.') });

export const sendJobSchema = z.object({
  vendorIds: z.array(z.string().uuid()).min(1, 'Choose at least one shop.').max(50, 'At most 50 shops at once.'),
});

export const jobStatusSchema = z.object({
  status: z.enum(['in_production', 'delivered', 'closed', 'cancelled']),
});

/** Currencies with two decimal places, so minor units are always hundredths. */
export const CURRENCIES = ['INR', 'USD', 'EUR', 'GBP', 'AED', 'SGD'] as const;

export const quoteInputSchema = z.object({
  /** Decimal string such as "12500" or "12500.50": exact, no floating point on the way in. */
  price: z
    .string()
    .trim()
    .regex(/^\d{1,10}(\.\d{1,2})?$/, 'Enter an amount like 12500 or 12500.50.')
    .refine((s) => /[1-9]/.test(s), 'Must be more than zero.'),
  currency: z.enum(CURRENCIES).default('INR'),
  leadTimeDays: z.number().int('A whole number of days.').min(1, 'At least 1 day.').max(3650, 'At most 3650 days.'),
  /** Optional: null or absent means the quote does not expire. */
  validUntil: z.string().refine(isRealDate, 'Choose a date, or leave it empty.').nullable().default(null),
  notes: longText(4000),
});

export const messageSchema = z.object({
  body: longText(5000).refine((s) => s.length > 0, 'Write a message.'),
});

/** "12500.5" -> 1250050 minor units. */
export function priceToMinor(price: string): number {
  const [whole = '0', frac = ''] = price.split('.');
  return Number(whole) * 100 + Number(frac.padEnd(2, '0'));
}

/** 1250050 -> "12500.50". */
export function minorToPrice(minor: number): string {
  const whole = Math.floor(minor / 100);
  const frac = String(minor % 100).padStart(2, '0');
  return `${whole}.${frac}`;
}

export function parseBody<T extends z.ZodType>(schema: T, body: unknown): z.output<T> {
  const result = schema.safeParse(body);
  if (result.success) return result.data;
  const fields: Record<string, string> = {};
  for (const issue of result.error.issues) {
    const key = issue.path.length > 0 ? issue.path.join('.') : '_';
    fields[key] ??= issue.message;
  }
  throw new AppError(400, 'invalid_input', 'Some fields need attention.', fields);
}
