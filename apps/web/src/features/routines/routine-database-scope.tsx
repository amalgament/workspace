import { useDatabasesQuery } from '@queries/storage/databases';
import { Input, RadioGroup } from '@ui';
import { createSignal, For, Show, Suspense } from 'solid-js';
import type { EventTriggerDraft } from './core/routine-triggers';

/** A database a table trigger can watch, with its tables in tab order. */
export type RoutineDatabaseOption = {
  id: string;
  name: string;
  tables: { id: string; name: string }[];
};

type Scope = Pick<EventTriggerDraft, 'ids' | 'tables'>;

/** The value the table choice holds when the trigger watches every table. */
const ANY_TABLE = 'any';

/** The databases the viewer can reach, without trashed ones. */
function useDatabaseOptions() {
  const listed = useDatabasesQuery();
  return () => {
    if (listed.isPending) return [];
    return (listed.data ?? [])
      .filter((entry) => entry.database.trashed_at === null)
      .map(
        (entry): RoutineDatabaseOption => ({
          id: entry.database.id,
          name: entry.database.name,
          tables: entry.tables.map((table) => ({
            id: table.id,
            name: table.name,
          })),
        })
      );
  };
}

/** The trigger's database and table in words, such as "Leads · Inbound". */
export function routineDatabaseScopeLabel(
  databases: readonly RoutineDatabaseOption[],
  scope: Scope
): string {
  const databaseId = scope.ids?.[0];
  if (!databaseId) return 'Choose a database';
  const database = databases.find((option) => option.id === databaseId);
  if (!database) return 'Selected database';
  const tableId = scope.tables?.[0];
  if (!tableId) return `${database.name} · Any table`;
  const table = database.tables.find((option) => option.id === tableId);
  return `${database.name} · ${table?.name ?? 'Selected table'}`;
}

export function RoutineDatabaseScopeLabel(props: Scope) {
  const databases = useDatabaseOptions();
  const label = () => routineDatabaseScopeLabel(databases(), props);
  return <span title={label()}>{label()}</span>;
}

/**
 * Choose the one database a table trigger watches, then any of its tables
 * or one of them (one of them when `requireTable`, as a date trigger needs).
 * Choosing another database clears the table.
 */
export function RoutineDatabasePicker(props: {
  databases: readonly RoutineDatabaseOption[];
  scope: Scope;
  requireTable?: boolean;
  onChange: (scope: Scope) => void;
}) {
  const [search, setSearch] = createSignal('');
  const databaseId = () => props.scope.ids?.[0];
  const matching = () => {
    const wanted = search().trim().toLowerCase();
    return props.databases.filter((database) =>
      database.name.toLowerCase().includes(wanted)
    );
  };
  const chosen = () =>
    props.databases.find((database) => database.id === databaseId());
  return (
    <div class="grid gap-3 p-2">
      <div class="grid gap-1.5">
        <Input
          size="sm"
          aria-label="Search databases"
          placeholder="Search databases…"
          value={search()}
          onInput={(e) => setSearch(e.currentTarget.value)}
        />
        <Show
          when={matching().length}
          fallback={
            <p class="p-2 text-xs text-ink-muted">
              {props.databases.length
                ? 'No database has that name.'
                : 'You have no databases yet.'}
            </p>
          }
        >
          <RadioGroup
            size="sm"
            aria-label="Database"
            class="max-h-36 overflow-y-auto"
            value={databaseId() ?? ''}
            onChange={(id) => props.onChange({ ids: [id], tables: undefined })}
          >
            <For each={matching()}>
              {(database) => (
                <RadioGroup.Item value={database.id} class="px-1 text-xs">
                  <RadioGroup.ItemControl />
                  <RadioGroup.ItemLabel class="truncate">
                    {database.name}
                  </RadioGroup.ItemLabel>
                </RadioGroup.Item>
              )}
            </For>
          </RadioGroup>
        </Show>
      </div>
      <Show when={chosen()}>
        {(database) => (
          <RadioGroup
            size="sm"
            aria-label="Table"
            value={props.scope.tables?.[0] ?? (props.requireTable ? '' : ANY_TABLE)}
            onChange={(value) =>
              props.onChange({
                ids: [database().id],
                tables: value === ANY_TABLE ? undefined : [value],
              })
            }
          >
            <RadioGroup.Label class="text-xs font-medium">
              Table
            </RadioGroup.Label>
            <Show when={!props.requireTable}>
              <RadioGroup.Item value={ANY_TABLE} class="px-1 text-xs">
                <RadioGroup.ItemControl />
                <RadioGroup.ItemLabel>Any table</RadioGroup.ItemLabel>
              </RadioGroup.Item>
            </Show>
            <For each={database().tables}>
              {(table) => (
                <RadioGroup.Item value={table.id} class="px-1 text-xs">
                  <RadioGroup.ItemControl />
                  <RadioGroup.ItemLabel class="truncate">
                    {table.name}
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

/** {@link RoutineDatabasePicker} over the databases the viewer can reach. */
export function RoutineDatabaseScope(props: {
  scope: Scope;
  requireTable?: boolean;
  onChange: (scope: Scope) => void;
}) {
  const databases = useDatabaseOptions();
  return (
    <Suspense fallback={<p class="p-3 text-sm text-ink-muted">Loading…</p>}>
      <RoutineDatabasePicker
        databases={databases()}
        scope={props.scope}
        requireTable={props.requireTable}
        onChange={props.onChange}
      />
    </Suspense>
  );
}
