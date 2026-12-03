import { ROUTER_BASE } from '@app/constants/routerBase';
import { explicitSignOutStarted } from '@core/auth/account-session';
import { clearLocalAuthSession } from '@core/auth/logout';
import { accountOrigin } from '@core/constant/brand';
import { confirmSessionExpired } from '@core/util/fetchWithToken';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import { thrownResultErrorHasCode } from '@core/util/result';
import { authKeys, invalidateUserInfo } from '@queries/auth/user-info';
import { queryClient } from '@queries/client';
import { Navigate } from '@solidjs/router';
import { createResource, Show } from 'solid-js';
import { match } from 'ts-pattern';
import {
  accountSignInUrl,
  decideExpiredSession,
  decidePlatformSessionEnded,
  type ExpiredSessionAction,
  type RefreshOutcome,
  readSignInAttempt,
  recordSignInAttempt,
  returnPathWorthKeeping,
} from './session-expired-sign-in';
import { hasUnsavedWork } from './unsaved-work';

export function getCurrentQueryString() {
  const params = new URLSearchParams(window.location.search);
  return params.toString().length > 0 ? `?${params.toString()}` : '';
}

function clearSession() {
  return clearLocalAuthSession('session-expired').catch((error) => {
    console.error('Failed to clear local auth session', error);
  });
}

/**
 * Leave for the account site's sign-in, keeping the page to come back to in
 * this tab and marking the attempt so a sign-in that returns signed out is
 * not repeated.
 */
async function leaveForSignIn(url: string) {
  if (returnPathWorthKeeping(window.location.pathname)) {
    setPostLoginRedirect(window.location.href);
  }
  recordSignInAttempt(Date.now());
  await clearSession();
  window.location.replace(url);
}

async function offerSignIn(url: string) {
  const [{ toast }, { t }] = await Promise.all([
    import('@core/component/Toast/Toast'),
    import('@app/lib/i18n'),
  ]);
  // A persistent prompt: never leave by itself while work is open.
  toast.custom(
    {
      title: t('common.sessionEnded'),
      content: () => <span>{t('common.sessionEndedSaveFirst')}</span>,
      dismissLabel: t('common.notNow'),
      actions: [
        {
          label: t('common.signInAgain'),
          variant: 'primary',
          onClick: () =>
            fireAndForget(leaveForSignIn(url), 'session-expired-sign-in'),
        },
      ],
    },
    { persistent: true }
  );
}

/** Why AI stopped, with sign-in left to the person. */
async function showSessionEnded(url: string | undefined) {
  const [{ toast }, { t }] = await Promise.all([
    import('@core/component/Toast/Toast'),
    import('@app/lib/i18n'),
  ]);
  toast.custom(
    {
      title: t('common.sessionEnded'),
      content: () => <span>{t('common.sessionEndedSignIn')}</span>,
      dismissLabel: t('common.notNow'),
      actions: url
        ? [
            {
              label: t('common.signInAgain'),
              variant: 'primary',
              onClick: () =>
                fireAndForget(leaveForSignIn(url), 'session-expired-sign-in'),
            },
          ]
        : [],
    },
    { persistent: true }
  );
}

/**
 * The platform refused AI because this person's session there ended
 * (`ai_session_ended`). The workspace session must not outlive it, so this
 * leaves for the account site's sign-in exactly as an expired workspace
 * session does: the page is kept for after sign-in, open work gets a prompt
 * instead, and a sign-in that came back still ended is not repeated.
 */
export async function leaveAfterPlatformSessionEnded(): Promise<void> {
  const origin = accountOrigin();
  const decision = decidePlatformSessionEnded({
    accountOrigin: origin,
    lastSignInAt: readSignInAttempt(),
    now: Date.now(),
    unsavedWork: origin !== undefined ? await hasUnsavedWork() : false,
  });
  await match(decision)
    .with({ kind: 'account' }, ({ url }) => leaveForSignIn(url))
    .with({ kind: 'prompt' }, ({ url }) => offerSignIn(url))
    .with({ kind: 'notice' }, () =>
      showSessionEnded(origin ? accountSignInUrl(origin) : undefined)
    )
    .exhaustive();
}

/**
 * Handles a session the server rejected, after confirming it with a fresh
 * refresh. With an account site (`VITE_ACCOUNT_ORIGIN`) it sends the person
 * there to sign in and brings them back to this page; without one it loads
 * the workspace's own /welcome. The base path and the app chrome render it on
 * a stale login.
 */
export function SessionExpiredRedirect() {
  const welcome = () => `/welcome${getCurrentQueryString()}`;
  // The UNAUTHORIZED that got us here can come from a latched refresh failure
  // without the server ever being consulted, so confirm with a fresh refresh
  // before destroying local session state. If the session turns out to be
  // alive, refetch user-info instead and only treat a repeat 401 as real.
  const [action] = createResource(
    async (): Promise<ExpiredSessionAction['kind']> => {
      let outcome: RefreshOutcome = 'expired';
      if (!(await confirmSessionExpired())) {
        await invalidateUserInfo();
        const stillUnauthorized = thrownResultErrorHasCode(
          queryClient.getQueryState(authKeys.userInfo.queryKey)?.error,
          'UNAUTHORIZED'
        );
        if (!stillUnauthorized) outcome = 'alive';
      }
      const origin = accountOrigin();
      const decision = decideExpiredSession({
        outcome,
        accountOrigin: origin,
        path: window.location.pathname,
        lastSignInAt: readSignInAttempt(),
        now: Date.now(),
        signingOut: explicitSignOutStarted(),
        unsavedWork:
          outcome === 'expired' && origin !== undefined
            ? await hasUnsavedWork()
            : false,
      });
      await match(decision)
        .with({ kind: 'none' }, () => {})
        .with({ kind: 'welcome' }, async () => {
          const destination = welcome();
          await clearSession();
          // End this document, as sign-out does: the cleared email draft
          // session can never reopen in it, so signing back in here would
          // leave email locked. The clear can unmount this component, so this
          // cannot wait for an effect.
          window.location.replace(`${ROUTER_BASE}${destination}`);
        })
        // Signed out where the person is; the app chrome shows its sign-in
        // banner.
        .with({ kind: 'stay' }, () => clearSession())
        .with({ kind: 'prompt' }, ({ url }) => offerSignIn(url))
        .with({ kind: 'account' }, ({ url }) => leaveForSignIn(url))
        .exhaustive();
      return decision.kind;
    }
  );

  return (
    <Show when={action() === 'welcome'}>
      <Navigate href={welcome()} />
    </Show>
  );
}
