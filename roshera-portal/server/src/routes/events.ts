import { Hono } from 'hono';
import { streamSSE } from 'hono/streaming';
import { resolveSession } from '../auth/sessions.js';
import { approvedActor, canReceive, loadActor, requireApproved } from '../authz.js';
import type { AppEnv, Deps } from '../context.js';
import type { PortalEvent } from '../events.js';

const HEARTBEAT_MS = 25_000;

/**
 * One Server-Sent Events stream per signed-in browser tab. Before each event goes out the session
 * is checked again, so a user signed out or suspended mid-stream stops receiving at once.
 */
export function eventRoutes(deps: Deps): Hono<AppEnv> {
  const r = new Hono<AppEnv>();

  r.get('/events', requireApproved, (c) => {
    const actor = approvedActor(c);
    const token = c.get('sessionToken');
    const stillAllowed = (): boolean => {
      if (token === null) return false;
      const session = resolveSession(deps.db, token, deps.now());
      if (session === null || session.userId !== actor.id) return false;
      return loadActor(deps.db, actor.id)?.status === 'approved';
    };

    return streamSSE(c, async (stream) => {
      const queue: PortalEvent[] = [];
      let wake: (() => void) | null = null;
      const listener = (event: PortalEvent): void => {
        queue.push(event);
        wake?.();
      };
      const unsubscribeOwn = deps.hub.subscribe(actor.id, listener);
      // Admins also watch every job and the account list (each event still passes canReceive).
      const unobserve = actor.role === 'admin' ? deps.hub.observe(listener) : () => undefined;
      const unsubscribe = (): void => {
        unsubscribeOwn();
        unobserve();
      };
      let open = true;
      stream.onAbort(() => {
        open = false;
        wake?.();
      });
      try {
        await stream.writeSSE({ event: 'ready', data: '{}' });
        while (open && !stream.aborted) {
          if (queue.length === 0) {
            await new Promise<void>((resolve) => {
              const timer = setTimeout(resolve, HEARTBEAT_MS);
              wake = () => {
                clearTimeout(timer);
                resolve();
              };
            });
            wake = null;
          }
          if (!open || stream.aborted) break;
          if (!stillAllowed()) break;
          if (queue.length === 0) {
            await stream.write(': keep-alive\n\n');
            continue;
          }
          const event = queue.shift();
          if (event === undefined) continue;
          const current = loadActor(deps.db, actor.id);
          if (current === null || !canReceive(deps.db, current, event)) continue;
          await stream.writeSSE({ event: event.kind, data: JSON.stringify(event) });
        }
      } finally {
        unsubscribe();
      }
    });
  });

  return r;
}
