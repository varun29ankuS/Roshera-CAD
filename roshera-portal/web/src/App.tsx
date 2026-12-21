import type { ReactNode } from 'react';
import { BrowserRouter, Link, Navigate, Route, Routes, useLocation } from 'react-router';
import { AuthLayout } from './components/Layout';
import { Loading, Notice } from './components/ui';
import { isFrontDoor, legacyTarget, safeNext } from './lib/workspace';
import { AcceptInvite, ForgotPassword, ResetPassword, SignIn, SignUp, VerifyEmail, Waiting } from './pages/auth';
import { Welcome } from './pages/Welcome';
import { SessionProvider, useSession } from './session';
import { Workspace } from './workspace/Workspace';

/** The workspace is for approved accounts; everyone else is sent to sign in or to the waiting screen. */
function Gate({ children }: { children: ReactNode }) {
  const { state, refresh } = useSession();
  const location = useLocation();
  if (state.kind === 'loading') return <Loading what="your account" />;
  if (state.kind === 'error') {
    return (
      <AuthLayout kicker="Parts portal" title="Cannot reach the portal">
        <Notice tone="bad">{state.message}</Notice>
        <button type="button" className="btn primary" onClick={() => void refresh()}>
          Try again
        </button>
      </AuthLayout>
    );
  }
  if (state.kind === 'signed_out') {
    // The bare address is the portal's front door; a link into the workspace goes to sign-in first.
    if (isFrontDoor(location.pathname, location.search)) return <Welcome />;
    return <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search)}`} replace />;
  }
  if (state.account.status !== 'approved') return <Waiting />;
  return children;
}

/**
 * Sign-in and sign-up are for signed-out visitors; a signed-in one goes on to the address they
 * came for (the same `next` the sign-in form follows, so the two never race to different places).
 */
function PublicOnly({ children }: { children: ReactNode }) {
  const { state } = useSession();
  const { search } = useLocation();
  if (state.kind === 'loading') return <Loading what="the portal" />;
  if (state.kind === 'signed_in') return <Navigate to={safeNext(new URLSearchParams(search).get('next'))} replace />;
  return children;
}

/**
 * Addresses from before the one-screen workspace -- bookmarks, and the links in mails already
 * sent -- lead to the same thing inside it.
 */
function Legacy() {
  const { pathname, search } = useLocation();
  return <Navigate to={legacyTarget(pathname, search) ?? '/'} replace />;
}

function ToSignIn() {
  const { search } = useLocation();
  return <Navigate to={{ pathname: '/signin', search }} replace />;
}

function NotFound() {
  return (
    <AuthLayout kicker="Parts portal" title="Page not found">
      <p className="lead">There is nothing at this address.</p>
      <p className="auth-links">
        <Link to="/">Go to your workspace</Link>
      </p>
    </AuthLayout>
  );
}

export function App() {
  return (
    <SessionProvider>
      <BrowserRouter>
        <Routes>
          <Route path="/signin" element={<PublicOnly><SignIn /></PublicOnly>} />
          {/* People type /login or /sign-in; both lead to the sign-in page, keeping ?next=. */}
          <Route path="/login" element={<ToSignIn />} />
          <Route path="/sign-in" element={<ToSignIn />} />
          <Route path="/signup" element={<PublicOnly><SignUp /></PublicOnly>} />
          <Route path="/forgot-password" element={<ForgotPassword />} />
          <Route path="/reset-password" element={<ResetPassword />} />
          <Route path="/verify-email" element={<VerifyEmail />} />
          <Route path="/accept-invite" element={<AcceptInvite />} />
          <Route path="/" element={<Gate><Workspace /></Gate>} />
          <Route path="/jobs/*" element={<Legacy />} />
          <Route path="/settings" element={<Legacy />} />
          <Route path="/admin/*" element={<Legacy />} />
          <Route path="*" element={<NotFound />} />
        </Routes>
      </BrowserRouter>
    </SessionProvider>
  );
}
