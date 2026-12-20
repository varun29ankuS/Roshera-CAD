/**
 * Runs async tasks one after another, in the order they were added. A failed task does not stop
 * the ones behind it. Used so several chosen files upload one at a time, each with its own progress.
 */
export class SerialQueue {
  private tail: Promise<void> = Promise.resolve();

  add(task: () => Promise<void>): Promise<void> {
    const run = this.tail.then(task, task);
    this.tail = run.catch(() => undefined);
    return run;
  }
}
