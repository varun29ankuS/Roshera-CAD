import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { Link, NavLink, useParams } from 'react-router';
import { api, ApiError, errorMessage } from '../api';
import { ConfirmButton } from '../components/ConfirmButton';
import { Badge, Button, Kicker, Loading, Notice, TextInput } from '../components/ui';
import { formatDate, type Tone } from '../lib/status';
import { hasErrors, PROCESS_LABELS, splitList, validateProfile, validateVendor, type Errors, type VendorForm } from '../lib/validation';
import { useAccount, useLiveRefresh } from '../session';
import type { Account, AccountStatus, JobListItem, OwnerJobListItem, Process, Role, UserListItem } from '../types';
import { VendorFields } from './auth';
import { OwnerJobTable } from './dashboards';

const STATUS_TONE: Record<AccountStatus, Tone> = { pending: 'amber', approved: 'ok', suspended: 'bad' };
const ROLE_LABEL: Record<Role, string> = { client: 'Client', vendor: 'Shop', admin: 'Admin' };

function AdminTabs() {
  return (
    <nav className="subnav mono" aria-label="Admin">
      <NavLink to="/admin" end>
        Accounts
      </NavLink>
      <NavLink to="/admin/jobs">All jobs</NavLink>
    </nav>
  );
}

export function AdminAccounts() {
  const [filter, setFilter] = useState<{ status: AccountStatus | ''; role: Role | '' }>({ status: 'pending', role: '' });
  const [users, setUsers] = useState<UserListItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const me = useAccount();

  const load = useCallback(() => {
    const q = new URLSearchParams();
    if (filter.status !== '') q.set('status', filter.status);
    if (filter.role !== '') q.set('role', filter.role);
    api
      .get<UserListItem[]>(`/api/admin/users?${q.toString()}`)
      .then((list) => {
        setUsers(list);
        setError(null);
      })
      .catch((err: unknown) => setError(errorMessage(err)));
  }, [filter]);
  useEffect(load, [load]);

  async function act(id: string, what: 'approve' | 'suspend') {
    setActionError(null);
    try {
      await api.post(`/api/admin/users/${id}/${what}`);
      load();
    } catch (err) {
      setActionError(errorMessage(err));
    }
  }

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>Admin</Kicker>
          <h1>Accounts</h1>
        </div>
      </div>
      <AdminTabs />
      <div className="segmented" role="group" aria-label="Show accounts">
        {(['pending', 'approved', 'suspended', ''] as const).map((s) => (
          <button key={s || 'all'} type="button" aria-pressed={filter.status === s} onClick={() => setFilter((f) => ({ ...f, status: s }))}>
            {s === '' ? 'All' : s[0]?.toUpperCase() + s.slice(1)}
          </button>
        ))}
        <span className="sep" />
        {(['', 'client', 'vendor'] as const).map((r) => (
          <button key={r || 'any'} type="button" aria-pressed={filter.role === r} onClick={() => setFilter((f) => ({ ...f, role: r }))}>
            {r === '' ? 'Any type' : r === 'client' ? 'Clients' : 'Shops'}
          </button>
        ))}
      </div>
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {actionError !== null && <Notice tone="bad">{actionError}</Notice>}
      {users === null && error === null && <Loading what="accounts" />}
      {users !== null && users.length === 0 && <p className="muted">No accounts here.</p>}
      {users !== null && users.length > 0 && (
        <div className="table-wrap">
          <table className="jobs">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Company</th>
                <th scope="col">Type</th>
                <th scope="col">Email</th>
                <th scope="col">Status</th>
                <th scope="col">Joined</th>
                <th scope="col">
                  <span className="sr-only">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {users.map((u) => (
                <tr key={u.id}>
                  <td data-label="Name">
                    <Link to={`/admin/users/${u.id}`}>{u.fullName}</Link>
                  </td>
                  <td data-label="Company">
                    {u.company}
                    {u.city !== null && <span className="muted"> · {u.city}</span>}
                  </td>
                  <td data-label="Type">{ROLE_LABEL[u.role]}</td>
                  <td data-label="Email">
                    {u.email}
                    {!u.emailVerified && <span className="mark bad mono">not confirmed</span>}
                  </td>
                  <td data-label="Status">
                    <Badge tone={STATUS_TONE[u.status]}>{u.status}</Badge>
                  </td>
                  <td data-label="Joined">{formatDate(u.createdAt)}</td>
                  <td data-label="">
                    {u.role !== 'admin' && u.id !== me.id && (
                      <span className="btn-row">
                        {u.status !== 'approved' && (
                          <Button className="small" disabled={!u.emailVerified} title={u.emailVerified ? undefined : 'Waiting for the email to be confirmed'} onClick={() => void act(u.id, 'approve')}>
                            Approve
                          </Button>
                        )}
                        {u.status !== 'suspended' && (
                          <ConfirmButton variant="ghost" label="Suspend" confirmLabel={`Suspend ${u.fullName}`} onConfirm={() => void act(u.id, 'suspend')} />
                        )}
                      </span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  );
}

export function AdminUser() {
  const { id = '' } = useParams();
  const [user, setUser] = useState<Account | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<{ fullName: string; company: string; phone: string; vendor: VendorForm } | null>(null);
  const [errors, setErrors] = useState<Errors>({});
  const [saved, setSaved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const fill = (u: Account) => {
    setUser(u);
    setForm({
      fullName: u.fullName,
      company: u.company,
      phone: u.phone,
      vendor: {
        processes: u.vendor?.processes ?? [],
        materials: (u.vendor?.materials ?? []).join(', '),
        city: u.vendor?.city ?? '',
        capabilityNote: u.vendor?.capabilityNote ?? '',
      },
    });
  };

  useEffect(() => {
    api
      .get<Account>(`/api/admin/users/${id}`)
      .then(fill)
      .catch((err: unknown) => setError(errorMessage(err)));
  }, [id]);

  if (error !== null && user === null) return <Notice tone="bad">{error}</Notice>;
  if (user === null || form === null) return <Loading what="the account" />;
  const isVendor = user.role === 'vendor';

  async function save(e: FormEvent) {
    e.preventDefault();
    if (form === null || user === null) return;
    const found = validateProfile(form);
    if (isVendor) validateVendor(form.vendor, found);
    setErrors(found);
    setSaved(null);
    if (hasErrors(found)) return;
    setBusy(true);
    try {
      const updated = await api.patch<Account>(`/api/admin/users/${user.id}`, {
        fullName: form.fullName.trim(),
        company: form.company.trim(),
        phone: form.phone.trim(),
        ...(isVendor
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
      fill(updated);
      setSaved('Saved.');
    } catch (err) {
      if (err instanceof ApiError) setErrors(err.fields);
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  }

  async function act(what: 'approve' | 'suspend') {
    setError(null);
    try {
      fill(await api.post<Account>(`/api/admin/users/${id}/${what}`));
    } catch (err) {
      setError(errorMessage(err));
    }
  }

  const toggle = (p: Process) =>
    setForm((f) =>
      f === null
        ? f
        : { ...f, vendor: { ...f.vendor, processes: f.vendor.processes.includes(p) ? f.vendor.processes.filter((x) => x !== p) : [...f.vendor.processes, p] } },
    );

  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>
            <Link to="/admin">Accounts</Link> · {ROLE_LABEL[user.role]}
          </Kicker>
          <h1>{user.fullName}</h1>
          <div className="badges">
            <Badge tone={STATUS_TONE[user.status]}>{user.status}</Badge>
            <span className="muted">
              {user.email} {user.emailVerified ? '· email confirmed' : '· email not confirmed yet'}
            </span>
          </div>
        </div>
        {user.role !== 'admin' && (
          <div className="head-actions">
            {user.status !== 'approved' && (
              <Button disabled={!user.emailVerified} onClick={() => void act('approve')}>
                Approve
              </Button>
            )}
            {user.status !== 'suspended' && (
              <ConfirmButton variant="ghost" label="Suspend" confirmLabel="Suspend and sign out" onConfirm={() => void act('suspend')} />
            )}
          </div>
        )}
      </div>
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {user.role === 'admin' ? (
        <Notice>Admin accounts are managed with the create-admin command.</Notice>
      ) : (
        <form className="panel narrow" onSubmit={(e) => void save(e)} noValidate>
          <TextInput label="Name" value={form.fullName} onChange={(e) => setForm({ ...form, fullName: e.target.value })} error={errors.fullName} />
          <TextInput label="Company" value={form.company} onChange={(e) => setForm({ ...form, company: e.target.value })} error={errors.company} />
          <TextInput label="Phone" value={form.phone} onChange={(e) => setForm({ ...form, phone: e.target.value })} error={errors.phone} />
          {isVendor && (
            <VendorFields value={form.vendor} errors={errors} onToggle={toggle} onChange={(k, v) => setForm({ ...form, vendor: { ...form.vendor, [k]: v } })} />
          )}
          {saved !== null && <Notice tone="ok">{saved}</Notice>}
          <Button type="submit" busy={busy}>
            Save
          </Button>
        </form>
      )}
      {isVendor && user.vendor !== null && (
        <p className="muted small">Listed processes: {user.vendor.processes.map((p) => PROCESS_LABELS[p]).join(', ')}</p>
      )}
    </>
  );
}

export function AdminJobs() {
  const [jobs, setJobs] = useState<OwnerJobListItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    api
      .get<JobListItem[]>('/api/jobs')
      .then((list) => setJobs(list.filter((j): j is OwnerJobListItem => j.access !== 'vendor')))
      .catch((err: unknown) => setError(errorMessage(err)));
  }, []);
  useEffect(load, [load]);
  useLiveRefresh(null, load);
  return (
    <>
      <div className="page-head">
        <div>
          <Kicker>Admin · read-only</Kicker>
          <h1>All jobs</h1>
        </div>
      </div>
      <AdminTabs />
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {jobs === null && error === null && <Loading what="jobs" />}
      {jobs !== null && jobs.length === 0 && <p className="muted">No jobs yet.</p>}
      {jobs !== null && jobs.length > 0 && <OwnerJobTable jobs={jobs} showClient />}
    </>
  );
}
