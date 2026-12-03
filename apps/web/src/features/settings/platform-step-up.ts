import { accountStepUpUrl } from '@core/auth/account-session';
import { z } from 'zod';
import type { InviteRole } from './platform-invite';

/**
 * A platform action that needs a recent sign-in (`reauthentication_required`:
 * an owner invitation from a support seat, an owner invitation resent) sends
 * the person through a fresh sign-in on the account site, which launches the
 * workspace again. The page they were on is restored by the post-login
 * redirect; an invitation that was being written is kept here, in this tab
 * only, so the dialog reopens with it and the person can send it again.
 */

/** Where an invitation dialog was open, so only that one reopens. */
export type InviteSurface = 'team-members' | 'team-sidebar';

export type InviteDraft = { email: string; role: InviteRole };

/** As long as the platform counts a sign-in as recent. */
export const RESUME_WINDOW_MS = 15 * 60_000;

const RESUME_KEY = 'amalgament:platform-invite-resume';

const RESUME_SCHEMA = z.object({
  surface: z.enum(['team-members', 'team-sidebar']),
  email: z.string().max(320),
  role: z.enum(['member', 'admin', 'owner']),
  at: z.number(),
});

type Stored = z.infer<typeof RESUME_SCHEMA>;

function storage(): Storage | undefined {
  try {
    return globalThis.sessionStorage;
  } catch {
    return undefined;
  }
}

function read(store: Storage): Stored | undefined {
  try {
    const raw = store.getItem(RESUME_KEY);
    if (raw === null) return undefined;
    const parsed = RESUME_SCHEMA.safeParse(JSON.parse(raw));
    return parsed.success ? parsed.data : undefined;
  } catch {
    return undefined;
  }
}

function remove(store: Storage): void {
  try {
    store.removeItem(RESUME_KEY);
  } catch {}
}

/** Keeps the invitation being written while the person signs in again. */
export function saveInviteResume(
  surface: InviteSurface,
  draft: InviteDraft,
  now: number,
  store: Storage | undefined = storage()
): void {
  try {
    store?.setItem(
      RESUME_KEY,
      JSON.stringify({ surface, ...draft, at: now } satisfies Stored)
    );
  } catch {}
}

/**
 * The invitation to reopen on `surface`, once: it is removed when read. One
 * for another surface stays for that surface; a stale or unreadable one is
 * dropped.
 */
export function takeInviteResume(
  surface: InviteSurface,
  now: number,
  store: Storage | undefined = storage()
): InviteDraft | null {
  if (!store) return null;
  const stored = read(store);
  if (!stored) {
    remove(store);
    return null;
  }
  const age = now - stored.at;
  if (age < 0 || age >= RESUME_WINDOW_MS) {
    remove(store);
    return null;
  }
  if (stored.surface !== surface) return null;
  remove(store);
  return { email: stored.email, role: stored.role };
}

/** Sign-out forgets an invitation being written. */
export function clearInviteResume(store: Storage | undefined = storage()): void {
  if (store) remove(store);
}

/** Leaves this page for `url`, as a person following a link would. */
export function leavePage(url: string): void {
  window.location.assign(url);
}

export type StepUpEffects = {
  /** Work a page load would lose elsewhere on the page. */
  hasUnsavedWork: () => Promise<boolean>;
  /** Asks before leaving with that work open; true to leave. */
  confirmLeave: () => Promise<boolean>;
  /** Keeps the page to come back to (`setPostLoginRedirect`). */
  keepReturnPage: (href: string) => void;
  leave: (url: string) => void;
  /** This page's address. */
  href: string;
  now: number;
};

/**
 * Leaves for the account site's fresh sign-in for `orgId`, after asking when
 * other work on the page would be lost. Only ever runs from the person's
 * click, never by itself, so a sign-in that comes back still not recent ends
 * on the same notice instead of looping.
 */
export async function stepUpForPlatformAction(
  input: {
    accountOrigin: string;
    orgId: string;
    resume?: { surface: InviteSurface; draft: InviteDraft };
  },
  effects: StepUpEffects
): Promise<'left' | 'stayed'> {
  if ((await effects.hasUnsavedWork()) && !(await effects.confirmLeave())) {
    return 'stayed';
  }
  if (input.resume) {
    saveInviteResume(input.resume.surface, input.resume.draft, effects.now);
  }
  effects.keepReturnPage(effects.href);
  effects.leave(accountStepUpUrl(input.accountOrigin, input.orgId));
  return 'left';
}
