import { t } from '@app/lib/i18n';
import type { WorkerSendLimit as SendLimit } from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { createSignal, Show } from 'solid-js';

/** A whole number from 1 to `ceiling`, or null. */
export function readLimit(text: string, ceiling: number): number | null {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return value >= 1 && value <= ceiling ? value : null;
}

/**
 * How many emails and messages the worker may send through connected apps
 * in one UTC day, which its owner sets. Only the owner sees it.
 */
export function WorkerSendLimit(props: {
  sendLimit: SendLimit;
  busy: boolean;
  failed: boolean;
  saved: boolean;
  onSave: (limit: number) => void;
}) {
  const [text, setText] = createSignal(String(props.sendLimit.limit));
  const value = () => readLimit(text(), props.sendLimit.ceiling);
  const changed = () => value() !== null && value() !== props.sendLimit.limit;
  return (
    <section
      class="flex flex-col gap-2 rounded-lg border border-edge-muted bg-surface p-4 text-sm"
      aria-labelledby="worker-send-limit-heading"
    >
      <h3 id="worker-send-limit-heading" class="font-medium text-ink">
        {t('workers.sendLimitTitle')}
      </h3>
      <p class="text-ink-muted">
        {t('workers.sendLimitHelp', {
          ceiling: props.sendLimit.ceiling,
          default: props.sendLimit.default,
        })}
      </p>
      <form
        class="flex flex-wrap items-center gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          const limit = value();
          if (limit !== null && changed()) props.onSave(limit);
        }}
      >
        <input
          type="number"
          inputMode="numeric"
          min={1}
          max={props.sendLimit.ceiling}
          step={1}
          aria-label={t('workers.sendLimitLabel')}
          class="h-8 w-24 rounded-md border border-edge bg-surface px-2 text-ink"
          value={text()}
          onInput={(event) => setText(event.currentTarget.value)}
        />
        <Button
          type="submit"
          size="sm"
          variant="secondary"
          disabled={props.busy || !changed()}
        >
          {t('workers.sendLimitSave')}
        </Button>
        <Show when={props.saved && !changed()}>
          <span class="text-ink-muted">{t('workers.sendLimitSaved')}</span>
        </Show>
      </form>
      <Show when={value() === null}>
        <p class="text-failure">
          {t('workers.sendLimitInvalid', { ceiling: props.sendLimit.ceiling })}
        </p>
      </Show>
      <Show when={props.failed}>
        <p class="text-failure">{t('workers.sendLimitFailed')}</p>
      </Show>
    </section>
  );
}
