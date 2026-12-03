import { formatLocale, t } from '@app/lib/i18n';
import type { WorkerRun } from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { For, type JSX, Show } from 'solid-js';
import { match } from 'ts-pattern';
import { needsFix, type RunResult, runResult, shownValue } from '../core/runs';
import { durationLabel } from './duration-text';
import { personName } from './person-name';
import { VersionCode } from './version-code';

function resultLabel(result: RunResult): string {
  return match(result)
    .with('finished', () => t('workers.resultFinished'))
    .with('failed', () => t('workers.resultFailed'))
    .with('stopped', () => t('workers.resultStopped'))
    .with('running', () => t('workers.resultRunning'))
    .with('waiting', () => t('workers.resultWaiting'))
    .exhaustive();
}

function startedBy(run: WorkerRun): string {
  return match(run.trigger)
    .with('schedule', () => t('workers.startedBySchedule'))
    .with('event', () => t('workers.startedByEvent'))
    .with('webhook', () => t('workers.startedByWebhook'))
    .with('manual', 'app', 'mcp', () => personName(run.runAs))
    .exhaustive();
}

function when(at: string): string {
  return new Date(at).toLocaleString(formatLocale(), {
    dateStyle: 'medium',
    timeStyle: 'short',
  });
}

/** The runs as a table: When, Started by, Result, Time taken. */
export function RunHistory(props: {
  runs: WorkerRun[];
  failed: boolean;
  selected: string | undefined;
  onSelect: (runId: string) => void;
}) {
  return (
    <div class="flex min-w-0 flex-col">
      <Show when={props.failed}>
        <p role="alert" class="px-3 py-2 text-xs text-failure">
          {t('workers.runsFailed')}
        </p>
      </Show>
      <Show
        when={props.runs.length > 0}
        fallback={
          <Show when={!props.failed}>
            <p class="px-3 py-6 text-center text-sm text-ink-muted">
              {t('workers.emptyRuns')}
            </p>
          </Show>
        }
      >
        <table class="w-full table-fixed text-left text-xs">
          <thead class="text-ink-muted">
            <tr>
              <th class="px-3 py-1.5 font-medium">{t('workers.colWhen')}</th>
              <th class="px-3 py-1.5 font-medium">
                {t('workers.colStartedBy')}
              </th>
              <th class="px-3 py-1.5 font-medium">{t('workers.colResult')}</th>
              <th class="px-3 py-1.5 font-medium touch:hidden">
                {t('workers.colTimeTaken')}
              </th>
            </tr>
          </thead>
          <tbody>
            <For each={props.runs}>
              {(run) => (
                <tr
                  class="cursor-default border-t border-edge-muted text-ink hover:bg-active"
                  classList={{ 'bg-active': props.selected === run.id }}
                  aria-selected={props.selected === run.id}
                  tabIndex={0}
                  onClick={() => props.onSelect(run.id)}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' || event.key === ' ') {
                      event.preventDefault();
                      props.onSelect(run.id);
                    }
                  }}
                >
                  <td class="truncate px-3 py-1.5">{when(run.createdAt)}</td>
                  <td class="truncate px-3 py-1.5">{startedBy(run)}</td>
                  <td
                    class="truncate px-3 py-1.5"
                    classList={{
                      'text-failure': runResult(run.status) === 'failed',
                    }}
                  >
                    {resultLabel(runResult(run.status))}
                  </td>
                  <td class="truncate px-3 py-1.5 touch:hidden">
                    {run.durationMs === null
                      ? ''
                      : durationLabel(run.durationMs)}
                  </td>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </Show>
    </div>
  );
}

function Detail(props: { heading: string; children: JSX.Element }) {
  return (
    <div class="flex min-w-0 flex-col gap-1">
      <h3 class="text-xs font-medium text-ink">{props.heading}</h3>
      {props.children}
    </div>
  );
}

function Value(props: { text: string | undefined }) {
  return (
    <Show
      when={props.text}
      fallback={
        <p class="text-xs text-ink-muted">{t('workers.nothingHere')}</p>
      }
    >
      {(text) => (
        <pre class="max-h-64 overflow-auto rounded-md border border-edge-muted bg-input p-2 font-mono text-xs whitespace-pre-wrap text-ink">
          {text()}
        </pre>
      )}
    </Show>
  );
}

/** One run: what it received, what it returned, and what went wrong. */
export function RunDetail(props: {
  run: WorkerRun;
  initiallyShowCode?: boolean;
  canAskAi: boolean;
  onAskAi: (run: WorkerRun) => void;
  onClose: () => void;
}) {
  return (
    <section
      class="flex min-w-0 flex-col gap-3 border-t border-edge-muted p-3"
      aria-label={when(props.run.createdAt)}
      data-testid="run-detail"
    >
      <div class="flex items-center justify-between gap-2">
        <p class="text-xs font-medium text-ink">
          {resultLabel(runResult(props.run.status))} ·{' '}
          {when(props.run.createdAt)}
        </p>
        <Button variant="ghost" size="sm" onClick={() => props.onClose()}>
          {t('workers.closeRun')}
        </Button>
      </div>
      <VersionCode
        workerId={props.run.workerId}
        version={props.run.version}
        initiallyOpen={props.initiallyShowCode}
      />
      <Show when={runResult(props.run.status) === 'waiting'}>
        <p class="text-xs text-ink-muted">{t('workers.waiting')}</p>
      </Show>
      <Detail heading={t('workers.whatItReceived')}>
        <Value text={shownValue(props.run.input)} />
      </Detail>
      <Show
        when={needsFix(props.run)}
        fallback={
          <Detail heading={t('workers.whatItReturned')}>
            <Value text={shownValue(props.run.result)} />
          </Detail>
        }
      >
        <Detail heading={t('workers.whatWentWrong')}>
          <Value text={props.run.error ?? undefined} />
        </Detail>
      </Show>
      <Show when={props.run.logs}>
        <Detail heading={t('workers.whatItLogged')}>
          <Value text={props.run.logs ?? undefined} />
        </Detail>
      </Show>
      <Show when={props.run.truncated}>
        <p class="text-xs text-ink-muted">{t('workers.cut')}</p>
      </Show>
      <Show when={props.canAskAi && needsFix(props.run)}>
        <div>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onAskAi(props.run)}
          >
            {t('workers.askAiFix')}
          </Button>
        </div>
      </Show>
    </section>
  );
}
