import type { RedirectLocation } from '@core/util/authRedirect';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  servers: { 'auth-service': '' },
  localStackProxy: false,
  location: { state: undefined as RedirectLocation | undefined },
  track: vi.fn(),
  syncLoginStorage: vi.fn(),
}));

vi.mock('@app/lib/analytics/analytics-context', () => ({
  useAnalytics: () => ({ track: mocks.track }),
}));
vi.mock('@solidjs/router', () => ({ useLocation: () => mocks.location }));
vi.mock('@core/constant/servers', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@core/constant/servers')>()),
  SERVER_HOSTS: mocks.servers,
  usesLocalStackProxy: () => mocks.localStackProxy,
}));
vi.mock('@core/util/cookies', () => ({
  syncLoginStorage: mocks.syncLoginStorage,
}));

import { useSsoLogin } from './useSsoLogin';

const loginUrl = 'https://localhost:3003/app/login?referral_code=invite';
const proxyAuthHost = 'https://localhost:3003/__macro_dev/gateway/auth';

beforeEach(() => {
  vi.resetAllMocks();
  vi.stubGlobal('window', {
    location: { href: loginUrl, origin: new URL(loginUrl).origin },
  });
  mocks.servers['auth-service'] = proxyAuthHost;
  mocks.localStackProxy = false;
  mocks.location.state = undefined;
});

afterEach(() => vi.unstubAllGlobals());

describe('useSsoLogin', () => {
  // A local stack's callback runs on the auth service's own port, whose
  // cookies its proxy ignores, so it redeems a session code instead.
  it.each([
    { host: proxyAuthHost, localStack: false, mobile: 'true' },
    { host: 'https://localhost:28009/auth', localStack: true, mobile: 'true' },
    { host: 'https://gateway.macro.com/auth', localStack: false, mobile: null },
  ])(
    'redirects browser SSO through $host',
    async ({ host, localStack, mobile }) => {
      mocks.servers['auth-service'] = host;
      mocks.localStackProxy = localStack;

      await useSsoLogin()('google');

      const redirect = new URL(window.location.href);
      expect(`${redirect.origin}${redirect.pathname}`).toBe(
        `${host}/login/sso`
      );
      expect(redirect.searchParams.get('is_mobile')).toBe(mobile);
      expect(redirect.searchParams.get('original_url')).toBe(loginUrl);
      expect(redirect.searchParams.get('referral_code')).toBe('invite');
      expect(redirect.searchParams.get('idp_name')).toBe('google');
      expect(mocks.track).toHaveBeenCalledWith('login', { method: 'google' }, [
        'posthog',
      ]);
      // The hosted return sets only HttpOnly cookies; without this hint the
      // returning load never checks identity and shows sign-in again.
      expect(mocks.syncLoginStorage).toHaveBeenCalledWith(true);
    }
  );

  it('preserves the original browser destination through proxy SSO', async () => {
    window.location.href = 'https://localhost:3003/app/login';
    mocks.location.state = {
      originalLocation: {
        state: null,
        key: '',
        query: { referral_code: 'original-invite' },
        pathname: '/app/doc/document-id',
        search: '?referral_code=original-invite',
        hash: '#comment',
      },
    };

    await useSsoLogin({ signupMode: true })('google');

    const redirect = new URL(window.location.href);
    expect(redirect.searchParams.get('original_url')).toBe(
      'https://localhost:3003/app/doc/document-id?referral_code=original-invite#comment'
    );
    expect(redirect.searchParams.get('referral_code')).toBe('original-invite');
    expect(mocks.track).toHaveBeenCalledWith(
      'sign_up_click',
      { method: 'google' },
      ['posthog']
    );
  });
});
