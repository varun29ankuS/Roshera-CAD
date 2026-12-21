import { useEffect, useId, useRef, useState } from 'react';

/**
 * Put text on the clipboard. The Clipboard API needs a secure page (https or localhost); on a
 * plain-http address the older copy command is tried. Returns whether the text was copied.
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard !== undefined && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // fall through to the older way
  }
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.className = 'sr-only';
  document.body.appendChild(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  }
  area.remove();
  return ok;
}

/**
 * A link shown in full (selectable, so it can always be copied by hand) with a Copy button. When
 * `autoSelect` is set the text is selected as soon as it appears.
 */
export function CopyField({ label, value, autoSelect = false, hint }: { label: string; value: string; autoSelect?: boolean; hint?: string }) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  useEffect(() => {
    if (autoSelect) input.current?.select();
    setState('idle');
  }, [value, autoSelect]);

  async function copy() {
    const ok = await copyText(value);
    setState(ok ? 'copied' : 'failed');
    if (!ok) input.current?.select();
  }

  return (
    <div className="copyfield">
      <label htmlFor={id}>{label}</label>
      <div className="copyfield-row">
        <input id={id} ref={input} readOnly value={value} onFocus={(e) => e.currentTarget.select()} spellCheck={false} />
        <button type="button" className={`btn small${state === 'copied' ? ' ghost' : ''}`} onClick={() => void copy()}>
          {state === 'copied' ? 'Copied' : 'Copy'}
        </button>
      </div>
      <p className="hint" role="status">
        {state === 'failed' ? 'This browser blocked copying. The link is selected: press Ctrl+C (or long-press on a phone).' : (hint ?? '')}
      </p>
    </div>
  );
}
