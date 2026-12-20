/**
 * Counts events per key in a fixed window. Kept in memory: the portal is one process, and a
 * restart forgetting the counts only gives an attacker a fresh window after a restart.
 */
export class RateLimiter {
  private readonly hits = new Map<string, { count: number; windowStart: number }>();

  constructor(
    readonly max: number,
    readonly windowMs: number,
  ) {}

  /** True when the key is already at the limit (the next attempt should be refused). */
  isLimited(key: string, now: number): boolean {
    const entry = this.hits.get(key);
    if (entry === undefined || now - entry.windowStart >= this.windowMs) return false;
    return entry.count >= this.max;
  }

  record(key: string, now: number): void {
    const entry = this.hits.get(key);
    if (entry === undefined || now - entry.windowStart >= this.windowMs) {
      this.hits.set(key, { count: 1, windowStart: now });
    } else {
      entry.count += 1;
    }
    if (this.hits.size > 10_000) this.prune(now);
  }

  reset(key: string): void {
    this.hits.delete(key);
  }

  /** Seconds until the key's window ends. */
  retryAfterSeconds(key: string, now: number): number {
    const entry = this.hits.get(key);
    if (entry === undefined) return 0;
    return Math.max(1, Math.ceil((entry.windowStart + this.windowMs - now) / 1000));
  }

  private prune(now: number): void {
    for (const [key, entry] of this.hits) {
      if (now - entry.windowStart >= this.windowMs) this.hits.delete(key);
    }
  }
}
