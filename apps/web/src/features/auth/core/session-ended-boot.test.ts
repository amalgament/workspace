/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@core/constant/brand', () => ({
  accountOrigin: () => 'https://account.example.com',
}));

import {
  readSignInAttempt,
  recordSignInAttempt,
  SIGN_IN_LOOP_WINDOW_MS,
} from '@components/app/session-expired-sign-in';
import {
  clearSessionEndedMark,
  hasSessionEndedMark,
  markSessionEnded,
} from '@core/auth/session-ended-mark';
import { consumePostLoginRedirect } from '@core/util/postLoginRedirect';
import {
  decideBootAfterSessionEnded,
  decideSignedOutVisit,
  leaveForSignInIfSessionEnded,
} from './session-ended-boot';

const ACCOUNT = 'https://account.example.com';
const NOW = 1_800_000_000_000;

function decide(
  overrides: Partial<Parameters<typeof decideBootAfterSessionEnded>[0]>
) {
  return decideBootAfterSessionEnded({
    hasLoginHint: false,
    sessionEnded: true,
    accountOrigin: ACCOUNT,
    path: '/app/home',
    lastSignInAt: null,
    now: NOW,
    ...overrides,
  });
}

describe('decideBootAfterSessionEnded', () => {
  it('sends an ended session on an app page to the account sign-in', () => {
    expect(decide({})).toEqual({ kind: 'sign-in', url: `${ACCOUNT}/` });
    expect(decide({ path: '/app' })).toEqual({
      kind: 'sign-in',
      url: `${ACCOUNT}/`,
    });
  });

  it('falls back to the workspace sign-in without an account site', () => {
    expect(decide({ accountOrigin: undefined })).toEqual({
      kind: 'sign-in',
      url: '/app/welcome',
    });
  });

  it('renders normally without an ended session or with a login hint', () => {
    expect(decide({ sessionEnded: false })).toEqual({ kind: 'none' });
    // A login hint checks identity through SessionExpiredRedirect instead.
    expect(decide({ hasLoginHint: true })).toEqual({ kind: 'none' });
  });

  it('stays on sign-in pages, shared documents, and after a recent sign-in', () => {
    expect(decide({ path: '/app/login' })).toEqual({ kind: 'none' });
    expect(decide({ path: '/app/welcome' })).toEqual({ kind: 'none' });
    expect(decide({ path: '/app/md/abc' })).toEqual({ kind: 'none' });
    expect(decide({ path: '/meet/abc' })).toEqual({ kind: 'none' });
    expect(decide({ lastSignInAt: NOW - 1000 })).toEqual({ kind: 'none' });
    expect(
      decide({ lastSignInAt: NOW - SIGN_IN_LOOP_WINDOW_MS - 1 })
    ).toMatchObject({ kind: 'sign-in' });
  });
});

describe('boot with an expired session', () => {
  let replace: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    document.cookie = 'login=; max-age=0; path=/';
    replace = vi.fn();
    vi.stubGlobal('location', {
      href: 'https://console.example.com/app/channel/123?x=1',
      origin: 'https://console.example.com',
      pathname: '/app/channel/123',
      search: '?x=1',
      replace,
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('redirects to sign-in before rendering, keeping the return URL', () => {
    markSessionEnded();
    expect(leaveForSignInIfSessionEnded()).toBe(true);
    expect(replace).toHaveBeenCalledWith(`${ACCOUNT}/`);
    expect(consumePostLoginRedirect()).toBe(
      'https://console.example.com/app/channel/123?x=1'
    );
    expect(readSignInAttempt()).not.toBeNull();
  });

  it('does not repeat a sign-in that just came back signed out', () => {
    markSessionEnded();
    recordSignInAttempt(Date.now());
    expect(leaveForSignInIfSessionEnded()).toBe(false);
    expect(replace).not.toHaveBeenCalled();
  });

  it('boots normally for a visitor who never had a session', () => {
    expect(leaveForSignInIfSessionEnded()).toBe(false);
    expect(replace).not.toHaveBeenCalled();
  });

  it('boots normally once a sign-in or sign-out clears the mark', () => {
    markSessionEnded();
    clearSessionEndedMark();
    expect(hasSessionEndedMark()).toBe(false);
    expect(leaveForSignInIfSessionEnded()).toBe(false);
    expect(replace).not.toHaveBeenCalled();
  });

  it('leaves the app to its identity check while a login hint is present', () => {
    markSessionEnded();
    localStorage.setItem('macro:login', 'true');
    expect(leaveForSignInIfSessionEnded()).toBe(false);
    expect(replace).not.toHaveBeenCalled();
  });
});

describe('decideSignedOutVisit', () => {
  const visit = (
    overrides: Partial<Parameters<typeof decideSignedOutVisit>[0]>
  ) =>
    decideSignedOutVisit({
      accountOrigin: ACCOUNT,
      path: '/app/home',
      lastSignInAt: null,
      now: NOW,
      ...overrides,
    });

  it('sends a signed-out visit to an account-only view to sign-in', () => {
    expect(visit({})).toEqual({ kind: 'sign-in', url: `${ACCOUNT}/` });
    expect(visit({ path: '/app/mail' }).kind).toBe('sign-in');
  });

  it('uses the workspace sign-in without an account site', () => {
    expect(visit({ accountOrigin: undefined })).toEqual({
      kind: 'sign-in',
      url: '/app/welcome',
    });
  });

  it('keeps the banner on shared documents and other public links', () => {
    expect(visit({ path: '/app/md/abc' }).kind).toBe('none');
    expect(visit({ path: '/app/form/abc' }).kind).toBe('none');
    expect(visit({ path: '/app/database/abc' }).kind).toBe('none');
    expect(visit({ path: '/elsewhere/home' }).kind).toBe('none');
  });

  it('does not repeat a sign-in that just came back signed out', () => {
    expect(visit({ lastSignInAt: NOW - 1000 }).kind).toBe('none');
    expect(visit({ lastSignInAt: NOW - SIGN_IN_LOOP_WINDOW_MS }).kind).toBe(
      'sign-in'
    );
  });
});
