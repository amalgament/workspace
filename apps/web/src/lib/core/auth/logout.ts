import { clearMcpAuthAttempts } from '@app/features/settings/mcp-auth-attempt';
import { clearInviteResume } from '@app/features/settings/platform-step-up';
import { useAnalytics } from '@app/lib/analytics/analytics-context';
import { accountOrigin } from '@core/constant/brand';
import {
  clearSessionEndedMark,
  markSessionEnded,
} from './session-ended-mark';
import { SERVER_HOSTS } from '@core/constant/servers';
import { syncLoginStorage } from '@core/util/cookies';
import { clearPostLoginRedirect } from '@core/util/postLoginRedirect';
import { clearRegisteredCaches } from '@graphql-cache/lifecycle';
import { rotateCacheScope } from '@graphql-cache/scope';
import { authKeys, type UserInfoData } from '@queries/auth/user-info';
import { clearTeamCalendarQueries } from '@queries/calendar/team-cache';
import { queryClient, queryPersistence } from '@queries/client';
import {
  clearLocalDrafts,
  flushLocalDrafts,
  listLocalDrafts,
} from '@queries/email/local-drafts';
import { setEmailOutboxSession } from '@queries/email/outbox-session';
import {
  readEmailSendIntents,
  settledSendAttempt,
} from '@queries/email/send-queue';
import { resetGraphqlSoupDoneSession } from '@queries/soup/graphql/done-session';
import { clearDocumentQueryCache } from '@queries/storage/document-cache';
import { authServiceClient } from '@service-auth/client';
import {
  recordGraphqlMutationQueueCleared,
  setGraphqlSoupSessionActive,
} from '@service-storage/graphql-soup';
import { raceTimeout } from '@solid-primitives/promise';
import { createCallback } from '@solid-primitives/rootless';
import { confirmDialog } from '@ui';
import { getOwner } from 'solid-js';
import {
  beginExplicitSignOut,
  leaveThroughAccountSignOut,
} from './account-session';
import { clearComposerStorage } from './clear-composer-storage';
import { unregisterPushRegistrationsForLogout } from './push-registration-lifecycle';

const unauthenticatedUserInfo: UserInfoData = {
  id: '',
  permissions: [],
  email: '',
  name: null,
  licenseStatus: 'inactive',
  tutorialComplete: false,
  isAgent: false,
  group: null,
  hasChromeExt: false,
  authenticated: false,
  userId: '',
  hasTrialed: false,
  aiDataConsent: false,
  referralCode: '',
  createdAt: undefined,
  amalgament: undefined,
};

export function clearLocalAuthSession(
  cause: 'logout' | 'session-expired' = 'logout'
) {
  // A reload after an expiry goes straight to sign-in; a sign-out keeps its path.
  if (cause === 'session-expired') markSessionEnded();
  else clearSessionEndedMark();
  return clearRegisteredCaches(async (clearCaches) => {
    document.cookie =
      'login=false; expires=Thu, 01 Jan 1970 00:00:00 UTC; max-age=0; path=/; SameSite=Lax';
    setEmailOutboxSession(undefined);
    syncLoginStorage(false);
    clearMcpAuthAttempts();
    clearDocumentQueryCache(queryClient);
    clearTeamCalendarQueries();
    // Start every wipe before waiting, including stores not hydrated this session.
    const results = await Promise.allSettled([
      // Reads the queue before the cache wipe below deletes it.
      recordGraphqlMutationQueueCleared(cause),
      Promise.resolve().then(clearComposerStorage),
      // Publishing a signed-out query can retire the physical cache host.
      // Keep that publication behind its write drain and storage cleanup.
      (async () => {
        try {
          await clearCaches();
        } finally {
          await queryPersistence.clear();
        }
      })(),
      clearLocalDrafts(),
    ]);
    if (results.some((result) => result.status === 'rejected')) {
      await rotateCacheScope();
    }
    // Only after the wipes: clearing the cache needs its registered host.
    setGraphqlSoupSessionActive(false);
    resetGraphqlSoupDoneSession();
    queryClient.setQueryData(
      authKeys.userInfo.queryKey,
      unauthenticatedUserInfo
    );
  });
}

export function useLogout() {
  const analytics = useAnalytics();
  const owner = getOwner();

  return createCallback(async () => {
    let warning: string | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const inspectDrafts = async () => {
        await flushLocalDrafts();
        const [drafts, sends] = await Promise.all([
          listLocalDrafts(),
          readEmailSendIntents(),
        ]);
        return { drafts, sends };
      };
      const { drafts, sends } = await Promise.race([
        inspectDrafts(),
        new Promise<never>((_, reject) => {
          timer = setTimeout(
            () => reject(new Error('Draft storage timed out')),
            3000
          );
        }),
      ]);
      const unsynced = drafts.filter((draft) => draft.status !== 'synced');
      if (unsynced.length)
        warning = `${unsynced.length} draft(s) have changes saved only on this device. Signing out removes those changes and their pending attachments.`;
      if (sends.some((send) => settledSendAttempt(send)?.status !== 'SENT'))
        warning = [
          warning,
          'Pending sends remain saved for this account and resume when you sign in again. Sends already accepted by the server may still be delivered; signing out does not cancel them.',
        ]
          .filter(Boolean)
          .join(' ');
    } catch {
      warning =
        'Draft storage could not be checked. Signing out removes unsubmitted drafts and their pending attachments. Approved sends stay saved for this account; sends already accepted by the server may still be delivered.';
    } finally {
      clearTimeout(timer);
    }
    if (
      warning &&
      !(await confirmDialog(
        {
          title: 'Sign out and remove local drafts?',
          body: warning,
          confirmLabel: 'Sign out',
        },
        { owner }
      ))
    )
      return;
    beginExplicitSignOut();
    clearPostLoginRedirect();
    clearInviteResume();
    // Must run before the session is torn down — the unregister call is
    // authenticated. Time-boxed so a hung request can't block logout.
    await raceTimeout(unregisterPushRegistrationsForLogout(), 3000);
    await Promise.all([clearLocalAuthSession(), authServiceClient.logout()]);
    analytics.track('sign_out');
    analytics.reset();

    // Signed in through the account site: end its session too, or its root
    // would launch this workspace again at once. It lands on its sign-in page.
    const account = accountOrigin();
    if (account) {
      leaveThroughAccountSignOut(account);
      return;
    }
    window.location.href = SERVER_HOSTS['auth-logout'];
  });
}
