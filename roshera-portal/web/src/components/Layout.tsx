import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { useSession } from '../session';
import type { Role } from '../types';

export function Brand() {
  return (
    <Link className="brand" to="/">
      <img src="/favicon.svg" alt="" width="24" height="24" />
      <span>
        Roshera <span className="brand-sub">parts</span>
      </span>
    </Link>
  );
}

const ROLE_LABEL: Record<Role, string> = { client: 'Client', vendor: 'Shop', admin: 'Admin' };
const LIVE_LABEL = { live: 'Live', offline: 'Reconnecting', connecting: 'Connecting' } as const;

/**
 * The slim bar over the workspace: the mark, who is signed in (company and role), whether live
 * updates are flowing, settings and sign out.
 */
export function TopBar({ onSettings, settingsOpen }: { onSettings(): void; settingsOpen: boolean }) {
  const { state, signOut, live } = useSession();
  const account = state.kind === 'signed_in' ? state.account : null;
  return (
    <header className="topbar">
      <a className="skip" href="#main">
        Skip to content
      </a>
      <Brand />
      {account !== null && (
        <span className="who">
          <span className="who-company">{account.company}</span>
          <span className={`role role-${account.role}`}>{ROLE_LABEL[account.role]}</span>
        </span>
      )}
      <span className="topbar-end">
        <span className={`live ${live}`} role="status" title={live === 'live' ? 'New quotes and messages appear as they arrive' : 'Reconnecting; the page refreshes when it is back'}>
          <i aria-hidden="true" />
          <span className="live-text">{LIVE_LABEL[live]}</span>
        </span>
        <button type="button" className="bar-btn" aria-haspopup="dialog" aria-expanded={settingsOpen} onClick={onSettings}>
          Settings
        </button>
        <button type="button" className="bar-btn" onClick={() => void signOut()}>
          Sign out
        </button>
      </span>
    </header>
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
