import { explicitSignOutStarted } from './account-session';

/**
 * A page load after the session ended. Once the server rejects a session the
 * app clears the login hint, so a reload no longer asks who is signed in and
 * would render the app signed out (the sign-in banner) instead of going to
 * sign-in. This mark survives that clear: it is set only on a definitive
 * rejection of a session this browser held, and removed by a confirmed
 * sign-in and by an explicit sign-out (which keeps its own path).
 */
const SESSION_ENDED_KEY = 'macro:session-ended';

/** Record that a signed-in session here was rejected. Never during a sign-out. */
export function markSessionEnded(): void {
  if (explicitSignOutStarted()) return;
  try {
    localStorage.setItem(SESSION_ENDED_KEY, '1');
  } catch {}
}

export function clearSessionEndedMark(): void {
  try {
    localStorage.removeItem(SESSION_ENDED_KEY);
  } catch {}
}

export function hasSessionEndedMark(): boolean {
  try {
    return localStorage.getItem(SESSION_ENDED_KEY) === '1';
  } catch {
    return false;
  }
}
