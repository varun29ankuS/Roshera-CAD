import { Fragment, useCallback, useEffect, useRef, useState, type FormEvent } from 'react';
import { api, errorMessage } from '../api';
import { firstUnreadIndex, formatBytes, formatDateTime } from '../lib/status';
import { useSession } from '../session';
import type { MessageView } from '../types';
import { useArrivals } from '../workspace/parts';
import { FileDrop } from './files';
import { Button, Notice } from './ui';

/**
 * The conversation between a job's client and one shop. Live: a message event for this thread
 * reloads it. Opening it marks the other side's messages read (not for admins, who only look).
 */
export function Thread({
  jobId,
  vendorId,
  canWrite,
  title,
  onRead,
}: {
  jobId: string;
  vendorId: string;
  canWrite: boolean;
  title: string;
  onRead?: (() => void) | undefined;
}) {
  const base = `/api/jobs/${jobId}/threads/${vendorId}`;
  const { subscribe } = useSession();
  const [messages, setMessages] = useState<MessageView[] | null>(null);
  const [unreadAt, setUnreadAt] = useState(-1);
  const [error, setError] = useState<string | null>(null);
  const [body, setBody] = useState('');
  const [sending, setSending] = useState(false);
  const [showAttach, setShowAttach] = useState(false);
  const listRef = useRef<HTMLOListElement>(null);
  const firstLoad = useRef(true);
  const onReadRef = useRef(onRead);
  onReadRef.current = onRead;
  const arrived = useArrivals(messages === null ? null : messages.map((m) => m.id));

  const load = useCallback(async () => {
    try {
      const list = await api.get<MessageView[]>(`${base}/messages`);
      setMessages(list);
      setError(null);
      const idx = firstUnreadIndex(list);
      if (idx >= 0) {
        // Keep the "new" marker where it first appeared until the thread is reopened.
        setUnreadAt((current) => (current >= 0 ? current : idx));
        if (canWrite) {
          await api.post(`${base}/read`);
          onReadRef.current?.();
        }
      }
    } catch (err) {
      setError(errorMessage(err));
    }
  }, [base, canWrite]);

  useEffect(() => {
    setMessages(null);
    setUnreadAt(-1);
    firstLoad.current = true;
    void load();
  }, [load]);

  useEffect(
    () =>
      subscribe((e) => {
        if (e.kind === 'resync' || (e.kind === 'message' && e.jobId === jobId && e.vendorId === vendorId)) void load();
      }),
    [subscribe, load, jobId, vendorId],
  );

  useEffect(() => {
    if (messages === null) return;
    // Scroll the conversation's own list to its latest message; never the page around it.
    const list = listRef.current;
    list?.scrollTo({ top: list.scrollHeight, behavior: firstLoad.current ? 'auto' : 'smooth' });
    firstLoad.current = false;
  }, [messages]);

  async function send(e: FormEvent) {
    e.preventDefault();
    const text = body.trim();
    if (text === '') return;
    if (text.length > 5000) {
      setError('A message can be at most 5000 characters.');
      return;
    }
    setSending(true);
    setError(null);
    try {
      await api.post(`${base}/messages`, { body: text });
      setBody('');
      await load();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSending(false);
    }
  }

  return (
    <section className="thread" aria-label={title}>
      <h3 className="sr-only">{title}</h3>
      {messages === null && error === null && <p className="loading">Loading messages…</p>}
      {messages !== null && messages.length === 0 && <p className="muted small thread-empty">No messages yet. Questions about the drawing, the material or the delivery go here.</p>}
      {messages !== null && messages.length > 0 && (
        <ol className="messages" aria-live="polite" ref={listRef}>
          {messages.map((m, i) => (
            <Fragment key={m.id}>
              {i === unreadAt && (
                <li className="new-marker mono" aria-label="New messages below">
                  New
                </li>
              )}
              <li className={`msg${m.mine ? ' mine' : ''}${arrived.has(m.id) ? ' arrive' : ''}`}>
                <div className="meta mono">
                  {m.senderName} · {formatDateTime(m.createdAt)}
                </div>
                {m.body !== '' && <p>{m.body}</p>}
                {m.attachment !== null && (
                  <a className="attachment" href={`/api/messages/${m.id}/attachment`} download={m.attachment.fileName}>
                    {m.attachment.fileName} <span className="muted">({formatBytes(m.attachment.sizeBytes)})</span>
                  </a>
                )}
              </li>
            </Fragment>
          ))}
        </ol>
      )}
      {error !== null && <Notice tone="bad">{error}</Notice>}
      {canWrite && (
        <form className="composer" onSubmit={(e) => void send(e)}>
          <label className="sr-only" htmlFor={`msg-${vendorId}`}>
            Write a message
          </label>
          <textarea
            id={`msg-${vendorId}`}
            rows={3}
            maxLength={5000}
            placeholder="Write a message"
            value={body}
            onChange={(e) => setBody(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) void send(e);
            }}
          />
          <div className="composer-actions">
            <Button variant="ghost" onClick={() => setShowAttach((s) => !s)} aria-expanded={showAttach}>
              Attach a file
            </Button>
            <Button type="submit" busy={sending} disabled={body.trim() === ''}>
              Send
            </Button>
          </div>
          {showAttach && (
            <FileDrop
              uploadPath={`${base}/attachments`}
              method="POST"
              label="Attach a file to this conversation"
              multiple={false}
              onUploaded={() => void load()}
            />
          )}
        </form>
      )}
    </section>
  );
}
