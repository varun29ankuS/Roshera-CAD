/**
 * At most `max` jobs at once; the rest wait their turn, first asked first
 * run.
 *
 * Measured 2026-12-12: the history strip of a 569-step document fired 337
 * picture requests in 10 s; they emptied the read budget and the requests
 * that mattered were refused (429) after them.
 *
 * Dependency free (`test/request-limiter.test.mjs`).
 */
export function createLimiter(max: number) {
  let running = 0
  const waiting: Array<() => void> = []
  const next = () => {
    if (running >= max) return
    const go = waiting.shift()
    if (go) go()
  }
  return function limit<T>(job: () => Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const start = () => {
        running += 1
        job()
          .then(resolve, reject)
          .finally(() => {
            running -= 1
            next()
          })
      }
      waiting.push(start)
      next()
    })
  }
}
