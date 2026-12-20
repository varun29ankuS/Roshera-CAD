import { useState } from 'react';
import { Button } from './ui';

/** A button that asks once more, in place, before doing something that cannot be undone. */
export function ConfirmButton({
  label,
  confirmLabel,
  onConfirm,
  variant = 'primary',
  busy = false,
}: {
  label: string;
  confirmLabel: string;
  onConfirm(): void;
  variant?: 'primary' | 'ghost' | 'danger';
  busy?: boolean;
}) {
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <Button variant={variant} busy={busy} onClick={() => setAsking(true)}>
        {label}
      </Button>
    );
  }
  return (
    <span className="confirm" role="group" aria-label={confirmLabel}>
      <Button
        variant={variant === 'ghost' ? 'primary' : variant}
        busy={busy}
        autoFocus
        onClick={() => {
          setAsking(false);
          onConfirm();
        }}
      >
        {confirmLabel}
      </Button>
      <Button variant="ghost" onClick={() => setAsking(false)}>
        Keep as is
      </Button>
    </span>
  );
}
