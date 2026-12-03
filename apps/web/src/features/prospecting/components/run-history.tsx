import { formatLocale, t } from '@app/lib/i18n';
import type {
  ProspectingLimits,
  ProspectingRun,
} from '@queries/prospecting/prospecting';
import { For, Show } from 'solid-js';
import {
  creditsToDollars,
  formatUsd,
  microsToDollars,
  runActionKey,
} from '../core/display';
import { stoppedMessageKey } from '../core/lists';

const money = (dollars: number) => formatUsd(dollars, formatLocale());

function when(iso: string) {
  return new Intl.DateTimeFormat(formatLocale(), {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(iso));
}

/** What a run charged, or why it shows no charge yet. */
function chargeLabel(run: ProspectingRun) {
  if (run.chargedMinor != null)
    return money(creditsToDollars(run.chargedMinor));
  if (run.status === 'failed') return t('prospecting.runNotCharged');
  return t('prospecting.runSettling');
}

/** Runs, newest first: when, which list, what it did, and what it charged. */
export function RunHistory(props: {
  runs: ProspectingRun[];
  listName: (listId: string) => string | undefined;
  onOpenList: (listId: string) => void;
}) {
  return (
    <Show
      when={props.runs.length > 0}
      fallback={
        <p class="px-4 py-6 text-sm text-ink-muted">
          {t('prospecting.runsEmpty')}
        </p>
      }
    >
      <ul class="flex flex-col" aria-label={t('prospecting.runHistory')}>
        <For each={props.runs}>
          {(run) => (
            <li class="flex min-h-12 items-center gap-3 border-b border-edge-muted px-4 py-2 text-sm touch:min-h-[44px]">
              <div class="flex min-w-0 flex-1 flex-col">
                <span class="flex min-w-0 items-center gap-2">
                  <button
                    type="button"
                    class="truncate font-medium text-ink not-touch:hover:underline"
                    onClick={() => props.onOpenList(run.listId)}
                  >
                    {props.listName(run.listId) ?? t(runActionKey(run.action))}
                  </button>
                  <span class="shrink-0 text-ink-muted">
                    {t(runActionKey(run.action))}
                  </span>
                </span>
                <span class="truncate text-xs text-ink-muted">
                  {when(run.startedAt)}
                  {' · '}
                  {t('prospecting.runAdded', { count: run.added })}
                  <Show when={run.stopped}>
                    {(stopped) => <> · {t(stoppedMessageKey(stopped()))}</>}
                  </Show>
                </span>
              </div>
              <span class="shrink-0 tabular-nums text-ink">
                {chargeLabel(run)}
              </span>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

/** The spending limits page: the fixed caps and today's charges. */
export function LimitsPanel(props: { limits: ProspectingLimits }) {
  const run = () => money(microsToDollars(props.limits.runMicros));
  const day = () => money(microsToDollars(props.limits.dayMicros));
  return (
    <section class="mx-auto flex w-full max-w-xl flex-col gap-3 px-6 py-8 text-sm">
      <h2 class="text-base font-semibold text-ink">
        {t('prospecting.limitsTitle')}
      </h2>
      <p class="text-ink-muted">
        {t('prospecting.limitsBody', { run: run(), day: day() })}
      </p>
      <p class="font-medium text-ink" data-testid="prospecting-today">
        {t('prospecting.limitsToday', {
          today: money(creditsToDollars(props.limits.chargedTodayMinor)),
          day: day(),
        })}
      </p>
    </section>
  );
}
