/**
 * @vitest-environment jsdom
 */

import { DEFAULT_ROUTE } from '@app/constants/defaultRoute';
import { ThrownResultError } from '@core/util/result';
import { QueryClientProvider } from '@tanstack/solid-query';
import type { JSX } from 'solid-js';
import { render } from 'solid-js/web';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  clearLocalAuthSession: vi.fn(),
  confirmSessionExpired: vi.fn(),
  fetchUserInfo: vi.fn(),
  hasLoginCookie: true,
  navigate: vi.fn(),
  setRouterSearch: (_value: string) => {},
}));

vi.mock('@app/features/paywall/use-checkout-completion-listener', () => ({
  useCheckoutCompletionListener: () => () => false,
}));

vi.mock('@core/auth/logout', () => ({
  clearLocalAuthSession: mocks.clearLocalAuthSession,
}));

vi.mock('@core/util/cookies', () => ({
  hasLoginCookie: () => mocks.hasLoginCookie,
}));

vi.mock('@core/util/fetchWithToken', () => ({
  confirmSessionExpired: mocks.confirmSessionExpired,
}));

// A single client instance shared with the component under test: the
// SessionExpiredRedirect confirm path reads the refetched query error straight
// off this client, so the mock must hand both sides the same cache.
vi.mock('@queries/client', async () => {
  const { QueryClient } = await import('@tanstack/solid-query');
  return {
    queryClient: new QueryClient({
      defaultOptions: { queries: { retry: false } },
    }),
  };
});

// Thin re-implementation of the user-info query over the mocked client, so the
// test controls fetch outcomes while keeping real query semantics (error
// state, invalidation-triggered refetches).
vi.mock('@queries/auth/user-info', async () => {
  const { useQuery } = await import('@tanstack/solid-query');
  const { queryClient } = await import('@queries/client');
  const authKeys = { userInfo: { queryKey: ['auth', 'userInfo'] } };
  return {
    authKeys,
    invalidateUserInfo: () =>
      queryClient.invalidateQueries({ queryKey: authKeys.userInfo.queryKey }),
    useUserInfoQuery: () =>
      useQuery(() => ({
        queryKey: authKeys.userInfo.queryKey,
        queryFn: mocks.fetchUserInfo,
        networkMode: 'always',
      })),
  };
});

vi.mock('@solidjs/router', async () => {
  const { createSignal } = await import('solid-js');
  const [search, setSearch] = createSignal('');
  mocks.setRouterSearch = setSearch;
  return {
    Navigate: (props: { href: string }) => {
      mocks.navigate(props.href, { replace: true });
      return null;
    },
    useSearchParams: () => [
      {
        get upgrade() {
          return new URLSearchParams(search()).get('upgrade');
        },
      },
      () => {},
    ],
  };
});

vi.mock('@ui', () => ({
  Button: (props: { children: JSX.Element; onClick?: () => void }) => (
    <button onClick={props.onClick}>{props.children}</button>
  ),
}));

vi.mock('@channel/queries/prefetch-channel-target', () => ({
  prefetchChannelTarget: vi.fn(async () => {}),
}));

import { setPendingNotificationNavigationId } from '@notifications/notification-navigation-intent';
import { endNotificationOpen } from '@notifications/notification-open-trace';
import { queryClient } from '@queries/client';
import { BasePathComponent } from './BasePath';

const UNAUTHORIZED_ERROR = () =>
  new ThrownResultError([
    { code: 'UNAUTHORIZED', message: 'Unauthorized access' },
  ]);

const SERVER_ERROR = () =>
  new ThrownResultError([
    { code: 'SERVER_ERROR', message: 'Internal server error' },
  ]);

let dispose: (() => void) | undefined;

function renderRoute(): HTMLElement {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const disposeRender = render(
    () => (
      <QueryClientProvider client={queryClient}>
        <BasePathComponent />
      </QueryClientProvider>
    ),
    container
  );
  dispose = () => {
    disposeRender();
    container.remove();
  };
  return container;
}

/** Lets in-flight query/resource promises settle before negative assertions. */
function flush() {
  return new Promise((resolve) => setTimeout(resolve, 25));
}

beforeEach(() => {
  mocks.hasLoginCookie = true;
  mocks.setRouterSearch('');
  mocks.navigate.mockReset();
  mocks.fetchUserInfo.mockReset();
  mocks.confirmSessionExpired.mockReset();
  mocks.clearLocalAuthSession.mockReset();
  mocks.clearLocalAuthSession.mockResolvedValue(undefined);
  sessionStorage.clear();
  localStorage.clear();
  queryClient.clear();
  window.history.replaceState({}, '', '/app/');
});

