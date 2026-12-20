import type { ReactNode } from 'react';
import { BrowserRouter, Link, Navigate, Route, Routes, useLocation } from 'react-router';
import { AppLayout, AuthLayout } from './components/Layout';
import { Loading, Notice } from './components/ui';
import { AdminAccounts, AdminJobs, AdminUser } from './pages/admin';
import { ForgotPassword, ResetPassword, SignIn, SignUp, VerifyEmail, Waiting } from './pages/auth';
import { ClientDashboard, VendorDashboard } from './pages/dashboards';
import { JobPage } from './pages/JobPage';
import { NewJob } from './pages/NewJob';
import { Settings } from './pages/Settings';
import { SessionProvider, useSession } from './session';
import type { Role } from './types';

/** Screens for approved accounts; everyone else is sent to sign in or to the waiting screen. */
function Gate({ roles, children }: { roles?: Role[]; children: ReactNode }) {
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
    return <Navigate to={`/signin?next=${encodeURIComponent(location.pathname + location.search)}`} replace />;
  }
  if (state.account.status !== 'approved') return <Waiting />;
  if (roles !== undefined && !roles.includes(state.account.role)) return <Navigate to="/" replace />;
  return <AppLayout>{children}</AppLayout>;
}

/** Sign-in and sign-up are for signed-out visitors; a signed-in one goes home. */
function PublicOnly({ children }: { children: ReactNode }) {
  const { state } = useSession();
  if (state.kind === 'loading') return <Loading what="the portal" />;
  if (state.kind === 'signed_in') return <Navigate to="/" replace />;
  return children;
}

function Home() {
  const { state } = useSession();
  if (state.kind !== 'signed_in') return null;
  switch (state.account.role) {
    case 'admin':
      return <Navigate to="/admin" replace />;
    case 'vendor':
      return <VendorDashboard />;
    case 'client':
      return <ClientDashboard />;
  }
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
        <Link to="/">Go to your dashboard</Link>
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
          <Route path="/" element={<Gate><Home /></Gate>} />
          <Route path="/jobs/new" element={<Gate roles={['client']}><NewJob /></Gate>} />
          <Route path="/jobs/:id" element={<Gate><JobPage /></Gate>} />
          <Route path="/settings" element={<Gate><Settings /></Gate>} />
          <Route path="/admin" element={<Gate roles={['admin']}><AdminAccounts /></Gate>} />
          <Route path="/admin/jobs" element={<Gate roles={['admin']}><AdminJobs /></Gate>} />
          <Route path="/admin/users/:id" element={<Gate roles={['admin']}><AdminUser /></Gate>} />
          <Route path="*" element={<NotFound />} />
        </Routes>
      </BrowserRouter>
    </SessionProvider>
  );
}
