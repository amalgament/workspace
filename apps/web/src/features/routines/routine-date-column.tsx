import { useDatabaseDetailQuery } from '@queries/storage/databases';
import type { DatabaseDetail } from '@service-storage/generated/schemas/databaseDetail';
import { RadioGroup } from '@ui';
import { For, Show, Suspense } from 'solid-js';
import type {
  DateTriggerFilterDraft,
  EventTriggerDraft,
} from './core/routine-triggers';

/** A select column a date trigger can filter on, with its options. */
export type RoutineSelectColumn = {
  id: string;
  name: string;
  options: { id: string; label: string }[];
};

/** The columns of a table a date trigger chooses from. */
export type RoutineTableColumns = {
  /** Date and date-range columns. */
  dates: { id: string; name: string }[];
  /** Single-choice select columns. */
  selects: RoutineSelectColumn[];
};

type DateScope = Pick<EventTriggerDraft, 'column' | 'when'>;

/** The value the filter column holds when the trigger watches every row. */
const NO_FILTER = 'none';

/** A table's date and select columns, as the trigger's pickers list them. */
export function tableColumns(
  detail: DatabaseDetail | undefined,
  tableId: string | undefined
): RoutineTableColumns {
  const table = detail?.tables.find((entry) => entry.table.id === tableId);
  const columns = table?.columns ?? [];
  const name = (column: (typeof columns)[number]) =>
    column.column.display_name ?? column.definition.definition.display_name;
  return {
    dates: columns
      .filter(
        (column) =>
          column.definition.definition.data_type === 'DATE' ||
          column.definition.definition.data_type === 'DATE_RANGE'
      )
      .map((column) => ({ id: column.column.id, name: name(column) })),
    selects: columns
      .filter(
        (column) =>
          (column.definition.definition.data_type === 'SELECT_STRING' ||
            column.definition.definition.data_type === 'SELECT_NUMBER') &&
          !column.definition.definition.is_multi_select
      )
      .map((column) => ({
        id: column.column.id,
        name: name(column),
        options: column.definition.property_options.map((option) => ({
          id: option.id,
          label: String(option.value.value),
        })),
      })),
  };
}

/**
 * Choose the column whose date makes a row due, and optionally the one
 * option a select column must hold, such as Status is Scheduled.
 */
export function RoutineDateColumnPicker(props: {
  columns: RoutineTableColumns;
  scope: DateScope;
  onChange: (scope: DateScope) => void;
}) {
  const filterColumn = () =>
    props.columns.selects.find((column) => column.id === props.scope.when?.column);
  const setFilter = (when: DateTriggerFilterDraft | undefined) =>
    props.onChange({ column: props.scope.column, when });
  return (
    <div class="grid gap-3">
      <Show
        when={props.columns.dates.length}
        fallback={
          <p class="text-xs text-ink-muted">
            This table has no date column. Add one to the table first.
          </p>
        }
      >
        <RadioGroup
          size="sm"
          aria-label="Date column"
          value={props.scope.column ?? ''}
          onChange={(column) => props.onChange({ column, when: props.scope.when })}
        >
          <RadioGroup.Label class="text-xs font-medium">
            Runs at the date in
          </RadioGroup.Label>
          <For each={props.columns.dates}>
            {(column) => (
              <RadioGroup.Item value={column.id} class="px-1 text-xs">
                <RadioGroup.ItemControl />
                <RadioGroup.ItemLabel class="truncate">
                  {column.name}
                </RadioGroup.ItemLabel>
              </RadioGroup.Item>
            )}
          </For>
        </RadioGroup>
      </Show>
      <Show when={props.columns.selects.length}>
        <RadioGroup
          size="sm"
          aria-label="Only rows where"
          value={props.scope.when?.column ?? NO_FILTER}
          onChange={(column) => {
            if (column === NO_FILTER) {
              setFilter(undefined);
              return;
            }
            const first = props.columns.selects.find(
              (select) => select.id === column
            )?.options[0];
            setFilter(first ? { column, option: first.id } : undefined);
          }}
        >
          <RadioGroup.Label class="text-xs font-medium">
            Only rows where
          </RadioGroup.Label>
          <RadioGroup.Item value={NO_FILTER} class="px-1 text-xs">
            <RadioGroup.ItemControl />
            <RadioGroup.ItemLabel>Every row</RadioGroup.ItemLabel>
          </RadioGroup.Item>
          <For each={props.columns.selects}>
            {(column) => (
              <RadioGroup.Item value={column.id} class="px-1 text-xs">
                <RadioGroup.ItemControl />
                <RadioGroup.ItemLabel class="truncate">
                  {column.name} is…
                </RadioGroup.ItemLabel>
              </RadioGroup.Item>
            )}
          </For>
        </RadioGroup>
      </Show>
      <Show when={filterColumn()}>
        {(column) => (
          <RadioGroup
            size="sm"
            aria-label={`${column().name} is`}
            value={props.scope.when?.option ?? ''}
            onChange={(option) => setFilter({ column: column().id, option })}
          >
            <RadioGroup.Label class="text-xs font-medium">
              {column().name} is
            </RadioGroup.Label>
            <For each={column().options}>
              {(option) => (
                <RadioGroup.Item value={option.id} class="px-1 text-xs">
                  <RadioGroup.ItemControl />
                  <RadioGroup.ItemLabel class="truncate">
                    {option.label}
                  </RadioGroup.ItemLabel>
                </RadioGroup.Item>
              )}
            </For>
          </RadioGroup>
        )}
      </Show>
    </div>
  );
}

/** {@link RoutineDateColumnPicker} over the chosen table's columns. */
export function RoutineDateColumn(props: {
  databaseId: string;
  tableId: string;
  scope: DateScope;
  onChange: (scope: DateScope) => void;
}) {
  const detail = useDatabaseDetailQuery(() => props.databaseId);
  return (
    <Suspense fallback={<p class="text-xs text-ink-muted">Loading columns…</p>}>
      <RoutineDateColumnPicker
        columns={tableColumns(
          detail.isPending ? undefined : detail.data,
          props.tableId
        )}
        scope={props.scope}
        onChange={props.onChange}
      />
    </Suspense>
  );
}
