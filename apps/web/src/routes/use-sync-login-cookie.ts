import { clearSignInAttempt } from '@components/app/session-expired-sign-in';
import {
  clearSessionEndedMark,
  markSessionEnded,
} from '@core/auth/session-ended-mark';
import { onSessionRejected } from '@core/auth/session-refresh';
import {
  getLoginCookieOptions,
  hasLoginCookie,
  syncLoginStorage,
  updateCookie,
} from '@core/util/cookies';
import { fireAndForget } from '@core/util/fireAndForget';
import { thrownResultErrorHasCode } from '@core/util/result';
import {
  authKeys,
  invalidateUserInfo,
  useUserInfoQuery,
} from '@queries/auth/user-info';
import { queryClient } from '@queries/client';
import { setEmailOutboxSession } from '@queries/email/outbox-session';
import { setGraphqlSoupSessionActive } from '@service-storage/graphql-soup';
import { createEffect, on, onCleanup } from 'solid-js';

/**
 * A request's refresh was definitively rejected while the app still believes
 * it is signed in: recheck identity so the expired-session handling runs,
 * instead of every page failing quietly. Anonymous visitors (no login hint)
 * and an identity already known to be rejected are left alone.
 */
function recheckIdentityAfterRejection() {
  if (!hasLoginCookie()) return;
  const error = queryClient.getQueryState(authKeys.userInfo.queryKey)?.error;
  if (thrownResultErrorHasCode(error, 'UNAUTHORIZED')) return;
  fireAndForget(invalidateUserInfo(), 'session-rejected-recheck');
}

/** Keep session clients and login hints in sync with definitive auth results. */
export function useSyncLoginCookie() {
  const query = useUserInfoQuery();

  onCleanup(onSessionRejected(recheckIdentityAfterRejection));

  createEffect(
    on(
      () => {
        // A 401 wins over retained identity from a previous successful fetch.
        if (thrownResultErrorHasCode(query.error, 'UNAUTHORIZED')) return false;
        // Loading and transient failures must preserve offline session state.
        if (!query.isSuccess) return undefined;
        return query.data.authenticated ? query.data.id : false;
      },
      (accountId) => {
        if (accountId === undefined) return;
        const authenticated = accountId !== false;
        // A signed-in session the server rejected: the login hint is cleared
        // below, so remember the expiry for the next page load.
        if (
          !authenticated &&
          hasLoginCookie() &&
          thrownResultErrorHasCode(query.error, 'UNAUTHORIZED')
        ) {
          markSessionEnded();
        }
        const { value, ...options } = getLoginCookieOptions(authenticated);
        updateCookie('login', value, options);
        syncLoginStorage(authenticated);
        setGraphqlSoupSessionActive(authenticated);
        setEmailOutboxSession(accountId || undefined);
        // A confirmed sign-in ends the expired-session loop guard.
        if (authenticated) {
          clearSignInAttempt();
          clearSessionEndedMark();
        }
      }
    )
  );
}
