import { useEffect, useRef, useState } from 'react'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useAgentKeysDialog } from '@/lib/account'
import { endAgentKey, KEY_LIVES, keyLife, listAgentKeys, makeAgentKey, type AgentKey } from '@/lib/agent-keys'
import { confirmDialog } from '@/lib/app-dialog'

const close = () => useAgentKeysDialog.setState({ open: false })

/** The keys other programs use to work in your account. Mounted once, at the app root. */
export function AgentKeysDialog() {
  const open = useAgentKeysDialog((s) => s.open)
  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      {open && <AgentKeys />}
    </Dialog>
  )
}

function AgentKeys() {
  const [keys, setKeys] = useState<AgentKey[] | null>(null)
  const [name, setName] = useState('')
  const [model, setModel] = useState('')
  const [days, setDays] = useState<number | null>(KEY_LIVES[1].days)
  const [made, setMade] = useState<string | null>(null)
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // Typing must land here: with the focus on a button the app's own keys
  // would take the letters.
  const firstField = useRef<HTMLInputElement>(null)

  async function refresh() {
    const result = await listAgentKeys()
    if (result.ok) setKeys(result.value)
    else setError(result.error)
  }
  useEffect(() => {
    let here = true
    void listAgentKeys().then((result) => {
      if (!here) return
      if (result.ok) setKeys(result.value)
      else setError(result.error)
    })
    return () => {
      here = false
    }
  }, [])

  async function submit(e: React.FormEvent) {
    e.preventDefault()
    setBusy(true)
    setError(null)
    const result = await makeAgentKey(name, model, days)
    setBusy(false)
    if (!result.ok) {
      setError(result.error)
      return
    }
    setMade(result.value)
    setCopied(false)
    setName('')
    await refresh()
  }

  async function copy() {
    if (made === null) return
    try {
      await navigator.clipboard.writeText(made)
      setCopied(true)
    } catch {
      setError('The browser did not allow copying. Select the key and copy it by hand.')
    }
  }

  async function end(key: AgentKey) {
    const yes = await confirmDialog({
      title: `End the key "${key.name}"?`,
      body: 'Any program using it is refused from now on. This cannot be undone.',
      confirmLabel: 'End key',
      destructive: true,
    })
    if (!yes) return
    const result = await endAgentKey(key.id)
    setError(result.ok ? null : result.error)
    await refresh()
  }

  return (
    <DialogContent initialFocus={firstField} className="gap-3 sm:max-w-md">
      <DialogHeader>
        <DialogTitle className="text-sm">Agent keys</DialogTitle>
        <DialogDescription className="text-xs">
          A key lets another program, such as an AI agent, work on your parts as you. Give each one its own.
        </DialogDescription>
      </DialogHeader>

      {keys !== null && keys.length === 0 && <p className="text-xs text-muted-foreground">No keys yet.</p>}
      {keys !== null && keys.length > 0 && (
        <ul aria-label="Your keys" className="max-h-48 divide-y divide-border overflow-y-auto">
          {keys.map((key) => (
            <li key={key.id} className="flex items-center gap-2 py-1.5">
              <div className="min-w-0 flex-1">
                <p className="truncate text-xs">
                  {key.name} <span className="font-mono text-muted-foreground">{key.prefix}…</span>
                </p>
                <p className="text-[11px] text-muted-foreground">{keyLife(key)}</p>
              </div>
              <Button type="button" variant="outline" size="sm" aria-label={`End the key ${key.name}`} onClick={() => void end(key)}>
                End
              </Button>
            </li>
          ))}
        </ul>
      )}

      {made !== null && (
        <div role="status" className="grid gap-1.5 text-xs">
          <p>Copy the key now. It is not shown again.</p>
          <div className="flex gap-2">
            <Input aria-label="The new key" readOnly value={made} className="font-mono" onFocus={(e) => e.target.select()} />
            <Button type="button" onClick={() => void copy()}>
              {copied ? 'Copied' : 'Copy'}
            </Button>
          </div>
        </div>
      )}

      <form className="grid gap-2" onSubmit={submit}>
        <label htmlFor="agent-key-name" className="grid gap-1 text-xs text-muted-foreground">
          Name
          <Input ref={firstField} id="agent-key-name" value={name} maxLength={64} autoComplete="off" placeholder="Claude on my laptop" onChange={(e) => setName(e.target.value)} />
        </label>
        <div className="grid grid-cols-2 gap-2">
          <label htmlFor="agent-key-model" className="grid gap-1 text-xs text-muted-foreground">
            AI model, if it is an agent
            <Input id="agent-key-model" value={model} autoComplete="off" onChange={(e) => setModel(e.target.value)} />
          </label>
          <label htmlFor="agent-key-life" className="grid gap-1 text-xs text-muted-foreground">
            Lasts
            <select
              id="agent-key-life"
              value={String(days)}
              onChange={(e) => setDays(KEY_LIVES.find((l) => String(l.days) === e.target.value)?.days ?? null)}
              className="h-8 rounded-md border border-input bg-background px-2 text-xs text-foreground"
            >
              {KEY_LIVES.map((l) => (
                <option key={l.label} value={String(l.days)}>
                  {l.label}
                </option>
              ))}
            </select>
          </label>
        </div>
        {error && (
          <p role="alert" className="text-xs text-destructive">
            {error}
          </p>
        )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            Close
          </Button>
          <Button type="submit" disabled={busy || name.trim() === ''}>
            {busy ? 'Making…' : 'Make key'}
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  )
}
