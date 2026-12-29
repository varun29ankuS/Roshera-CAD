import { useRef, useState } from 'react'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { usePasswordDialog } from '@/lib/account'
import { changePassword } from '@/lib/auth'
import { alertDialog } from '@/lib/app-dialog'
import { PASSWORD_RULE } from '@/lib/first-run'

const close = () => usePasswordDialog.setState({ open: false })

/** Change your own password. Mounted once, at the app root. */
export function PasswordDialog() {
  const open = usePasswordDialog((s) => s.open)
  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      {open && <PasswordForm />}
    </Dialog>
  )
}

function PasswordForm() {
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [again, setAgain] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // Typing must land here: with the focus on a button the app's own keys
  // would take the password's letters.
  const firstField = useRef<HTMLInputElement>(null)

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (next !== again) {
      setError('The two new passwords are not the same.')
      return
    }
    setBusy(true)
    const result = await changePassword(current, next)
    setBusy(false)
    if (!result.success) {
      setError(result.error ?? 'The password was not changed.')
      return
    }
    close()
    void alertDialog({ title: 'Password changed', body: 'Other computers stay signed in until their session runs out.' })
  }

  const fields = [
    ['password-current', 'Current password', current, setCurrent, 'current-password'],
    ['password-next', 'New password', next, setNext, 'new-password'],
    ['password-again', 'New password again', again, setAgain, 'new-password'],
  ] as const

  return (
    <DialogContent initialFocus={firstField} className="gap-3 sm:max-w-sm">
      <form className="contents" onSubmit={submit}>
        <DialogHeader>
          <DialogTitle className="text-sm">Change password</DialogTitle>
          <DialogDescription className="text-xs">{PASSWORD_RULE}</DialogDescription>
        </DialogHeader>
        {fields.map(([id, label, value, set, complete]) => (
          <label key={id} htmlFor={id} className="grid gap-1 text-xs text-muted-foreground">
            {label}
            <Input ref={id === 'password-current' ? firstField : undefined} id={id} type="password" value={value} autoComplete={complete} onChange={(e) => set(e.target.value)} />
          </label>
        ))}
        {error && (
          <p role="alert" className="text-xs text-destructive">
            {error}
          </p>
        )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={busy || !current || !next || !again}>
            {busy ? 'Changing…' : 'Change password'}
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  )
}
