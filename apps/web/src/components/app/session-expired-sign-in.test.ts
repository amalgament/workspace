/** @vitest-environment jsdom */
import { beforeEach, describe, expect, it } from 'vitest';
import {
  accountSignInUrl,
  clearSignInAttempt,
  decideExpiredSession,
  decidePlatformSessionEnded,
  isSharedDocumentPath,
  type RefreshOutcome,
  readSignInAttempt,
  recordSignInAttempt,
  returnPathWorthKeeping,
  SIGN_IN_LOOP_WINDOW_MS,
} from './session-expired-sign-in';

const ACCOUNT = 'https://account.example.com';
const NOW = 1_800_000_000_000;

function decide(overrides: Partial<Parameters<typeof decideExpiredSession>[0]>) {
  return decideExpiredSession({
    outcome: 'expired',
    accountOrigin: ACCOUNT,
    path: '/app/home',
    lastSignInAt: null,
    now: NOW,
    unsavedWork: false,
    signingOut: false,
    ...overrides,
  });
}

describe('decideExpiredSession', () => {
  it('sends a confirmed expiry to the account site sign-in', () => {
    expect(decide({})).toEqual({
      kind: 'account',
      url: 'https://account.example.com/',
    });
  });

  it.each<RefreshOutcome>(['alive', 'unknown'])(
    'never acts on a refresh that is %s (offline, timeout, 5xx, pending)',
    (outcome) => {
      expect(decide({ outcome })).toEqual({ kind: 'none' });
      expect(decide({ outcome, accountOrigin: undefined })).toEqual({
        kind: 'none',
      });
    }
  );

  it('leaves an explicit sign-out to its own navigation, with or without unsaved work', () => {
    expect(decide({ signingOut: true })).toEqual({ kind: 'none' });
    expect(decide({ signingOut: true, unsavedWork: true })).toEqual({
      kind: 'none',
    });
    expect(decide({ signingOut: true, accountOrigin: undefined })).toEqual({
      kind: 'none',
    });
  });

  it('still asks before leaving when work is open and nobody chose to sign out', () => {
    expect(decide({ unsavedWork: true })).toEqual({
      kind: 'prompt',
      url: 'https://account.example.com/',
    });
  });

  it('keeps the workspace sign-in page without an account site', () => {
    expect(decide({ accountOrigin: undefined })).toEqual({ kind: 'welcome' });
  });

  it('stops after a sign-in that came back still signed out', () => {
    expect(decide({ lastSignInAt: NOW - 30_000 })).toEqual({ kind: 'stay' });
    expect(decide({ lastSignInAt: NOW - SIGN_IN_LOOP_WINDOW_MS + 1 })).toEqual({
      kind: 'stay',
    });
  });

  it('tries again once the loop window has passed', () => {
    expect(decide({ lastSignInAt: NOW - SIGN_IN_LOOP_WINDOW_MS }).kind).toBe(
      'account'
    );
    // A clock set back is not a recent attempt.
    expect(decide({ lastSignInAt: NOW + 60_000 }).kind).toBe('account');
  });

  it('offers sign-in instead of leaving while work is open', () => {
    expect(decide({ unsavedWork: true })).toEqual({
      kind: 'prompt',
      url: 'https://account.example.com/',
    });
  });

  it('leaves shared document routes signed out in place', () => {
    expect(decide({ path: '/app/md/doc-1' })).toEqual({ kind: 'stay' });
    expect(decide({ path: '/app/drive/pdf/doc-1' })).toEqual({ kind: 'stay' });
  });

  it('prefers the loop guard over a prompt', () => {
    expect(decide({ lastSignInAt: NOW - 1000, unsavedWork: true })).toEqual({
      kind: 'stay',
    });
  });
});

function decidePlatform(
  overrides: Partial<Parameters<typeof decidePlatformSessionEnded>[0]>
) {
  return decidePlatformSessionEnded({
    accountOrigin: ACCOUNT,
    lastSignInAt: null,
    now: NOW,
    unsavedWork: false,
    ...overrides,
  });
}

describe('decidePlatformSessionEnded', () => {
  it('sends an ended platform session to the account site sign-in', () => {
    expect(decidePlatform({})).toEqual({
      kind: 'account',
      url: 'https://account.example.com/',
    });
  });

  it('offers sign-in instead of leaving while work is open', () => {
    expect(decidePlatform({ unsavedWork: true })).toEqual({
      kind: 'prompt',
      url: 'https://account.example.com/',
    });
  });

  it('only explains after a sign-in that came back still ended', () => {
    expect(decidePlatform({ lastSignInAt: NOW - 30_000 })).toEqual({
      kind: 'notice',
    });
    expect(
      decidePlatform({ lastSignInAt: NOW - SIGN_IN_LOOP_WINDOW_MS }).kind
    ).toBe('account');
  });

  it('only explains without an account site', () => {
    expect(decidePlatform({ accountOrigin: undefined })).toEqual({
      kind: 'notice',
    });
  });
});

describe('paths', () => {
  it('recognizes Drive document routes, not the task pane', () => {
    expect(isSharedDocumentPath('/app/canvas/c-1')).toBe(true);
    expect(isSharedDocumentPath('/app/folder/f-1/image/i-1')).toBe(true);
    expect(isSharedDocumentPath('/app/task/t-1')).toBe(false);
    expect(isSharedDocumentPath('/app/channel/c-1')).toBe(false);
    expect(isSharedDocumentPath('/app')).toBe(false);
  });

  it('keeps only pages worth returning to', () => {
    expect(returnPathWorthKeeping('/app/channel/c-1')).toBe(true);
    expect(returnPathWorthKeeping('/app')).toBe(false);
    expect(returnPathWorthKeeping('/app/')).toBe(false);
    expect(returnPathWorthKeeping('/app/welcome')).toBe(false);
    expect(returnPathWorthKeeping('/app/login')).toBe(false);
  });

  it('builds the account root without a doubled slash', () => {
    expect(accountSignInUrl('https://account.example.com/')).toBe(
      'https://account.example.com/'
    );
  });
});

describe('sign-in attempt marker', () => {
  beforeEach(() => sessionStorage.clear());

  it('records, reads and clears the attempt in this tab', () => {
    expect(readSignInAttempt()).toBeNull();
    recordSignInAttempt(NOW);
    expect(readSignInAttempt()).toBe(NOW);
    clearSignInAttempt();
    expect(readSignInAttempt()).toBeNull();
  });

  it('ignores a malformed marker', () => {
    sessionStorage.setItem('macro:session-expired-sign-in-at', 'soon');
    expect(readSignInAttempt()).toBeNull();
  });
});