afterEach(() => {
  vi.unstubAllGlobals();
  dispose?.();
  dispose = undefined;
  setPendingNotificationNavigationId(undefined);
  endNotificationOpen('test_complete');
});

describe('BasePathComponent', () => {
  it('keeps browser query forwarding unchanged', async () => {
    window.history.replaceState({}, '', '/app/?subscriptionSuccess=true');
    mocks.fetchUserInfo.mockResolvedValue({ authenticated: true });

    renderRoute();

    await vi.waitFor(() => {
      expect(mocks.navigate).toHaveBeenCalledWith(
        `${DEFAULT_ROUTE}?subscriptionSuccess=true`,
        { replace: true }
      );
    });
  });

  it('redirects an authenticated session to the default route', async () => {
    mocks.fetchUserInfo.mockResolvedValue({ authenticated: true });

    renderRoute();

    await vi.waitFor(() => {
      expect(mocks.navigate).toHaveBeenCalledWith(DEFAULT_ROUTE, {
        replace: true,
      });
    });
  });

  it('redirects a session without a login cookie to welcome', async () => {
    mocks.hasLoginCookie = false;
    mocks.fetchUserInfo.mockResolvedValue({ authenticated: false });

    renderRoute();

    await vi.waitFor(() => {
      expect(mocks.navigate).toHaveBeenCalledWith('/welcome', {
        replace: true,
      });
    });
    expect(mocks.confirmSessionExpired).not.toHaveBeenCalled();
  });

  it('clears the session and loads welcome as a new page on a confirmed expiry', async () => {
    const replace = vi.fn();
    vi.stubGlobal(
      'location',
      Object.assign(new URL('https://macro.com/app/?referral_code=invite'), {
        replace,
      })
    );
    mocks.fetchUserInfo.mockRejectedValue(UNAUTHORIZED_ERROR());
    mocks.confirmSessionExpired.mockResolvedValue(true);

    renderRoute();

    await vi.waitFor(() => {
      expect(mocks.clearLocalAuthSession).toHaveBeenCalled();
      expect(replace).toHaveBeenCalledWith('/app/welcome?referral_code=invite');
    });
  });

  // As clearLocalAuthSession does: the login hint goes first and the
  // signed-out user info last, which unmounts the redirect before it resolves.
  const signedOutClear = async () => {
    mocks.hasLoginCookie = false;
    await Promise.resolve();
    queryClient.setQueryData(['auth', 'userInfo'], {
      authenticated: false,
      id: '',
    });
  };

  it('loads welcome as a new page even when the clear unmounts the redirect', async () => {
    const replace = vi.fn();
    vi.stubGlobal(
      'location',
      Object.assign(new URL('https://macro.com/app/?referral_code=invite'), {
        replace,
      })
    );
    mocks.clearLocalAuthSession.mockImplementation(signedOutClear);
    mocks.fetchUserInfo.mockRejectedValue(UNAUTHORIZED_ERROR());
    mocks.confirmSessionExpired.mockResolvedValue(true);

    renderRoute();

    await vi.waitFor(() => {
      expect(replace).toHaveBeenCalledWith('/app/welcome?referral_code=invite');
    });
  });

  it('keeps a cookie-backed session off welcome when the confirm refresh fails transiently', async () => {
    // A latched refresh failure surfaced UNAUTHORIZED, but the confirming
    // refresh says the session is alive — and the user-info refetch then hits
    // a transient server failure. The query settles into a non-UNAUTHORIZED
    // error: "unknown", not "unauthenticated".
    mocks.fetchUserInfo
      .mockRejectedValueOnce(UNAUTHORIZED_ERROR())
      .mockRejectedValue(SERVER_ERROR());
    mocks.confirmSessionExpired.mockResolvedValue(false);

    const container = renderRoute();

    await vi.waitFor(() => {
      expect(mocks.confirmSessionExpired).toHaveBeenCalled();
      expect(mocks.fetchUserInfo).toHaveBeenCalledTimes(2);
    });
    await flush();

    // The local session survives and the unknown state renders nothing
    // instead of bouncing a possibly-valid session to login.
    expect(mocks.clearLocalAuthSession).not.toHaveBeenCalled();
    expect(mocks.navigate).not.toHaveBeenCalled();
    expect(container.textContent).toBe('');
  });

  it('enters the app with a cached identity when its refresh fails', async () => {
    mocks.fetchUserInfo.mockRejectedValue(SERVER_ERROR());
    queryClient.setQueryData(['auth', 'userInfo'], { authenticated: true });

    const container = renderRoute();

    await vi.waitFor(() => {
      expect(mocks.navigate).toHaveBeenCalledWith(DEFAULT_ROUTE, {
        replace: true,
      });
    });
    await flush();

    expect(container.textContent).not.toContain('Unable to connect.');
  });
});
