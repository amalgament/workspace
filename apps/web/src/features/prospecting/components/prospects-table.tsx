import { t } from '@app/lib/i18n';
import type {
  ProspectListKind,
  ProspectRow,
} from '@queries/prospecting/prospecting';
import { cn } from '@ui';
import { For } from 'solid-js';
import { match } from 'ts-pattern';
import {
  PROSPECT_COLUMNS,
  type ProspectColumn,
  type ProspectStatus,
  prospectCell,
  prospectStatus,
} from '../core/display';

function columnLabel(kind: ProspectListKind, column: ProspectColumn) {
  const people = kind === 'people';
  return match(column)
    .with('name', () => t('prospecting.columnName'))
    .with('company', () =>
      people ? t('prospecting.columnCompany') : t('prospecting.columnWebsite')
    )
    .with('role', () =>
      people ? t('prospecting.columnRole') : t('prospecting.columnIndustry')
    )
    .with('location', () => t('prospecting.columnLocation'))
    .with('source', () => t('prospecting.columnSource'))
    .with('status', () => t('prospecting.columnStatus'))
    .exhaustive();
}

function StatusCell(props: { status: ProspectStatus }) {
  const label = () =>
    match(props.status)
      .with('ready', () => t('prospecting.statusReady'))
      .with('needs_email', () => t('prospecting.statusNeedsEmail'))
      .with('needs_website', () => t('prospecting.statusNeedsWebsite'))
      .exhaustive();
  return (
    <span class="inline-flex items-center gap-1.5">
      <span
        aria-hidden="true"
        class={cn(
          'size-1.5 shrink-0 rounded-full',
          props.status === 'ready' ? 'bg-success' : 'bg-ink-extra-muted'
        )}
      />
      <span class="truncate">{label()}</span>
    </span>
  );
}

/** A list's prospects in the CRM's row and column style. */
export function ProspectsTable(props: {
  kind: ProspectListKind;
  rows: ProspectRow[];
}) {
  return (
    <table class="w-full min-w-[720px] table-fixed border-collapse text-sm">
      <thead class="sticky top-0 z-1 bg-panel">
        <tr class="h-9 border-b border-edge-muted text-left text-xs text-ink-muted">
          <For each={PROSPECT_COLUMNS}>
            {(column) => (
              <th
                scope="col"
                class={cn(
                  'truncate px-3 font-medium first:pl-4',
                  column === 'name' && 'w-[22%]',
                  column === 'status' && 'w-28'
                )}
              >
                {columnLabel(props.kind, column)}
              </th>
            )}
          </For>
        </tr>
      </thead>
      <tbody>
        <For each={props.rows}>
          {(row) => (
            <tr class="h-10 border-b border-edge-muted text-ink not-touch:hover:bg-hover touch:h-11">
              <For each={PROSPECT_COLUMNS}>
                {(column) => (
                  <td
                    class={cn(
                      'truncate px-3 first:pl-4',
                      column === 'name' ? 'font-medium' : 'text-ink-muted'
                    )}
                  >
                    {column === 'status' ? (
                      <StatusCell
                        status={prospectStatus(props.kind, row.fields)}
                      />
                    ) : (
                      prospectCell(props.kind, column, row.fields)
                    )}
                  </td>
                )}
              </For>
            </tr>
          )}
        </For>
      </tbody>
    </table>
  );
}
