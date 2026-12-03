import type { AnalyticsProvider } from '@app/lib/analytics';
import { useAnalytics } from '@app/lib/analytics/analytics-context';
import { SERVER_HOSTS, usesLocalStackProxy } from '@core/constant/servers';
import type { RedirectLocation } from '@core/util/authRedirect';
import { syncLoginStorage } from '@core/util/cookies';
import { useLocation } from '@solidjs/router';
import { DEVELOPMENT_PROXY_PREFIX } from '../../lib/core/constant/developmentProxy';

/**
 * The hosted OAuth callback sets cookies on macro.com. A proxied browser needs
 * the session-code handoff to establish cookies locally instead. A local
 * stack's callback runs on the auth service's own port, where its cookies
 * would reach every stack on the machine, so its proxy ignores them and needs
 * the handoff too.
 */
function needsSessionCodeHandoff(authUrl: URL): boolean {
  return (
    usesLocalStackProxy() ||
    authUrl.pathname.startsWith(`${DEVELOPMENT_PROXY_PREFIX}/`)
  );
}

export function useSsoLogin(opts?: {
  signupMode?: boolean;
  /** Started on the agent signup page: a new account becomes an agent. */
  isAgent?: boolean;
}) {
  const analytics = useAnalytics();
  const location = useLocation<RedirectLocation>();

  return async (idp_name: string) => {
    // Both events are pre-redirect *intent*. The authoritative sign_up (and
    // the ad conversions) fire post-auth when the backend marks the session
    // as a freshly created account — see lib/analytics/signupCompletion.ts.
    const analyticsEvent = opts?.signupMode ? 'sign_up_click' : 'login';
    const analyticsProviders: AnalyticsProvider[] = ['posthog'];

    const authUrl = new URL(`${SERVER_HOSTS['auth-service']}/login/sso`);
    authUrl.searchParams.set('idp_name', idp_name);

    const referral_code =
      new URL(window.location.href).searchParams.get('referral_code') ??
      new URLSearchParams(location.state?.originalLocation?.search).get(
        'referral_code'
      );

    if (referral_code) authUrl.searchParams.set('referral_code', referral_code);
    if (opts?.isAgent) authUrl.searchParams.set('is_agent', 'true');

    if (needsSessionCodeHandoff(authUrl)) {
      authUrl.searchParams.set('is_mobile', 'true');
    }

    if (location.state?.originalLocation) {
      const { pathname, search, hash } = location.state.originalLocation;

      authUrl.searchParams.set(
        'original_url',
        `${window.location.origin}${pathname}${search}${hash}`
      );
    } else {
      authUrl.searchParams.set('original_url', window.location.href);
    }

    analytics.track(analyticsEvent, { method: idp_name }, analyticsProviders);

    // The hosted callback sets only HttpOnly cookies, which the app cannot
    // see, and the return load probes identity only behind the login hint.
    // Leave the hint now so that load checks the new session instead of
    // showing sign-in again; a sign-in that did not complete 401s and clears it.
    syncLoginStorage(true);
    window.location.href = authUrl.toString();
  };
}
