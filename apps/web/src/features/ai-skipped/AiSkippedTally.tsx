import { formatLocale, t } from '@app/lib/i18n';
import { useSkippedAiWorkQuery } from '@queries/ai/skipped-work';
import { useAccountBillingUrl } from '@queries/team/account-billing';
import { Button } from '@ui';
import { Show } from 'solid-js';
import { match } from 'ts-pattern';
import { openAccountBilling } from './AiSkippedNotice';
import { type TallyFeature, tallyEntries } from './core';

function phrase(feature: TallyFeature, count: number) {
  return match(feature)
    .with('call_summary', () => t('aiSkipped.callSummary', { count }))
    .with('email_focus', () => t('aiSkipped.emailFocus', { count }))
    .with('chat_rename', () => t('aiSkipped.chatRename', { count }))
    .with('ai_projection', () => t('aiSkipped.aiProjection', { count }))
    .with('task_dedup', () => t('aiSkipped.taskDedup', { count }))
    .with('dictation', () => t('aiSkipped.dictation', { count }))
    .with('agent_mode_choice', () => t('aiSkipped.agentModeChoice', { count }))
    .with('memory', () => t('aiSkipped.memory', { count }))
    .exhaustive();
}

/**
 * What AI could have done this week had the organization had credits, built
 * from the skipped-work counts. Hidden when nothing was skipped or the
 * organization has credits.
 */
export function AiSkippedTally() {
  const work = useSkippedAiWorkQuery();
  const billingUrl = useAccountBillingUrl();
  const entries = () => tallyEntries(work.isSuccess ? work.data : undefined);
  const sentence = () =>
    t('aiSkipped.tally', {
      work: new Intl.ListFormat(formatLocale(), {
        style: 'long',
        type: 'conjunction',
      }).format(entries().map(({ feature, count }) => phrase(feature, count))),
    });

  return (
    <Show when={entries().length > 0}>
      <section class="flex flex-col gap-3 rounded-lg border border-edge-muted p-4 text-sm text-ink">
        <p class="text-pretty">
          {sentence()} {t('aiSkipped.tallyAction')}
        </p>
        <Show when={billingUrl()}>
          {(url) => (
            <div>
              <Button
                variant="primary"
                size="sm"
                onClick={() => openAccountBilling(url())}
              >
                {t('aiSkipped.addCredits')}
              </Button>
            </div>
          )}
        </Show>
      </section>
    </Show>
  );
}
