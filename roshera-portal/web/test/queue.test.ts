import { describe, expect, it } from 'vitest';
import { SerialQueue } from '../src/lib/queue';

const tick = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

describe('several files upload one after another', () => {
  it('runs tasks in order, never two at once, and a failure does not stop the rest', async () => {
    const q = new SerialQueue();
    const log: string[] = [];
    let running = 0;
    let most = 0;
    const task = (name: string, ms: number, fail = false) => async () => {
      running += 1;
      most = Math.max(most, running);
      log.push(`start ${name}`);
      await tick(ms);
      log.push(`end ${name}`);
      running -= 1;
      if (fail) throw new Error(name);
    };
    const results = await Promise.allSettled([
      q.add(task('part.step', 20)),
      q.add(task('drawing.pdf', 5, true)),
      q.add(task('photo.jpg', 1)),
    ]);
    expect(most).toBe(1);
    expect(log).toEqual(['start part.step', 'end part.step', 'start drawing.pdf', 'end drawing.pdf', 'start photo.jpg', 'end photo.jpg']);
    expect(results.map((r) => r.status)).toEqual(['fulfilled', 'rejected', 'fulfilled']);
  });
});
