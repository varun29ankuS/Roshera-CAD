/**
 * The account commands: sign out, and whether the password and agent key
 * dialogs are open.
 */
import { create } from 'zustand'
import { isAuthenticated, signOut } from '@/lib/auth'
import { alertDialog, confirmDialog } from '@/lib/app-dialog'

export const usePasswordDialog = create<{ open: boolean }>(() => ({ open: false }))
export const useAgentKeysDialog = create<{ open: boolean }>(() => ({ open: false }))

/** Nobody is signed in on a development server that asks for no account. */
function notSignedIn(): Promise<void> {
  return alertDialog({ title: 'You are not signed in', body: 'This server lets everyone in without an account.' })
}

export async function runSignOut(): Promise<void> {
  if (!isAuthenticated()) return notSignedIn()
  const yes = await confirmDialog({
    title: 'Sign out of Roshera?',
    body: 'Your parts and drawings stay saved on the server.',
    confirmLabel: 'Sign out',
  })
  if (!yes) return
  if (!(await signOut())) {
    await alertDialog({
      title: 'Signed out on this computer only',
      body: 'The server did not confirm it, so the session may stay open there until it expires.',
    })
  }
  // Every panel and both sockets still hold the old session's data.
  window.location.reload()
}

export function openAgentKeysDialog(): void {
  if (isAuthenticated()) useAgentKeysDialog.setState({ open: true })
  else void notSignedIn()
}

export function openPasswordDialog(): void {
  if (isAuthenticated()) usePasswordDialog.setState({ open: true })
  else void notSignedIn()
}
