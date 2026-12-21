import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { api, ApiError, onSignedOut } from './api';
import type { Account, PortalEvent } from './types';

type SessionState =
  | { kind: 'loading' }
  | { kind: 'signed_out' }
  | { kind: 'error'; message: string }
  | { kind: 'signed_in'; account: Account };

interface SessionValue {
  state: SessionState;
  refresh(): Promise<void>;
  signOut(): Promise<void>;
  /** Live events from the server, for approved accounts. Returns an unsubscribe function. */
  subscribe(listener: (event: PortalEvent | { kind: 'resync' }) => void): () => void;
  live: 'connecting' | 'live' | 'offline';
}

const SessionContext = createContext<SessionValue | null>(null);

export function SessionProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<SessionState>({ kind: 'loading' });
  const [live, setLive] = useState<'connecting' | 'live' | 'offline'>('connecting');
  const listeners = useRef(new Set<(event: PortalEvent | { kind: 'resync' }) => void>());

  const refresh = useCallback(async () => {
    try {
      const account = await api.get<Account>('/api/me');
      setState({ kind: 'signed_in', account });
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) setState({ kind: 'signed_out' });
      else setState({ kind: 'error', message: err instanceof Error ? err.message : 'Cannot reach the portal.' });
    }
  }, []);

  useEffect(() => {
    void refresh();
    return onSignedOut(() => setState({ kind: 'signed_out' }));
  }, [refresh]);

  const signOut = useCallback(async () => {
    try {
      await api.post('/api/auth/logout');
    } finally {
      setState({ kind: 'signed_out' });
    }
  }, []);

  const approved = state.kind === 'signed_in' && state.account.status === 'approved';
  const accountId = state.kind === 'signed_in' ? state.account.id : null;

  // One event stream per tab while signed in and approved. EventSource reconnects by itself;
  // after a reconnect every page refetches ("resync"), since events sent while offline are lost.
  useEffect(() => {
    if (!approved || accountId === null) return undefined;
    const source = new EventSource('/api/events');
    let dropped = false;
    const emit = (e: PortalEvent | { kind: 'resync' }): void => {
      for (const l of listeners.current) l(e);
    };
    source.addEventListener('ready', () => {
      setLive('live');
      if (dropped) emit({ kind: 'resync' });
      dropped = false;
    });
    for (const kind of ['message', 'quote', 'job', 'account', 'accounts'] as const) {
      source.addEventListener(kind, (e) => {
        try {
          emit(JSON.parse((e as MessageEvent<string>).data) as PortalEvent);
        } catch {
          emit({ kind: 'resync' });
        }
      });
    }
    source.onerror = () => {
      dropped = true;
      setLive('offline');
    };
    return () => {
      source.close();
      setLive('connecting');
    };
  }, [approved, accountId]);

  // An account event means our own status changed (approved or suspended): reload it.
  useEffect(() => {
    const onEvent = (e: PortalEvent | { kind: 'resync' }): void => {
      if (e.kind === 'account' || e.kind === 'resync') void refresh();
    };
    listeners.current.add(onEvent);
    return () => {
      listeners.current.delete(onEvent);
    };
  }, [refresh]);

  const subscribe = useCallback((listener: (event: PortalEvent | { kind: 'resync' }) => void) => {
    listeners.current.add(listener);
    return () => {
      listeners.current.delete(listener);
    };
  }, []);

  const value = useMemo(() => ({ state, refresh, signOut, subscribe, live }), [state, refresh, signOut, subscribe, live]);
  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
}

export function useSession(): SessionValue {
  const value = useContext(SessionContext);
  if (value === null) throw new Error('useSession outside SessionProvider');
  return value;
}

/** The signed-in account; only for pages rendered behind the approved-account gate. */
export function useAccount(): Account {
  const { state } = useSession();
  if (state.kind !== 'signed_in') throw new Error('useAccount without a signed-in account');
  return state.account;
}

/** Re-run `load` whenever a live event about `jobId` (or any job, if null) arrives or after a reconnect. */
export function useLiveRefresh(jobId: string | null, load: () => void): void {
  const { subscribe } = useSession();
  const loadRef = useRef(load);
  loadRef.current = load;
  useEffect(
    () =>
      subscribe((e) => {
        if (e.kind === 'resync') loadRef.current();
        else if ('jobId' in e && (jobId === null || e.jobId === jobId)) loadRef.current();
      }),
    [subscribe, jobId],
  );
}
