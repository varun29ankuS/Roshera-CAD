import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { AuthLayout } from '../components/Layout';
import { Button, Notice, TextArea, TextInput } from '../components/ui';
import {
  hasErrors,
  PASSWORD_MIN,
  PROCESS_LABELS,
  PROCESSES,
  splitList,
  validateEmail,
  validatePassword,
  validateSignup,
  type Errors,
  type SignupForm,
} from '../lib/validation';
import { useSession } from '../session';
import type { InviteInfo, Process } from '../types';
import { safeNext } from '../lib/workspace';

export function SignIn() {
  const { refresh } = useSession();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    const emailProblem = validateEmail(email);
    if (emailProblem !== null || password === '') {
      setError(emailProblem ?? 'Enter your password.');
      return;
    }
    setBusy(true);
    try {
      await api.post('/api/auth/login', { email, password });
      await refresh();
      navigate(safeNext(params.get('next')), { replace: true });
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthLayout kicker="Parts portal" title="Sign in">
      <p className="lead">Clients and machine shops deal directly here: jobs, files, quotes and messages.</p>
      <form onSubmit={(e) => void submit(e)} noValidate>
        <TextInput label="Email" type="email" autoComplete="email" value={email} onChange={(e) => setEmail(e.target.value)} />
        <TextInput
          label="Password"
          type="password"
          autoComplete="current-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
        {error !== null && <Notice tone="bad">{error}</Notice>}
        <Button type="submit" busy={busy} className="wide">
          Sign in
        </Button>
      </form>
      <p className="auth-links">
        <Link to="/forgot-password">Forgot your password?</Link>
        <span>
          New here? <Link to="/signup">Create an account</Link>
        </span>
      </p>
    </AuthLayout>
  );
}

const emptySignup: SignupForm = {
  email: '',
  password: '',
  confirm: '',
  fullName: '',
  company: '',
  phone: '',
  role: '',
  vendor: { processes: [], materials: '', city: '', capabilityNote: '' },
};

