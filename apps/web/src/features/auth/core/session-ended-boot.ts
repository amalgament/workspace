import {
  accountSignInUrl,
  isSharedDocumentPath,
  readSignInAttempt,
  recordSignInAttempt,
  returnPathWorthKeeping,
  signInAttemptIsRecent,
} from '@components/app/session-expired-sign-in';
import { hasSessionEndedMark } from '@core/auth/session-ended-mark';
import { accountOrigin } from '@core/constant/brand';
import { hasLoginCookie } from '@core/util/cookies';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';

export type BootSessionAction =
  /** Render the app as usual. */
  | { kind: 'none' }
  /** Leave for sign-in before anything renders. */
  | { kind: 'sign-in'; url: string };

const ROUTER_BASE = '/app';
const AUTH_PAGES = ['login', 'welcome', 'signup', 'onboarding'];

function isAuthPage(path: string): boolean {
  const inner = path.startsWith(ROUTER_BASE)
    ? path.slice(ROUTER_BASE.length)
    : path;
  const first = inner.split('/').filter(Boolean)[0];
  return first !== undefined && AUTH_PAGES.includes(first);
}

/** Kept pure so the boot decision is tested directly. */
export function decideBootAfterSessionEnded(input: {
  /** A login hint means identity is checked normally (SessionExpiredRedirect). */
  hasLoginHint: boolean;
  sessionEnded: boolean;
  accountOrigin: string | undefined;
  /** `location.pathname`, including the router base. */
  path: string;
  lastSignInAt: number | null;
  now: number;
}): BootSessionAction {
  if (!input.sessionEnded || input.hasLoginHint) return { kind: 'none' };
  if (!input.path.startsWith(ROUTER_BASE)) return { kind: 'none' };
  if (isAuthPage(input.path)) return { kind: 'none' };
  // A shared link opens signed out; a sign-in that just came back signed out
  // must not be repeated.
  if (isSharedDocumentPath(input.path)) return { kind: 'none' };
  if (signInAttemptIsRecent(input.lastSignInAt, input.now)) {
    return { kind: 'none' };
  }
  const url = input.accountOrigin
    ? accountSignInUrl(input.accountOrigin)
    : `${ROUTER_BASE}/welcome`;
  return { kind: 'sign-in', url };
}

/**
 * Runs before the app renders. Returns true when it left for sign-in, keeping
 * this page to come back to and marking the attempt for the loop guard.
 */
export function leaveForSignInIfSessionEnded(): boolean {
  const decision = decideBootAfterSessionEnded({
    hasLoginHint: hasLoginCookie(),
    sessionEnded: hasSessionEndedMark(),
    accountOrigin: accountOrigin(),
    path: window.location.pathname,
    lastSignInAt: readSignInAttempt(),
    now: Date.now(),
  });
  if (decision.kind === 'none') return false;
  if (returnPathWorthKeeping(window.location.pathname)) {
    setPostLoginRedirect(window.location.href);
  }
  recordSignInAttempt(Date.now());
  window.location.replace(decision.url);
  return true;
}

/**
 * Views that only exist for a signed-in account. A signed-out visit to one
 * has nothing to show, so it goes to sign-in instead of a sign-up banner over
 * a loading screen. Anything else (a shared document, a form, a database
 * link) keeps the signed-out banner and lets its own access check decide.
 */
const ACCOUNT_ONLY_VIEWS: ReadonlySet<string> = new Set([
  'home',
  'recent',
  'for-you',
  'passwords',
  'prospecting',
  'content',
  'activity',
  'notifications',
  'routines',
  'agents',
  'mail',
  'tasks',
  'projects',
  'reviews',
  'chat',
  'channels',
  'external',
  'scheduling',
  'calls',
  'calendar',
  'companies',
  'search',
  'folders',
  'drive',
  'settings',
]);

function isAccountOnlyView(path: string): boolean {
  if (!path.startsWith(ROUTER_BASE)) return false;
  const first = path.slice(ROUTER_BASE.length).split('/').filter(Boolean)[0];
  return first !== undefined && ACCOUNT_ONLY_VIEWS.has(first);
}

/**
 * A confirmed signed-out visit with no login hint. Kept pure so the decision
 * is tested directly; the loop guard and return URL match
 * `decideBootAfterSessionEnded`.
 */
export function decideSignedOutVisit(input: {
  accountOrigin: string | undefined;
  /** `location.pathname`, including the router base. */
  path: string;
  lastSignInAt: number | null;
  now: number;
}): BootSessionAction {
  if (!isAccountOnlyView(input.path)) return { kind: 'none' };
  if (signInAttemptIsRecent(input.lastSignInAt, input.now)) {
    return { kind: 'none' };
  }
  const url = input.accountOrigin
    ? accountSignInUrl(input.accountOrigin)
    : `${ROUTER_BASE}/welcome`;
  return { kind: 'sign-in', url };
}

/**
 * Leaves for sign-in when a confirmed signed-out visit lands on a view that
 * needs an account. Returns false, doing nothing, when the page should keep
 * its signed-out banner.
 */
export function leaveForSignInIfSignedOut(): boolean {
  const decision = decideSignedOutVisit({
    accountOrigin: accountOrigin(),
    path: window.location.pathname,
    lastSignInAt: readSignInAttempt(),
    now: Date.now(),
  });
  if (decision.kind === 'none') return false;
  if (returnPathWorthKeeping(window.location.pathname)) {
    setPostLoginRedirect(window.location.href);
  }
  recordSignInAttempt(Date.now());
  window.location.replace(decision.url);
  return true;
}
