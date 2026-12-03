import { t } from '@app/lib/i18n';
import {
  isAiPaymentDenyCode,
  isAiUsageLimitError,
} from '@app/lib/service-clients/ai-usage-limit';
import { toast } from '@core/component/Toast/Toast';
import { useAiUsageLimitState } from '@core/constant/AiUsageLimitState';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import type { QueryClient } from '@tanstack/solid-query';

/**
 * What a refusal that paying does not lift says; nothing is sold for it. A
 * code this client does not know is never assumed to be about money.
 */
function refusalNotice(reason: string): string {
  if (reason === 'ai_support_no_budget') return t('common.aiSupportNoBudget');
  if (reason === 'ai_platform_not_linked') {
    return t('common.aiPlatformNotLinked');
  }
  return t('common.aiCouldNotStart');
}

/** Loaded on demand: the sign-in redirect is rare and not startup code. */
async function leaveAfterSessionEnded() {
  const { leaveAfterPlatformSessionEnded } = await import(
    '@components/app/SessionExpiredRedirect'
  );
  await leaveAfterPlatformSessionEnded();
}

function findAiUsageLimit(error: unknown) {
  const errors = error instanceof ThrownResultError ? error.errors : error;
  if (Array.isArray(errors)) return errors.find(isAiUsageLimitError);
  return isAiUsageLimitError(errors) ? errors : undefined;
}

/** Present a typed AI refusal at a user-action boundary. Other errors stay local. */
export function handleAiUsageLimitError(error: unknown): boolean {
  const limit = findAiUsageLimit(error);
  if (!limit) return false;
  showAiUsageLimit(limit.reason);
  return true;
}

/** Whether `error` carries an AI refusal that paying lifts. */
export function isAiPaymentRefusal(error: unknown): boolean {
  return isAiPaymentDenyCode(findAiUsageLimit(error)?.reason);
}

/**
 * Live chat tools report a reason code rather than an HTTP response. Only a
 * refusal that paying lifts opens the buy dialog. An ended platform session
 * sends the person to sign in again, as an expired workspace session does.
 */
export function showAiUsageLimit(reason: string): void {
  if (isAiPaymentDenyCode(reason)) {
    useAiUsageLimitState().showUsageLimit(reason);
    return;
  }
  if (reason === 'ai_session_ended') {
    fireAndForget(leaveAfterSessionEnded(), 'ai-session-ended');
    return;
  }
  toast.alert(refusalNotice(reason));
}

/** Observe completed action failures, leaving background queries alone. */
export function observeAiUsageLimitMutations(client: QueryClient) {
  return client.getMutationCache().subscribe((event) => {
    if (event.type === 'updated' && event.action.type === 'error') {
      handleAiUsageLimitError(event.action.error);
    }
  });
}