export function SignUp() {
  const [params] = useSearchParams();
  const [form, setForm] = useState<SignupForm>(() => ({
    ...emptySignup,
    role: params.get('as') === 'vendor' ? 'vendor' : params.get('as') === 'client' ? 'client' : '',
  }));
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const [busy, setBusy] = useState(false);

  const set = <K extends keyof SignupForm>(key: K, value: SignupForm[K]) => setForm((f) => ({ ...f, [key]: value }));
  const setVendor = <K extends keyof SignupForm['vendor']>(key: K, value: SignupForm['vendor'][K]) =>
    setForm((f) => ({ ...f, vendor: { ...f.vendor, [key]: value } }));
  const toggleProcess = (p: Process) =>
    setVendor('processes', form.vendor.processes.includes(p) ? form.vendor.processes.filter((x) => x !== p) : [...form.vendor.processes, p]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setServerError(null);
    const found = validateSignup(form);
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      await api.post('/api/auth/signup', {
        email: form.email.trim(),
        password: form.password,
        fullName: form.fullName.trim(),
        company: form.company.trim(),
        phone: form.phone.trim(),
        role: form.role,
        ...(form.role === 'vendor'
          ? {
              vendor: {
                processes: form.vendor.processes,
                materials: splitList(form.vendor.materials),
                city: form.vendor.city.trim(),
                capabilityNote: form.vendor.capabilityNote.trim(),
              },
            }
          : {}),
      });
      setDone(true);
    } catch (err) {
      if (err instanceof ApiError && Object.keys(err.fields).length > 0) {
        const mapped: Errors = {};
        for (const [k, v] of Object.entries(err.fields)) mapped[k.replace(/^vendor\./, '')] = v;
        setErrors(mapped);
      }
      setServerError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  if (done) {
    return (
      <AuthLayout kicker="Almost there" title="Check your email">
        <p className="lead">
          We sent a link to <b>{form.email.trim()}</b>. Open it to confirm your address. Then a Roshera admin reviews your
          account; you will get an email when it is approved.
        </p>
        <p className="auth-links">
          <Link to="/signin">Back to sign in</Link>
        </p>
      </AuthLayout>
    );
  }

  return (
    <AuthLayout kicker="Parts portal" title="Create an account">
      <form onSubmit={(e) => void submit(e)} noValidate>
        <fieldset className="choice">
          <legend>I am here to</legend>
          <label className={form.role === 'client' ? 'on' : ''}>
            <input type="radio" name="role" value="client" checked={form.role === 'client'} onChange={() => set('role', 'client')} />
            <span>
              <b>Get parts made</b>
              <em>Send drawings and models to shops, compare quotes.</em>
            </span>
          </label>
          <label className={form.role === 'vendor' ? 'on' : ''}>
            <input type="radio" name="role" value="vendor" checked={form.role === 'vendor'} onChange={() => set('role', 'vendor')} />
            <span>
              <b>Make parts</b>
              <em>Receive jobs from clients and quote on them.</em>
            </span>
          </label>
          {errors.role !== undefined && (
            <p className="error" role="alert">
              {errors.role}
            </p>
          )}
        </fieldset>
        <TextInput label="Your name" autoComplete="name" value={form.fullName} onChange={(e) => set('fullName', e.target.value)} error={errors.fullName} />
        <TextInput label="Company" autoComplete="organization" value={form.company} onChange={(e) => set('company', e.target.value)} error={errors.company} />
        <TextInput label="Phone" type="tel" autoComplete="tel" value={form.phone} onChange={(e) => set('phone', e.target.value)} error={errors.phone} />
        <TextInput label="Email" type="email" autoComplete="email" value={form.email} onChange={(e) => set('email', e.target.value)} error={errors.email} />
        <TextInput
          label="Password"
          type="password"
          autoComplete="new-password"
          hint={`At least ${PASSWORD_MIN} characters.`}
          value={form.password}
          onChange={(e) => set('password', e.target.value)}
          error={errors.password}
        />
        <TextInput
          label="Password again"
          type="password"
          autoComplete="new-password"
          value={form.confirm}
          onChange={(e) => set('confirm', e.target.value)}
          error={errors.confirm}
        />
        {form.role === 'vendor' && (
          <VendorFields
            value={form.vendor}
            errors={errors}
            onToggle={toggleProcess}
            onChange={(key, v) => setVendor(key, v)}
          />
        )}
        {serverError !== null && <Notice tone="bad">{serverError}</Notice>}
        <Button type="submit" busy={busy} className="wide">
          Create account
        </Button>
      </form>
      <p className="auth-links">
        <span>
          Have an account? <Link to="/signin">Sign in</Link>
        </span>
      </p>
    </AuthLayout>
  );
}

export function VendorFields({
  value,
  errors,
  onToggle,
  onChange,
}: {
  value: SignupForm['vendor'];
  errors: Errors;
  onToggle(p: Process): void;
  onChange(key: 'materials' | 'city' | 'capabilityNote', value: string): void;
}) {
  return (
    <>
      <fieldset className="checks">
        <legend>Processes you offer</legend>
        <div className="check-grid">
          {PROCESSES.map((p) => (
            <label key={p}>
              <input type="checkbox" checked={value.processes.includes(p)} onChange={() => onToggle(p)} />
              {PROCESS_LABELS[p]}
            </label>
          ))}
        </div>
        {errors.processes !== undefined && (
          <p className="error" role="alert">
            {errors.processes}
          </p>
        )}
      </fieldset>
      <TextInput
        label="Materials you work with"
        hint="Separate with commas, e.g. Aluminium 6061, SS304, EN8"
        value={value.materials}
        onChange={(e) => onChange('materials', e.target.value)}
        error={errors.materials}
      />
      <TextInput label="City" autoComplete="address-level2" value={value.city} onChange={(e) => onChange('city', e.target.value)} error={errors.city} />
      <TextArea
        label="What you can make"
        hint="Machines, sizes, tolerances, certifications. Up to 1000 characters."
        rows={4}
        value={value.capabilityNote}
        onChange={(e) => onChange('capabilityNote', e.target.value)}
        error={errors.capabilityNote}
      />
    </>
  );
}

export function ForgotPassword() {
  const [email, setEmail] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState(false);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const problem = validateEmail(email);
    if (problem !== null) {
      setError(problem);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await api.post('/api/auth/forgot-password', { email: email.trim() });
      setSent(true);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthLayout kicker="Account" title="Reset your password">
      {sent ? (
        <p className="lead">If an account uses this address, a reset link is on its way. It works once, for one hour.</p>
      ) : (
        <form onSubmit={(e) => void submit(e)} noValidate>
          <TextInput label="Email" type="email" autoComplete="email" value={email} onChange={(e) => setEmail(e.target.value)} error={error ?? undefined} />
          <Button type="submit" busy={busy} className="wide">
            Send reset link
          </Button>
        </form>
      )}
      <p className="auth-links">
        <Link to="/signin">Back to sign in</Link>
      </p>
    </AuthLayout>
  );
}

export function ResetPassword() {
  const [params] = useSearchParams();
  const token = params.get('token') ?? '';
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found: Errors = {};
    const pw = validatePassword(password);
    if (pw !== null) found.password = pw;
    else if (confirm !== password) found.confirm = 'The passwords do not match.';
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    setServerError(null);
    try {
      await api.post('/api/auth/reset-password', { token, password });
      setDone(true);
    } catch (err) {
      setServerError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  if (token === '') {
    return (
      <AuthLayout kicker="Account" title="Reset your password">
        <Notice tone="bad">This page needs the link from your email.</Notice>
        <p className="auth-links">
          <Link to="/forgot-password">Ask for a new link</Link>
        </p>
      </AuthLayout>
    );
  }

  return (
    <AuthLayout kicker="Account" title="Choose a new password">
      {done ? (
        <>
          <p className="lead">Your password is changed and every device was signed out.</p>
          <p className="auth-links">
            <Link to="/signin">Sign in</Link>
          </p>
        </>
      ) : (
        <form onSubmit={(e) => void submit(e)} noValidate>
          <TextInput
            label="New password"
            type="password"
            autoComplete="new-password"
            hint={`At least ${PASSWORD_MIN} characters.`}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            error={errors.password}
          />
          <TextInput
            label="New password again"
            type="password"
            autoComplete="new-password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
            error={errors.confirm}
          />
          {serverError !== null && (
            <Notice tone="bad">
              {serverError} <Link to="/forgot-password">Ask for a new link</Link>
            </Notice>
          )}
          <Button type="submit" busy={busy} className="wide">
            Set password
          </Button>
        </form>
      )}
    </AuthLayout>
  );
}

/**
 * The page an invitation link opens: the person Roshera added chooses a password, which also
 * confirms their email, and goes straight into their workspace. Works even if someone else is
 * signed in on this browser: accepting signs in as the invited person.
 */
export function AcceptInvite() {
  const [params] = useSearchParams();
  const token = params.get('token') ?? '';
  const { refresh } = useSession();
  const navigate = useNavigate();
  const [info, setInfo] = useState<InviteInfo | null>(null);
  const [linkError, setLinkError] = useState<string | null>(token === '' ? 'This page needs the link Roshera sent you.' : null);
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [errors, setErrors] = useState<Errors>({});
  const [serverError, setServerError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (token === '') return;
    api
      .post<InviteInfo>('/api/auth/invite', { token })
      .then(setInfo)
      .catch((err: unknown) => setLinkError(errorMessage(err)));
  }, [token]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    const found: Errors = {};
    const pw = validatePassword(password);
    if (pw !== null) found.password = pw;
    else if (confirm !== password) found.confirm = 'The passwords do not match.';
    setErrors(found);
    if (hasErrors(found)) return;
    setBusy(true);
    setServerError(null);
    try {
      await api.post('/api/auth/accept-invite', { token, password });
      await refresh();
      navigate('/', { replace: true });
    } catch (err) {
      setServerError(errorMessage(err));
      setBusy(false);
    }
  }

  if (linkError !== null) {
    return (
      <AuthLayout kicker="Invitation" title="This link does not work">
        <Notice tone="bad">{linkError}</Notice>
        <p className="lead">
          Invitation links work once, for 7 days. If you have already set your password, sign in. Otherwise ask Roshera for a new link.
        </p>
        <p className="auth-links">
          <Link to="/signin">Sign in</Link>
          <Link to="/forgot-password">Forgot your password?</Link>
        </p>
      </AuthLayout>
    );
  }
  if (info === null) {
    return (
      <AuthLayout kicker="Invitation" title="Set your password">
        <p className="loading" role="status">
          Checking your link…
        </p>
      </AuthLayout>
    );
  }
  const shop = info.role === 'vendor';
  return (
    <AuthLayout kicker="Invitation" title={`Welcome, ${info.fullName.split(/\s+/)[0] ?? info.fullName}`}>
      <p className="lead">
        Roshera has added <b>{info.company}</b> to its parts portal as {shop ? 'a machine shop' : 'a client'}.{' '}
        {shop
          ? 'Clients send you jobs here with the 3D file and drawing; you quote once and talk to the client directly.'
          : 'Send your parts to approved shops, compare their quotes side by side and talk to each shop directly.'}
      </p>
      <form onSubmit={(e) => void submit(e)} noValidate>
        <TextInput label="Email" type="email" autoComplete="username" value={info.email} readOnly />
        <TextInput
          label="Choose a password"
          type="password"
          autoComplete="new-password"
          hint={`At least ${PASSWORD_MIN} characters.`}
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          error={errors.password}
        />
        <TextInput
          label="Password again"
          type="password"
          autoComplete="new-password"
          value={confirm}
          onChange={(e) => setConfirm(e.target.value)}
          error={errors.confirm}
        />
        {serverError !== null && <Notice tone="bad">{serverError}</Notice>}
        <Button type="submit" busy={busy} className="wide">
          Set password and start
        </Button>
      </form>
      <p className="muted small invite-note">This also confirms your email address. The link works once.</p>
    </AuthLayout>
  );
}

export function VerifyEmail() {
  const [params] = useSearchParams();
  const token = params.get('token') ?? '';
  const { state, refresh } = useSession();
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(null);
  const started = useRef(false);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    if (token === '') {
      setResult({ ok: false, message: 'This page needs the link from your email.' });
      return;
    }
    api
      .post('/api/auth/verify-email', { token })
      .then(async () => {
        setResult({ ok: true, message: 'Your email is confirmed.' });
        await refresh();
      })
      .catch((err: unknown) => setResult({ ok: false, message: errorMessage(err) }));
  }, [token, refresh]);

  return (
    <AuthLayout kicker="Account" title="Confirm your email">
      {result === null ? (
        <p className="loading" role="status">
          Confirming…
        </p>
      ) : (
        <Notice tone={result.ok ? 'ok' : 'bad'}>{result.message}</Notice>
      )}
      {result?.ok === true && (
        <p className="lead">A Roshera admin will now review your account. You will get an email when it is approved.</p>
      )}
      <p className="auth-links">
        <Link to={state.kind === 'signed_in' ? '/' : '/signin'}>{state.kind === 'signed_in' ? 'Continue' : 'Sign in'}</Link>
      </p>
    </AuthLayout>
  );
}

