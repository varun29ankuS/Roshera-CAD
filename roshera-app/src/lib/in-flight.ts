/**
 * One request per thing being loaded: callers asking for the same `key` while
 * a request for it is in flight share that request; once it settles (either
 * way) it is forgotten, so a later caller starts a fresh one.
 *
 * Measured 2026-12-12: every step picture in the history strip was fetched
 * twice on a document switch (React re-ran the effect that loads it). Effects
 * may run again; the request must not.
 *
 * Dependency free (`test/in-flight.test.mjs`).
 */
export function shareInFlight<T>(inFlight: Map<string, Promise<T>>, key: string, start: () => Promise<T>): Promise<T> {
  const running = inFlight.get(key)
  if (running) return running
  const request = start().finally(() => {
    if (inFlight.get(key) === request) inFlight.delete(key)
  })
  inFlight.set(key, request)
  return request
}
