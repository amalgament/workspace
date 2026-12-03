import { t } from '@app/lib/i18n';
import { useUserId } from '@core/context/user';
import XIcon from '@icon/system/regular/x.svg';
import { useSkippedAiWorkQuery } from '@queries/ai/skipped-work';
import { useAccountBillingUrl } from '@queries/team/account-billing';
import { Button, cn } from '@ui';
import { createSignal, type JSX, Show } from 'solid-js';
import { match } from 'ts-pattern';
import { aiIsOff, isSnoozed, type SkippedNoticeKind, snooze } from './core';

function noticeText(kind: SkippedNoticeKind) {
  return match(kind)
    .with('calls', () => t('aiSkipped.noticeCalls'))
    .with('inbox', () => t('aiSkipped.noticeInbox'))
    .with('profile', () => t('aiSkipped.noticeProfile'))
    .with('projections', () => t('aiSkipped.noticeProjections'))
    .exhaustive();
}

/**
 * Open this business's billing tab on the account site, where its credits
 * are bought.
 */
export function openAccountBilling(url: string) {
  window.open(url, '_blank', 'noopener');
}

/**
 * A quiet line where AI would have acted had the organization had credits,
 * with a button to add them when this person may (see `useAccountBillingUrl`).
 * Dismissing hides it for a week for this person.
 * `fallback` renders while AI is on (credits, or not paid from credits); a
 * dismissed notice renders nothing.
 */
export function AiSkippedNotice(props: {
  kind: SkippedNoticeKind;
  fallback?: JSX.Element;
  /** Placement classes, applied only while the notice shows. */
  class?: string;
}) {
  const work = useSkippedAiWorkQuery();
  const userId = useUserId();
  const billingUrl = useAccountBillingUrl();
  const [dismissed, setDismissed] = createSignal(false);
  const off = () => aiIsOff(work.isSuccess ? work.data : undefined);
  const hidden = () => {
    const id = userId();
    return (
      dismissed() || (id !== undefined && isSnoozed(id, props.kind, Date.now()))
    );
  };

  return (
    <Show when={off()} fallback={props.fallback}>
      <Show when={!hidden()}>
        <div
          role="status"
          class={cn(
            'flex items-center gap-2 rounded-lg border border-edge-muted px-3 py-2 text-sm text-ink-muted',
            props.class
          )}
        >
          <span class="min-w-0 flex-1 text-pretty">
            {noticeText(props.kind)}
          </span>
          <Show when={billingUrl()}>
            {(url) => (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => openAccountBilling(url())}
              >
                {t('aiSkipped.addCredits')}
              </Button>
            )}
          </Show>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t('aiSkipped.hideForAWeek')}
            onClick={() => {
              const id = userId();
              if (id !== undefined) snooze(id, props.kind, Date.now());
              setDismissed(true);
            }}
          >
            <XIcon class="size-3.5" aria-hidden="true" />
          </Button>
        </div>
      </Show>
    </Show>
  );
}
