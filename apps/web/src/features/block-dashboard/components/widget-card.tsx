import { formatLocale, t } from '@app/lib/i18n';
import { Button } from '@ui/components/Button';
import { createSignal, For, type JSX, Match, Show, Switch } from 'solid-js';
import { match } from 'ts-pattern';
import {
  asOfTime,
  type Bin,
  binsOf,
  formatNumber,
  type QueryResult,
  type RecordRef,
  type Widget,
  type WidgetOutcome,
} from '../core/widget';
import { BarChart } from './bar-chart';

type CardProps = {
  widget: Widget;
  outcome: WidgetOutcome;
  /** Display names for group keys, such as select option labels. */
  names: ReadonlyMap<string, string>;
  now: Date;
  onOpenRecord: (record: RecordRef) => void;
  /** Present when the viewer may edit the dashboard. */
  onRemove?: () => void;
};

function RecordList(props: {
  records: RecordRef[];
  onOpenRecord: (record: RecordRef) => void;
}) {
  return (
    <Show
      when={props.records.length > 0}
      fallback={
        <p class="text-xs text-ink-muted">{t('dashboards.noRecords')}</p>
      }
    >
      <ul class="flex flex-col gap-0.5" data-records>
        <For each={props.records}>
          {(record) => (
            <li>
              <button
                type="button"
                class="w-full truncate rounded px-1 py-0.5 text-left text-sm text-ink hover:bg-hover"
                onClick={() => props.onOpenRecord(record)}
              >
                {record.title || t('dashboards.untitledRecord')}
              </button>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

function GroupTable(props: {
  bins: Bin[];
  label: (bin: Bin) => string;
  count: (bin: Bin) => string;
}) {
  return (
    <table class="w-full text-sm">
      <thead>
        <tr class="text-left text-xs text-ink-muted">
          <th class="font-normal">{t('dashboards.columnValue')}</th>
          <th class="text-right font-normal">{t('dashboards.columnCount')}</th>
        </tr>
      </thead>
      <tbody>
        <For each={props.bins}>
          {(bin) => (
            <tr class="border-t border-edge-muted">
              <td class="truncate py-1">{props.label(bin)}</td>
              <td class="py-1 text-right tabular-nums">{props.count(bin)}</td>
            </tr>
          )}
        </For>
      </tbody>
    </table>
  );
}

function ResultBody(props: {
  widget: Widget;
  result: QueryResult;
  names: ReadonlyMap<string, string>;
  onOpenRecord: (record: RecordRef) => void;
}): JSX.Element {
  const locale = formatLocale();
  const bins = () => binsOf(props.result.value, props.names);
  const label = (bin: Bin) => bin.label ?? t('dashboards.noValue');
  const count = (bin: Bin) => formatNumber(bin.count, locale);
  const value = props.result.value;
  return match(value)
    .with({ kind: 'number' }, (number) => (
      <p class="text-4xl font-semibold tabular-nums text-ink" data-number>
        {formatNumber(number.value, locale)}
      </p>
    ))
    .with({ kind: 'rows' }, (rows) => (
      <RecordList
        records={rows.rows.map((row) => row.record)}
        onOpenRecord={props.onOpenRecord}
      />
    ))
    .with({ kind: 'groups' }, () =>
      props.widget.display === 'table' ? (
        <GroupTable bins={bins()} label={label} count={count} />
      ) : (
        <BarChart
          bins={bins()}
          label={label}
          count={count}
          ariaLabel={props.widget.title}
        />
      )
    )
    .exhaustive();
}

/**
 * One dashboard card: its answer as a number, list, table or bars, when it
 * was read, how many records it rests on, and those records on demand.
 */
export function WidgetCard(props: CardProps) {
  const [showRecords, setShowRecords] = createSignal(false);
  return (
    <section
      class="flex min-w-0 flex-col gap-3 rounded-lg border border-edge-muted bg-panel p-4"
      data-widget={props.widget.id}
    >
      <header class="flex items-start justify-between gap-2">
        <h3 class="truncate text-sm font-medium text-ink">
          {props.widget.title}
        </h3>
        <Show when={props.onRemove}>
          {(remove) => (
            <Button variant="ghost" size="xs" onClick={() => remove()()}>
              {t('dashboards.removeWidget')}
            </Button>
          )}
        </Show>
      </header>
      <Switch>
        <Match
          when={props.outcome.status === 'failed' ? props.outcome : undefined}
        >
          {(failed) => (
            <p class="text-sm text-failure" role="alert">
              {failed().message || t('dashboards.widgetFailed')}
            </p>
          )}
        </Match>
        <Match
          when={props.outcome.status === 'ready' ? props.outcome : undefined}
        >
          {(ready) => (
            <>
              <ResultBody
                widget={props.widget}
                result={ready().result}
                names={props.names}
                onOpenRecord={props.onOpenRecord}
              />
              <footer class="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-ink-muted">
                <span data-as-of>
                  {t('dashboards.asOf', {
                    time: asOfTime(
                      ready().result.asOf,
                      props.now,
                      formatLocale()
                    ),
                  })}
                </span>
                <span>
                  {t('dashboards.records', {
                    count: ready().result.totalRecords,
                  })}
                </span>
                <Show when={!ready().result.complete}>
                  <span>{t('dashboards.incomplete')}</span>
                </Show>
                <button
                  type="button"
                  class="ml-auto text-ink-muted underline-offset-2 hover:text-ink hover:underline"
                  aria-expanded={showRecords()}
                  onClick={() => setShowRecords((open) => !open)}
                >
                  {showRecords()
                    ? t('dashboards.hideRecords')
                    : t('dashboards.viewRecords')}
                </button>
              </footer>
              <Show when={showRecords()}>
                <RecordList
                  records={ready().result.records}
                  onOpenRecord={props.onOpenRecord}
                />
              </Show>
            </>
          )}
        </Match>
      </Switch>
    </section>
  );
}
