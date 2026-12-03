import { formatLocale, t } from '@app/lib/i18n';
import type {
  WorkerWebhook as Webhook,
  WebhookDeliveryOutcome,
  WebhookDeliveryRecord,
  WebhookRecordOutcome,
} from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { For, Show } from 'solid-js';
import { match } from 'ts-pattern';

function outcomeText(outcome: WebhookDeliveryOutcome): string {
  return match(outcome)
    .with('accepted', () => t('workers.webhookOutcomeAccepted'))
    .with('paused', () => t('workers.webhookOutcomePaused'))
    .with('not_approved', () => t('workers.webhookOutcomeNotApproved'))
    .with('refused', () => t('workers.webhookOutcomeRefused'))
    .with('rate_limited', () => t('workers.webhookOutcomeRateLimited'))
    .exhaustive();
}

function recordText(outcome: WebhookRecordOutcome): string {
  return match(outcome)
    .with('queued', 'starting', () => t('workers.webhookRecordWaiting'))
    .with('accepted', () => t('workers.webhookRecordReceived'))
    .with('not_started', () => t('workers.webhookRecordNotStarted'))
    .with('withdrawn', () => t('workers.webhookRecordWithdrawn'))
    .with('duplicate', () => t('workers.webhookRecordDuplicate'))
    .with('not_approved', () => t('workers.webhookRecordNotApproved'))
    .with('paused', () => t('workers.webhookRecordPaused'))
    .with('refused', () => t('workers.webhookRecordRefused'))
    .exhaustive();
}

function when(at: string): string {
  return new Date(at).toLocaleString(formatLocale(), {
    dateStyle: 'medium',
    timeStyle: 'short',
  });
}

function lastCall(webhook: Webhook): string {
  if (!webhook.lastDeliveryAt) return t('workers.webhookNoCalls');
  const at = when(webhook.lastDeliveryAt);
  const outcome = webhook.lastDeliveryOutcome;
  return outcome
    ? t('workers.webhookLastCallOutcome', {
        when: at,
        outcome: outcomeText(outcome),
      })
    : t('workers.webhookLastCall', { when: at });
}

/**
 * The address another app sends updates to (internally the worker's
 * webhook): get one, copy it (shown once, right
 * after turning it on or getting a new one), get a new one, or turn it off,
 * with when it was last called and what came of it. Only the owner and the
 * team's admins see it; the AI never turns it on or sees the address.
 */
export function WorkerWebhook(props: {
  /** The app's name, which the title names. */
  name: string;
  webhook: Webhook | null;
  /** The last updates received, newest first. */
  recent: WebhookDeliveryRecord[];
  /** The full address, only right after it was made. */
  shownUrl: string | undefined;
  busy: boolean;
  failed: boolean;
  onEnable: () => void;
  onRotate: () => void;
  onDisable: () => void;
  onCopy: (url: string) => void;
  onDone: () => void;
}) {
  return (
    <section
      class="flex w-full flex-col gap-2 rounded-lg border border-edge-muted bg-surface p-4 text-sm"
      aria-label={t('workers.webhookTitle', { name: props.name })}
      data-testid="worker-webhook"
    >
      <h2 class="font-medium text-ink">
        {t('workers.webhookTitle', { name: props.name })}
      </h2>
      <p class="text-ink-muted">{t('workers.webhookHint')}</p>
      <Show when={props.shownUrl}>
        {(url) => (
          <div
            class="flex flex-col gap-2 rounded-md border border-edge-muted p-3"
            data-testid="webhook-once"
          >
            <p class="text-ink">{t('workers.webhookShowOnce')}</p>
            <code
              class="break-all rounded bg-canvas-base px-2 py-1 text-xs text-ink"
              data-testid="webhook-url"
            >
              {url()}
            </code>
            <div class="flex justify-end gap-2">
              <Button variant="ghost" size="sm" onClick={() => props.onDone()}>
                {t('workers.webhookDone')}
              </Button>
              <Button
                variant="primary"
                size="sm"
                onClick={() => props.onCopy(url())}
              >
                {t('workers.webhookCopy')}
              </Button>
            </div>
          </div>
        )}
      </Show>
      <Show
        when={props.webhook}
        fallback={
          <div class="flex items-center justify-between gap-2">
            <span class="text-ink-muted">{t('workers.webhookOff')}</span>
            <Button
              variant="secondary"
              size="sm"
              disabled={props.busy}
              onClick={() => props.onEnable()}
            >
              {t('workers.webhookEnable')}
            </Button>
          </div>
        }
      >
        {(webhook) => (
          <div class="flex flex-col gap-2">
            <p class="text-ink">
              {t('workers.webhookDisplayId', { id: webhook().displayId })}
            </p>
            <p class="text-ink-muted" data-testid="webhook-last-call">
              {lastCall(webhook())}
            </p>
            <div class="flex justify-end gap-2">
              <Button
                variant="ghost"
                size="sm"
                disabled={props.busy}
                onClick={() => props.onDisable()}
              >
                {t('workers.webhookDisable')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={props.busy}
                onClick={() => props.onRotate()}
              >
                {t('workers.webhookRotate')}
              </Button>
            </div>
          </div>
        )}
      </Show>
      <Show when={props.recent.length > 0}>
        <div class="flex flex-col gap-1" data-testid="webhook-recent">
          <h3 class="text-ink">{t('workers.webhookRecentTitle')}</h3>
          <ul class="flex flex-col gap-1">
            <For each={props.recent}>
              {(record) => (
                <li class="flex flex-wrap justify-between gap-2 text-ink-muted">
                  <span>{when(record.receivedAt)}</span>
                  <span>
                    {t('workers.webhookRecordSize', {
                      count: record.sizeBytes,
                    })}
                  </span>
                  <span class="text-ink">{recordText(record.outcome)}</span>
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>
      <Show when={props.failed}>
        <p role="alert" class="text-failure">
          {t('workers.webhookFailed')}
        </p>
      </Show>
    </section>
  );
}
