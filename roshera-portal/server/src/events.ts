/**
 * Live updates for signed-in users. An event says only WHAT changed and on WHICH job; the browser
 * then refetches through the normal, authorised routes. So an event never carries data a route
 * would not show the same user.
 */
export type PortalEvent =
  | { kind: 'message'; jobId: string; vendorId: string }
  | { kind: 'quote'; jobId: string; vendorId: string }
  | { kind: 'job'; jobId: string }
  /** The signed-in person's own account changed (approved, suspended). */
  | { kind: 'account' }
  /** The list of accounts changed (someone signed up, confirmed, was approved...): for admins. */
  | { kind: 'accounts' };

type Listener = (event: PortalEvent) => void;

export class EventHub {
  private readonly listeners = new Map<string, Set<Listener>>();
  /** Admin streams: they watch every job and the account list, not only their own. */
  private readonly observers = new Set<Listener>();

  subscribe(userId: string, listener: Listener): () => void {
    let set = this.listeners.get(userId);
    if (set === undefined) {
      set = new Set();
      this.listeners.set(userId, set);
    }
    set.add(listener);
    return () => {
      const s = this.listeners.get(userId);
      if (s === undefined) return;
      s.delete(listener);
      if (s.size === 0) this.listeners.delete(userId);
    };
  }

  /**
   * Admin streams only. Every event except another person's own `account` event reaches them; the
   * stream still checks each one with `canReceive` before writing it.
   */
  observe(listener: Listener): () => void {
    this.observers.add(listener);
    return () => {
      this.observers.delete(listener);
    };
  }

  publish(userIds: Iterable<string>, event: PortalEvent): void {
    const targets = new Set<Listener>();
    for (const id of new Set(userIds)) {
      for (const listener of this.listeners.get(id) ?? []) targets.add(listener);
    }
    if (event.kind !== 'account') for (const listener of this.observers) targets.add(listener);
    for (const listener of targets) listener(event);
  }

  /** Tell admins the account list changed. */
  publishToAdmins(event: { kind: 'accounts' }): void {
    this.publish([], event);
  }

  connectionCount(userId: string): number {
    return this.listeners.get(userId)?.size ?? 0;
  }
}
