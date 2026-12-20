import { useState, type ReactNode } from 'react';
import { Link, NavLink } from 'react-router';
import { useSession } from '../session';

function Brand() {
  return (
    <Link className="brand" to="/">
      <img src="/favicon.svg" alt="" width="24" height="24" />
      <span>
        Roshera <span className="brand-sub">parts</span>
      </span>
    </Link>
  );
}

/** The bar and page frame for signed-in screens. */
export function AppLayout({ children }: { children: ReactNode }) {
  const { state, signOut, live } = useSession();
  const [open, setOpen] = useState(false);
  const account = state.kind === 'signed_in' ? state.account : null;
  const approved = account?.status === 'approved';
  return (
    <>
      <a className="skip" href="#main">
        Skip to content
      </a>
      <header className="bar">
        <div className={`wrap bar-in${open ? ' open' : ''}`}>
          <Brand />
          <button
            className="menu-btn mono"
            type="button"
            aria-expanded={open}
            aria-controls="main-nav"
            onClick={() => setOpen((o) => !o)}
          >
            Menu
          </button>
          <nav id="main-nav" className="mono" aria-label="Main" onClick={() => setOpen(false)}>
            {approved && account?.role === 'admin' && <NavLink to="/admin">Accounts</NavLink>}
            {approved && account?.role === 'admin' && <NavLink to="/admin/jobs">All jobs</NavLink>}
            {approved && account?.role !== 'admin' && (
              <NavLink to="/" end>
                {account?.role === 'vendor' ? 'Jobs for you' : 'My jobs'}
              </NavLink>
            )}
            {approved && account?.role === 'client' && <NavLink to="/jobs/new">New job</NavLink>}
            {approved && <NavLink to="/settings">Settings</NavLink>}
            <button type="button" className="linklike" onClick={() => void signOut()}>
              Sign out
            </button>
          </nav>
          {approved && (
            <span className={`live mono ${live}`} title={live === 'live' ? 'Live updates on' : 'Reconnecting for live updates'}>
              <i aria-hidden="true" />
              {live === 'live' ? 'live' : live === 'offline' ? 'reconnecting' : 'connecting'}
            </span>
          )}
        </div>
      </header>
      <main id="main" className="wrap page">
        {children}
      </main>
    </>
  );
}

/** The centred card for sign-in, sign-up and the other account screens. */
export function AuthLayout({ title, kicker, children }: { title: string; kicker: string; children: ReactNode }) {
  return (
    <main id="main" className="auth">
      <div className="auth-card">
        <div className="auth-in">
          <Brand />
          <div className="mono kicker">{kicker}</div>
          <h1>{title}</h1>
          {children}
        </div>
      </div>
    </main>
  );
}
