import { DRIVE_DOCUMENT_TYPES } from '@app/features/drive-view/primitives/drive-route-schema';

/**
 * What to do once the server has rejected a session. Kept pure so the
 * confirmed-versus-transient split and the loop guard are tested directly.
 */

/**
 * What the bounded refresh said: `expired` only for a definitive rejection
 * (`confirmSessionExpired`); a timeout, offline, a 5xx or a refresh still
 * pending is `unknown` and never signs anyone out.
 */
export type RefreshOutcome = 'expired' | 'alive' | 'unknown';

export type ExpiredSessionAction =
  /** Not confirmed: keep the session and do nothing. */
  | { kind: 'none' }
  /** No account site: the workspace's own sign-in page, as before. */
  | { kind: 'welcome' }
  /**
   * Show the signed-out UI where the person is: a shared document works
   * signed out, and a sign-in that already sent them back signed out must
   * not be repeated.
   */
  | { kind: 'stay' }
  /** Work a page load would lose is open: offer sign-in, never leave by itself. */
  | { kind: 'prompt'; url: string }
  /** Leave for the account site's sign-in. */
  | { kind: 'account'; url: string };

/** A sign-in this tab started within this window and came back from signed out. */
export const SIGN_IN_LOOP_WINDOW_MS = 10 * 60_000;

/** Whether a sign-in this tab started is recent enough that repeating it would loop. */
export function signInAttemptIsRecent(
  lastSignInAt: number | null,
  now: number
): boolean {
  if (lastSignInAt === null) return false;
  const age = now - lastSignInAt;
  return age >= 0 && age < SIGN_IN_LOOP_WINDOW_MS;
}

export function decideExpiredSession(input: {
  outcome: RefreshOutcome;
  accountOrigin: string | undefined;
  /** `location.pathname`, including the router base. */
  path: string;
  /** When this tab last left for sign-in after an expiry, if it did. */
  lastSignInAt: number | null;
  now: number;
  unsavedWork: boolean;
  /**
   * The person chose to sign out in this document. That sign-out navigates to
   * the account site's own sign-out; leaving for its root here as well would
   * race it, and the root relaunches the workspace while the account session
   * still holds.
   */
  signingOut: boolean;
}): ExpiredSessionAction {
  if (input.outcome !== 'expired' || input.signingOut) return { kind: 'none' };
  if (!input.accountOrigin) return { kind: 'welcome' };
  if (isSharedDocumentPath(input.path)) return { kind: 'stay' };
  if (signInAttemptIsRecent(input.lastSignInAt, input.now)) {
    return { kind: 'stay' };
  }
  const url = accountSignInUrl(input.accountOrigin);
  return input.unsavedWork ? { kind: 'prompt', url } : { kind: 'account', url };
}

/**
 * What to do when the platform answers an AI request with `ai_session_ended`
 * (signed out on the account site, a support sign-in past its window, or
 * removed). Unlike a failed refresh this needs no confirmation: an outage
 * reaches the web app as `ai_billing_unavailable`, never as this. The person
 * is signed in here, so a Drive document route is no reason to stay.
 */
export type PlatformSessionEndedAction =
  /** No account site, or a sign-in this tab just made came back ended: say why, never leave. */
  | { kind: 'notice' }
  /** Work a page load would lose is open: offer sign-in, never leave by itself. */
  | { kind: 'prompt'; url: string }
  /** Leave for the account site's sign-in. */
  | { kind: 'account'; url: string };

export function decidePlatformSessionEnded(input: {
  accountOrigin: string | undefined;
  /** When this tab last left for sign-in after an expiry, if it did. */
  lastSignInAt: number | null;
  now: number;
  unsavedWork: boolean;
}): PlatformSessionEndedAction {
  if (!input.accountOrigin) return { kind: 'notice' };
  if (signInAttemptIsRecent(input.lastSignInAt, input.now)) {
    return { kind: 'notice' };
  }
  const url = accountSignInUrl(input.accountOrigin);
  return input.unsavedWork ? { kind: 'prompt', url } : { kind: 'account', url };
}

/**
 * The account site's root: a person still signed in there goes straight back
 * through the platform bridge (`/api/launch/macro` then `/amalgament/start`);
 * a signed-out one is sent to its sign-in first. The bridge always lands on
 * `/app` and the account site accepts no return URL for this origin, so the
 * page to come back to is kept in this tab (`setPostLoginRedirect`).
 */
export function accountSignInUrl(accountOrigin: string): string {
  return `${accountOrigin.replace(/\/+$/, '')}/`;
}

const ROUTER_BASE = '/app';

/** Pages not worth coming back to: the base path and the sign-in pages. */
export function returnPathWorthKeeping(path: string): boolean {
  const inner = path.startsWith(ROUTER_BASE)
    ? path.slice(ROUTER_BASE.length)
    : path;
  const first = inner.split('/').filter(Boolean)[0];
  return (
    first !== undefined &&
    !['login', 'welcome', 'signup', 'onboarding'].includes(first)
  );
}

const SHARED_DOCUMENT_TYPES: ReadonlySet<string> = new Set(
  // `/task/:id` is the task pane, which needs an account.
  DRIVE_DOCUMENT_TYPES.filter((type) => type !== 'task')
);

/** A Drive document route (`…/md/<id>`), which a shared link opens signed out. */
export function isSharedDocumentPath(path: string): boolean {
  const segments = path.split('/').filter(Boolean);
  const type = segments.at(-2);
  return type !== undefined && SHARED_DOCUMENT_TYPES.has(type);
}

const SIGN_IN_ATTEMPT_KEY = 'macro:session-expired-sign-in-at';

/** When this tab last left for sign-in after an expiry. */
export function readSignInAttempt(): number | null {
  try {
    const value = Number(sessionStorage.getItem(SIGN_IN_ATTEMPT_KEY));
    return Number.isFinite(value) && value > 0 ? value : null;
  } catch {
    return null;
  }
}

export function recordSignInAttempt(now: number): void {
  try {
    sessionStorage.setItem(SIGN_IN_ATTEMPT_KEY, String(now));
  } catch {}
}

/** A confirmed sign-in ends the loop guard. */
export function clearSignInAttempt(): void {
  try {
    sessionStorage.removeItem(SIGN_IN_ATTEMPT_KEY);
  } catch {}
}
