/**
 * Live updates for signed-in users. An event says only WHAT changed and on WHICH job; the browser
 * then refetches through the normal, authorised routes. So an event never carries data a route
 * would not show the same user.
 */
export type PortalEvent =
  | { kind: 'message'; jobId: string; vendorId: string }
  | { kind: 'quote'; jobId: string; vendorId: string }
  | { kind: 'job'; jobId: string }
  | { kind: 'account' };

type Listener = (event: PortalEvent) => void;

export class EventHub {
  private readonly listeners = new Map<string, Set<Listener>>();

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

  publish(userIds: Iterable<string>, event: PortalEvent): void {
    for (const id of new Set(userIds)) {
      for (const listener of this.listeners.get(id) ?? []) listener(event);
    }
  }

  connectionCount(userId: string): number {
    return this.listeners.get(userId)?.size ?? 0;
  }
}
