import { afterEach, describe, expect, it, vi } from 'vitest';
import { accountBillingUrl, accountOrgUrl, accountOrigin } from './brand';

afterEach(() => {
  vi.unstubAllEnvs();
});

describe('accountBillingUrl', () => {
  it("is the named organization's billing tab, never the site's own pick", () => {
    vi.stubEnv('VITE_ACCOUNT_ORIGIN', 'https://account.example.com/');
    expect(accountOrigin()).toBe('https://account.example.com');
    expect(accountBillingUrl('org-a')).toBe(
      'https://account.example.com/orgs/org-a?tab=billing'
    );
    expect(accountOrgUrl('org-a')).toBe(
      'https://account.example.com/orgs/org-a'
    );
  });

  it('is undefined without an account site', () => {
    vi.stubEnv('VITE_ACCOUNT_ORIGIN', '');
    expect(accountBillingUrl('org-a')).toBeUndefined();
  });
});
