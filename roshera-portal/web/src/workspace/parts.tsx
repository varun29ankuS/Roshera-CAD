import { useEffect, useRef, useState } from 'react';
import { Button } from '../components/ui';
import { formatBytes, formatDate, JOB_STATUS } from '../lib/status';
import { fileType, jobStep, STEPS } from '../lib/workspace';
import type { FileView, JobStatus } from '../types';

/** The phone's way back from a job to the list (hidden on wide screens, where both show). */
export function BackToRail({ onBack, label = 'All jobs' }: { onBack(): void; label?: string }) {
  return (
    <button type="button" className="back" onClick={onBack}>
      <span aria-hidden="true">‹</span> {label}
    </button>
  );
}

export function StatusChip({ status }: { status: JobStatus }) {
  const s = JOB_STATUS[status];
  return <span className={`chip ${s.tone}`}>{s.label}</span>;
}

/**
 * Where the job stands, as a routing line: every step done is filled, the current step is ringed,
 * the rest wait. A cancelled job is drawn off the line.
 */
export function StepLine({ status, currentQuotes }: { status: JobStatus; currentQuotes: number }) {
  const state = jobStep(status, currentQuotes);
  return (
    <div className={`stepline${state.cancelled ? ' cancelled' : ''}`}>
      <ol aria-label={state.cancelled ? 'Steps (job cancelled)' : 'Steps'}>
        {STEPS.map((label, i) => {
          const done = state.closed || i < state.at;
          const current = !state.closed && i === state.at;
          return (
            <li key={label} className={done ? 'done' : current ? 'now' : ''} aria-current={current ? 'step' : undefined}>
              <i aria-hidden="true" />
              <span>{label}</span>
            </li>
          );
        })}
      </ol>
      {state.cancelled && <span className="chip bad">Cancelled</span>}
      {state.closed && <span className="chip neutral">Closed</span>}
    </div>
  );
}

export function FileRows({ files, onDelete }: { files: FileView[]; onDelete?: ((file: FileView) => void) | undefined }) {
  if (files.length === 0) return <p className="muted small">No files yet.</p>;
  return (
    <ul className="filerows">
      {files.map((f) => (
        <li key={f.id}>
          <span className={`ftype ft-${fileType(f.fileName).toLowerCase()}`} aria-hidden="true">
            {fileType(f.fileName)}
          </span>
          <span className="fmain">
            <a href={`/api/files/${f.id}`} download={f.fileName}>
              {f.fileName}
            </a>
            <span className="muted small">
              {formatBytes(f.sizeBytes)}, added {formatDate(f.createdAt)}
            </span>
          </span>
          {onDelete !== undefined && (
            <Button variant="ghost" className="small" onClick={() => onDelete(f)} aria-label={`Remove ${f.fileName}`}>
              Remove
            </Button>
          )}
        </li>
      ))}
    </ul>
  );
}

/**
 * Ids that appeared after the first render, for a moment, so things that arrive live (a quote, a
 * message) can be shown arriving. What was there when the view opened does not animate. Pass
 * null while the list is still loading.
 */
export function useArrivals(ids: string[] | null): Set<string> {
  const known = useRef<Set<string> | null>(null);
  const [fresh, setFresh] = useState<Set<string>>(() => new Set());
  // null: not loaded yet, so nothing counts as arriving until the first real list.
  const key = ids === null ? null : ids.join('|');
  useEffect(() => {
    if (key === null) return undefined;
    const list = key === '' ? [] : key.split('|');
    if (known.current === null) {
      known.current = new Set(list);
      return undefined;
    }
    const seen = known.current;
    const added = list.filter((id) => !seen.has(id));
    for (const id of added) seen.add(id);
    if (added.length === 0) return undefined;
    setFresh(new Set(added));
    const t = setTimeout(() => setFresh(new Set()), 2400);
    return () => clearTimeout(t);
  }, [key]);
  return fresh;
}

/** The current time, refreshed every `ms`, for "5 min ago" readings. */
export function useNow(ms = 60_000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}
