import { useCallback, useEffect, useRef, useState } from 'react';

export interface Toast {
  id: number;
  text: string;
  /** Where "Open" leads, as a workspace query string. */
  to: string;
}

const LIFETIME_MS = 8000;
const MAX = 4;

/** Small notices for things that arrive about a job or account that is not on screen. */
export function useToasts(): { toasts: Toast[]; push(text: string, to: string): void; dismiss(id: number): void } {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const next = useRef(1);
  const timers = useRef(new Map<number, ReturnType<typeof setTimeout>>());

  const dismiss = useCallback((id: number) => {
    setToasts((list) => list.filter((t) => t.id !== id));
    const t = timers.current.get(id);
    if (t !== undefined) clearTimeout(t);
    timers.current.delete(id);
  }, []);

  const push = useCallback(
    (text: string, to: string) => {
      const id = next.current++;
      setToasts((list) => [...list.filter((t) => t.text !== text), { id, text, to }].slice(-MAX));
      timers.current.set(
        id,
        setTimeout(() => dismiss(id), LIFETIME_MS),
      );
    },
    [dismiss],
  );

  useEffect(() => {
    const all = timers.current;
    return () => {
      for (const t of all.values()) clearTimeout(t);
    };
  }, []);

  return { toasts, push, dismiss };
}

export function Toasts({ toasts, onOpen, onDismiss }: { toasts: Toast[]; onOpen(t: Toast): void; onDismiss(id: number): void }) {
  return (
    <div className="toasts" role="status" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className="toast">
          <span className="toast-text">{t.text}</span>
          <button type="button" className="toast-open" onClick={() => onOpen(t)}>
            Open
          </button>
          <button type="button" className="toast-x" aria-label="Dismiss" onClick={() => onDismiss(t.id)}>
            ×
          </button>
        </div>
      ))}
    </div>
  );
}
