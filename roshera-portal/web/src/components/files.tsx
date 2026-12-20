import { useRef, useState, type DragEvent } from 'react';
import { errorMessage, uploadFile } from '../api';
import { formatBytes, formatDate } from '../lib/status';
import { SerialQueue } from '../lib/queue';
import { ALLOWED_EXTENSIONS, fileProblem } from '../lib/validation';
import type { FileView } from '../types';
import { Button, Notice } from './ui';

const KIND_LABEL: Record<FileView['kind'], string> = { model: '3D model', drawing: 'Drawing', image: 'Image' };

export function FileList({ files, onDelete }: { files: FileView[]; onDelete?: ((file: FileView) => void) | undefined }) {
  if (files.length === 0) return <p className="muted">No files yet.</p>;
  return (
    <ul className="files">
      {files.map((f) => (
        <li key={f.id}>
          <span className="mono kind">{KIND_LABEL[f.kind]}</span>
          <a href={`/api/files/${f.id}`} download={f.fileName}>
            {f.fileName}
          </a>
          <span className="muted">
            {formatBytes(f.sizeBytes)} · {formatDate(f.createdAt)}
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

interface Upload {
  key: string;
  name: string;
  progress: number;
  error: string | null;
}

/**
 * Drag-and-drop or choose files. Several can be given at once (a STEP and its PDF drawing); they
 * upload one after another, each with its own progress bar.
 */
export function FileDrop({ uploadPath, method = 'PUT', onUploaded, label = 'Add files', multiple = true }: {
  uploadPath: string;
  method?: 'PUT' | 'POST';
  onUploaded(): void;
  label?: string;
  multiple?: boolean;
}) {
  const input = useRef<HTMLInputElement>(null);
  const queue = useRef(new SerialQueue());
  const [over, setOver] = useState(false);
  const [uploads, setUploads] = useState<Upload[]>([]);

  const update = (key: string, patch: Partial<Upload>) =>
    setUploads((list) => list.map((u) => (u.key === key ? { ...u, ...patch } : u)));

  function start(files: File[]) {
    for (const file of multiple ? files : files.slice(0, 1)) {
      const key = `${file.name}-${file.size}-${Math.random()}`;
      const problem = fileProblem(file.name, file.size);
      setUploads((list) => [...list, { key, name: file.name, progress: 0, error: problem }]);
      if (problem !== null) continue;
      void queue.current.add(() =>
        uploadFile(method, uploadPath, file, (p) => update(key, { progress: p }))
          .then(() => {
            setUploads((list) => list.filter((u) => u.key !== key));
            onUploaded();
          })
          .catch((err: unknown) => update(key, { error: errorMessage(err) })),
      );
    }
  }

  function drop(e: DragEvent) {
    e.preventDefault();
    setOver(false);
    start(Array.from(e.dataTransfer.files));
  }

  return (
    <div>
      <div
        className={`drop${over ? ' over' : ''}`}
        onDragOver={(e) => {
          e.preventDefault();
          setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={drop}
      >
        <p>
          {multiple ? 'Drop files here, or' : 'Drop a file here, or'}{' '}
          <button type="button" className="linklike" onClick={() => input.current?.click()}>
            {multiple ? 'choose files' : 'choose a file'}
          </button>
        </p>
        <p className="muted mono">
          {ALLOWED_EXTENSIONS.map((e) => `.${e}`).join(' ')} · up to 100 MB each
        </p>
        <input
          ref={input}
          type="file"
          multiple={multiple}
          hidden
          aria-label={label}
          accept={ALLOWED_EXTENSIONS.map((e) => `.${e}`).join(',')}
          onChange={(e) => {
            // Copy the chosen files before clearing the input (its FileList is live).
            const chosen = Array.from(e.target.files ?? []);
            e.target.value = '';
            start(chosen);
          }}
        />
      </div>
      {uploads.length > 0 && (
        <ul className="uploads">
          {uploads.map((u) => (
            <li key={u.key}>
              <span>{u.name}</span>
              {u.error === null ? (
                <progress max={1} value={u.progress} aria-label={`Uploading ${u.name}`} />
              ) : (
                <>
                  <Notice tone="bad">{u.error}</Notice>
                  <Button variant="ghost" className="small" onClick={() => setUploads((l) => l.filter((x) => x.key !== u.key))}>
                    Dismiss
                  </Button>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
