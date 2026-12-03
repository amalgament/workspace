import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  accountSignOutUrl,
  accountStepUpUrl,
  leaveThroughAccountSignOut,
} from './account-session';

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('the account site session', () => {
  it('signs out with a top-level POST to the account site, which then shows its sign-in page', () => {
    const submitted: { method: string; action: string }[] = [];
    vi.spyOn(HTMLFormElement.prototype, 'submit').mockImplementation(
      function (this: HTMLFormElement) {
        submitted.push({ method: this.method, action: this.action });
      }
    );
    leaveThroughAccountSignOut('https://account.example.com/');
    expect(submitted).toEqual([
      { method: 'post', action: 'https://account.example.com/auth/sign-out' },
    ]);
    // The form carries nothing: where it lands is the account site's to decide.
    expect(document.querySelector('form')?.elements.length).toBe(0);
  });

  it('builds the account site addresses from its origin only', () => {
    expect(accountSignOutUrl('https://account.example.com//')).toBe(
      'https://account.example.com/auth/sign-out'
    );
    expect(
      accountStepUpUrl('https://account.example.com', 'org&next=https://x')
    ).toBe(
      'https://account.example.com/auth/step-up?org=org%26next%3Dhttps%3A%2F%2Fx'
    );
  });
});
