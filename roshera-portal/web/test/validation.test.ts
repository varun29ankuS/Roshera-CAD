import { describe, expect, it } from 'vitest';
import {
  fileProblem,
  isRealDate,
  splitList,
  validateEmail,
  validateJob,
  validatePassword,
  validateProfile,
  validateQuote,
  validateSignup,
  type JobForm,
  type QuoteForm,
  type SignupForm,
} from '../src/lib/validation';

const signup = (over: Partial<SignupForm> = {}): SignupForm => ({
  email: 'asha@rao.test',
  password: 'correct horse battery',
  confirm: 'correct horse battery',
  fullName: 'Asha Rao',
  company: 'Rao Engineering',
  phone: '+91 98765 43210',
  role: 'client',
  vendor: { processes: [], materials: '', city: '', capabilityNote: '' },
  ...over,
});

describe('sign-up form', () => {
  it('accepts a complete client', () => {
    expect(validateSignup(signup())).toEqual({});
  });

  it('names every missing or wrong field', () => {
    const errors = validateSignup(signup({ email: 'not-an-email', password: 'short', fullName: ' ', phone: 'call me', role: '' }));
    expect(Object.keys(errors).sort()).toEqual(['email', 'fullName', 'password', 'phone', 'role']);
  });

  it('catches mismatched passwords only once the password itself is fine', () => {
    expect(validateSignup(signup({ confirm: 'something else entirely' })).confirm).toBe('The passwords do not match.');
    expect(validateSignup(signup({ password: 'short', confirm: 'other' })).confirm).toBeUndefined();
  });

  it('asks a shop for processes and city', () => {
    const errors = validateSignup(signup({ role: 'vendor' }));
    expect(errors.processes).toBeDefined();
    expect(errors.city).toBeDefined();
    const ok = validateSignup(signup({ role: 'vendor', vendor: { processes: ['cnc_milling'], materials: 'EN8, SS304', city: 'Pune', capabilityNote: '' } }));
    expect(ok).toEqual({});
  });

  it('limits materials to 30 and 60 characters each', () => {
    const many = Array.from({ length: 31 }, (_, i) => `M${i}`).join(',');
    expect(validateSignup(signup({ role: 'vendor', vendor: { processes: ['casting'], materials: many, city: 'Pune', capabilityNote: '' } })).materials).toBeDefined();
    const long = 'x'.repeat(61);
    expect(validateSignup(signup({ role: 'vendor', vendor: { processes: ['casting'], materials: long, city: 'Pune', capabilityNote: '' } })).materials).toBeDefined();
  });
});

describe('single fields', () => {
  it('email', () => {
    expect(validateEmail(' name@company.com ')).toBeNull();
    expect(validateEmail('')).toBe('Email is required.');
    expect(validateEmail('a@b')).not.toBeNull();
  });

  it('password length', () => {
    expect(validatePassword('123456789')).not.toBeNull();
    expect(validatePassword('1234567890')).toBeNull();
    expect(validatePassword('x'.repeat(201))).not.toBeNull();
  });

  it('phone needs six digits', () => {
    expect(validateProfile({ fullName: 'A', company: 'B', phone: '+91 (20) 2612-3456' })).toEqual({});
    expect(validateProfile({ fullName: 'A', company: 'B', phone: '+-()  ' }).phone).toBeDefined();
  });

  it('real calendar dates only', () => {
    expect(isRealDate('2027-02-28')).toBe(true);
    expect(isRealDate('2027-02-30')).toBe(false);
    expect(isRealDate('27-2-1')).toBe(false);
  });

  it('splits a material list on commas and new lines, without blanks or repeats', () => {
    expect(splitList('Steel, aluminium 6061 ,  ,\nbrass, Steel')).toEqual(['Steel', 'aluminium 6061', 'brass']);
  });
});

