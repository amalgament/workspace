import type { MappedImportReport } from '@service-cognition/import';
import { Button } from '@ui/components/Button';
import { Card } from '@ui/components/Card';
import { For, Show } from 'solid-js';
import { progressLabel, recordsLabel, targetLabel } from '../core/mapping-plan';
import type { ReviewItem } from '../core/review';

export type MappingPlanCardProps = {
  title: string;
  report: MappedImportReport | undefined;
  status: ReviewItem['status'];
  canAct: boolean;
  busy: boolean;
  alert: string | undefined;
  onReload: (() => void) | undefined;
  onApprove: () => void;
  onDismiss: () => void;
  /** Let the next import write the records a stopped copy left to check. */
  onRetryUnconfirmed?: () => void;
};

function Resources(props: { report: MappedImportReport }) {
  const progress = (tool: string) =>
    props.report.progress.find((entry) => entry.tool === tool);
  const estimate = (tool: string) =>
    props.report.estimate.find((entry) => entry.tool === tool);
  return (
    <ul class="flex flex-col gap-2">
      <For each={props.report.mapping.resources}>
        {(resource) => (
          <li class="flex min-w-0 flex-col gap-0.5">
            <p class="min-w-0 text-sm wrap-break-word">
              <span class="font-medium text-ink">{resource.label}</span>{' '}
              <span class="text-xs text-ink-muted">
                to {targetLabel(resource.target)}
                {resource.tableName ? ` "${resource.tableName}"` : ''}
              </span>
            </p>
            <p class="min-w-0 text-xs text-ink-muted wrap-break-word">
              {resource.fields
                .map((field) => `${field.source} to ${field.target}`)
                .join(', ')}
            </p>
            <Show
              when={progress(resource.tool)}
              fallback={
                <Show when={estimate(resource.tool)}>
                  {(entry) => (
                    <p class="text-xs text-ink-muted">
                      {recordsLabel(entry().records, entry().atLeast)}
                    </p>
                  )}
                </Show>
              }
            >
              {(entry) => (
                <p class="text-xs text-ink-muted">{progressLabel(entry())}</p>
              )}
            </Show>
          </li>
        )}
      </For>
    </ul>
  );
}

/**
 * A proposed mapping of a connected app's records into native types, with
 * what copying it is expected to take, then how the copy is going. Only the
 * person approves it here.
 */
export function MappingPlanCard(props: MappingPlanCardProps) {
  const status = () => props.report?.status;
  const writesTeamCrm = () =>
    (props.report?.mapping.resources ?? []).some((resource) =>
      ['company', 'contact', 'deal'].includes(resource.target)
    );
  const unconfirmed = () =>
    (props.report?.progress ?? []).reduce(
      (total, entry) => total + (entry.unconfirmed ?? 0),
      0
    );
  return (
    <Card class="my-3 flex min-w-0 flex-col gap-3 p-3">
      <header class="flex min-w-0 flex-col gap-0.5">
        <h3 class="min-w-0 text-sm font-semibold text-ink wrap-break-word">
          {props.title}
        </h3>
        <Show when={props.report}>
          {(report) => (
            <p class="min-w-0 text-xs text-ink-muted wrap-break-word">
              {recordsLabel(report().totalRecords, report().atLeast)} from{' '}
              {report().toolkit}, about {report().totalCalls.toLocaleString()}{' '}
              app calls. Records are copied as mapped, without AI; a later
              import adds only new ones.
            </p>
          )}
        </Show>
      </header>
      <Show when={writesTeamCrm()}>
        <p class="min-w-0 text-xs text-ink-muted wrap-break-word">
          Two teammates importing the same app account can duplicate deals;
          import it from one person.
        </p>
      </Show>
      <Show
        when={props.report}
        fallback={<p class="text-xs text-ink-muted">Loading the mapping…</p>}
      >
        {(report) => <Resources report={report()} />}
      </Show>
      <Show when={status() === 'copying'}>
        <p class="text-xs text-ink-muted" role="status">
          Copying…
        </p>
      </Show>
      <Show when={status() === 'completed'}>
        <p class="text-xs text-ink-muted">Import finished.</p>
      </Show>
      <Show when={status() === 'failed'}>
        <p class="text-xs text-failure">
          The import stopped: {props.report?.error ?? 'unknown reason'}
        </p>
      </Show>
      <Show when={status() === 'dismissed' || props.status === 'dismissed'}>
        <p class="text-xs text-ink-muted">
          Dismissed. Anything already copied stays.
        </p>
      </Show>
      <Show when={props.alert}>
        {(alert) => (
          <p role="alert" class="text-xs text-failure wrap-break-word">
            {alert()}
            <Show when={props.onReload}>
              {(reload) => (
                <>
                  {' '}
                  <button
                    type="button"
                    class="underline"
                    onClick={() => reload()()}
                  >
                    Reload
                  </button>
                </>
              )}
            </Show>
          </p>
        )}
      </Show>
      <Show
        when={
          props.canAct &&
          props.onRetryUnconfirmed &&
          status() !== 'proposed' &&
          status() !== 'copying' &&
          unconfirmed() > 0
        }
      >
        <footer class="flex flex-wrap items-center justify-end gap-2">
          <p class="mr-auto min-w-0 text-xs text-ink-muted">
            {unconfirmed().toLocaleString()} records were being written when the
            import stopped. Check them first: retrying writes them again, so any
            that were written will be duplicated.
          </p>
          <Button
            variant="secondary"
            size="sm"
            disabled={props.busy}
            onClick={() => props.onRetryUnconfirmed?.()}
          >
            Retry them
          </Button>
        </footer>
      </Show>
      <Show
        when={
          props.canAct && props.status === 'pending' && status() === 'proposed'
        }
      >
        <footer class="flex flex-wrap items-center justify-end gap-2">
          <p class="mr-auto min-w-0 text-xs text-ink-muted">
            Nothing is imported until you approve it. Ask in chat to change the
            mapping.
          </p>
          <Button
            variant="ghost"
            size="sm"
            disabled={props.busy}
            onClick={() => props.onDismiss()}
          >
            Dismiss
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={props.busy}
            onClick={() => props.onApprove()}
          >
            Import
          </Button>
        </footer>
      </Show>
    </Card>
  );
}