/** What a pending or suspended account sees, and nothing else. */
export function Waiting() {
  const { state, signOut } = useSession();
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  if (state.kind !== 'signed_in') return null;
  const { account } = state;

  async function resend() {
    setBusy(true);
    try {
      await api.post('/api/auth/resend-verification');
      setNote({ ok: true, text: `A new link is on its way to ${account.email}.` });
    } catch (err) {
      setNote({ ok: false, text: errorMessage(err) });
    } finally {
      setBusy(false);
    }
  }

  const suspended = account.status === 'suspended';
  return (
    <AuthLayout kicker={suspended ? 'Account suspended' : 'Waiting for approval'} title={suspended ? 'Your account is suspended' : 'Thanks, we have your details'}>
      {suspended ? (
        <p className="lead">An admin has suspended this account. Write to info@roshera.tech if you think this is a mistake.</p>
      ) : (
        <>
          <p className="lead">
            A Roshera admin approves every account before it can see or send jobs. You will get an email at <b>{account.email}</b>{' '}
            when yours is approved.
          </p>
          <ol className="steps">
            <li className={account.emailVerified ? 'done' : ''}>
              <span className="mono">01</span> Confirm your email {account.emailVerified ? '(done)' : ''}
            </li>
            <li>
              <span className="mono">02</span> An admin approves your account
            </li>
          </ol>
          {!account.emailVerified && (
            <Button variant="ghost" busy={busy} onClick={() => void resend()}>
              Send the confirmation link again
            </Button>
          )}
          {note !== null && <Notice tone={note.ok ? 'ok' : 'bad'}>{note.text}</Notice>}
        </>
      )}
      <p className="auth-links">
        <button type="button" className="linklike" onClick={() => void signOut()}>
          Sign out
        </button>
      </p>
    </AuthLayout>
  );
}