describe('job form', () => {
  const job = (over: Partial<JobForm> = {}): JobForm => ({
    title: 'Bracket',
    material: '6061-T6',
    quantity: '25',
    neededBy: '2027-03-01',
    notes: '',
    ...over,
  });
  const today = '2027-01-15';

  it('accepts a good job, with or without a date', () => {
    expect(validateJob(job(), today)).toEqual({});
    expect(validateJob(job({ neededBy: '' }), today)).toEqual({});
  });

  it('wants a whole quantity between 1 and a million', () => {
    expect(validateJob(job({ quantity: '0' }), today).quantity).toBeDefined();
    expect(validateJob(job({ quantity: '2.5' }), today).quantity).toBeDefined();
    expect(validateJob(job({ quantity: '1000001' }), today).quantity).toBeDefined();
    expect(validateJob(job({ quantity: '1000000' }), today).quantity).toBeUndefined();
  });

  it('refuses a past "needed by" date', () => {
    expect(validateJob(job({ neededBy: '2027-01-14' }), today).neededBy).toBe('This date has passed.');
    expect(validateJob(job({ neededBy: today }), today).neededBy).toBeUndefined();
  });

  it('needs a title and material on one line', () => {
    const errors = validateJob(job({ title: '', material: 'two\nlines' }), today);
    expect(errors.title).toBeDefined();
    expect(errors.material).toBe('Use a single line of plain text.');
  });
});

describe('quote form', () => {
  const quote = (over: Partial<QuoteForm> = {}): QuoteForm => ({
    price: '12,500.50',
    currency: 'INR',
    leadTimeDays: '14',
    validUntil: '2027-02-01',
    notes: '',
    ...over,
  });
  const today = '2027-01-15';

  it('accepts a good quote; commas in the price are fine', () => {
    expect(validateQuote(quote(), today)).toEqual({});
  });

  it('price: up to two decimals, above zero', () => {
    expect(validateQuote(quote({ price: '12.345' }), today).price).toBeDefined();
    expect(validateQuote(quote({ price: '0.00' }), today).price).toBe('Must be more than zero.');
    expect(validateQuote(quote({ price: '-5' }), today).price).toBeDefined();
    expect(validateQuote(quote({ price: '0.01' }), today).price).toBeUndefined();
  });

  it('lead time and validity', () => {
    expect(validateQuote(quote({ leadTimeDays: '0' }), today).leadTimeDays).toBeDefined();
    expect(validateQuote(quote({ leadTimeDays: '3651' }), today).leadTimeDays).toBeDefined();
    expect(validateQuote(quote({ validUntil: '2027-01-14' }), today).validUntil).toBe('Must be today or later.');
    expect(validateQuote(quote({ currency: 'BTC' }), today).currency).toBeDefined();
  });

  it('valid until is optional; a typed date must be real', () => {
    expect(validateQuote(quote({ validUntil: '' }), today)).toEqual({});
    expect(validateQuote(quote({ validUntil: '2027-02-30' }), today).validUntil).toBe('Choose a date, or leave it empty.');
  });
});

describe('files before upload', () => {
  it('accepts the listed types, any case', () => {
    for (const name of ['a.STEP', 'b.stp', 'c.iges', 'd.IGS', 'e.stl', 'f.pdf', 'g.dxf', 'h.dwg', 'i.png', 'j.JPG', 'k.jpeg']) {
      expect(fileProblem(name, 10), name).toBeNull();
    }
  });

  it('refuses other types, empty files and files over 100 MB', () => {
    expect(fileProblem('virus.exe', 10)).toMatch(/not accepted/);
    expect(fileProblem('noext', 10)).toMatch(/not accepted/);
    expect(fileProblem('part.step', 0)).toMatch(/empty/);
    expect(fileProblem('part.step', 100 * 1024 * 1024)).toBeNull();
    expect(fileProblem('part.step', 100 * 1024 * 1024 + 1)).toMatch(/100 MB/);
  });
});
