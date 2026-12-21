import type { Mail } from './mailer.js';

// Plain, short mails with one link into the portal. Names that come from users are put on their
// own line and never into the subject's first words, so a mail cannot pretend to be from us.

const sign = '\n\n-- Roshera parts portal';

function clip(s: string, n = 80): string {
  const one = s.replace(/[\r\n]+/g, ' ').trim();
  return one.length > n ? `${one.slice(0, n - 1)}…` : one;
}

export const mails = {
  verifyEmail: (to: string, link: string): Mail => ({
    to,
    subject: 'Confirm your email for the Roshera parts portal',
    text: `Confirm your email address by opening this link (it works once, for 48 hours):\n\n${link}\n\nIf you did not sign up, ignore this mail.${sign}`,
  }),
  alreadyRegistered: (to: string, signInLink: string, resetLink: string): Mail => ({
    to,
    subject: 'You already have a Roshera parts portal account',
    text: `Someone tried to sign up with this email address, which already has an account.\n\nSign in: ${signInLink}\nForgot your password: ${resetLink}\n\nIf it was not you, ignore this mail.${sign}`,
  }),
  resetPassword: (to: string, link: string): Mail => ({
    to,
    subject: 'Reset your Roshera parts portal password',
    text: `Open this link to choose a new password (it works once, for 1 hour):\n\n${link}\n\nIf you did not ask for this, ignore this mail; your password stays as it is.${sign}`,
  }),
  invite: (to: string, role: 'client' | 'vendor', link: string): Mail => ({
    to,
    subject: 'You are invited to the Roshera parts portal',
    text:
      role === 'vendor'
        ? `Roshera has added your shop to its parts portal. Clients send you jobs here with the 3D file and drawing; you quote once and talk to the client directly.\n\nSet your password to start (the link works once, for 7 days):\n\n${link}\n\nIf you were not expecting this, ignore this mail.${sign}`
        : `Roshera has added you to its parts portal. Send your parts to machine shops approved by Roshera, compare their quotes side by side and talk to each shop directly.\n\nSet your password to start (the link works once, for 7 days):\n\n${link}\n\nIf you were not expecting this, ignore this mail.${sign}`,
  }),
  accountApproved: (to: string, link: string): Mail => ({
    to,
    subject: 'Your Roshera parts portal account is approved',
    text: `Your account is approved. Sign in here:\n\n${link}${sign}`,
  }),
  jobSent: (to: string, jobTitle: string, link: string): Mail => ({
    to,
    subject: `New job to quote: ${clip(jobTitle)}`,
    text: `A client has sent you a job to quote:\n\n${clip(jobTitle, 200)}\n\nSee the files and details:\n${link}${sign}`,
  }),
  newQuote: (to: string, jobTitle: string, link: string): Mail => ({
    to,
    subject: `New quote on: ${clip(jobTitle)}`,
    text: `A shop has quoted on your job:\n\n${clip(jobTitle, 200)}\n\nCompare quotes:\n${link}${sign}`,
  }),
  quoteAccepted: (to: string, jobTitle: string, link: string): Mail => ({
    to,
    subject: `Your quote was accepted: ${clip(jobTitle)}`,
    text: `The client accepted your quote for:\n\n${clip(jobTitle, 200)}\n\nOpen the job:\n${link}${sign}`,
  }),
  notSelected: (to: string, jobTitle: string, link: string): Mail => ({
    to,
    subject: `Job awarded to another shop: ${clip(jobTitle)}`,
    text: `The client awarded this job to another shop:\n\n${clip(jobTitle, 200)}\n\n${link}${sign}`,
  }),
  newMessage: (to: string, jobTitle: string, link: string): Mail => ({
    to,
    subject: `New message about: ${clip(jobTitle)}`,
    text: `You have a new message about:\n\n${clip(jobTitle, 200)}\n\nRead and reply:\n${link}${sign}`,
  }),
};
