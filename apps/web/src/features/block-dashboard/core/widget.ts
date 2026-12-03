/**
 * A dashboard widget's vocabulary: what it asks, what came back, and how a
 * card shows it. Every number here came from a server query run as the
 * viewer; nothing in this module computes a figure of its own.
 */
import { match } from 'ts-pattern';

export type WidgetDisplay = 'number' | 'table' | 'bar' | 'list';

export type RecordKind = 'tasks' | 'documents' | 'projects' | 'database_rows';

export type RecordSource =
  | { kind: 'tasks' }
  | { kind: 'documents' }
  | { kind: 'projects' }
  | { kind: 'database_rows'; tableId: string };

export type PropertyMatch =
  | { kind: 'option'; value: string }
  | { kind: 'entity'; value: string };

export type QueryFilters = {
  properties?: { propertyId: string; values: PropertyMatch[] }[];
  assignedToMe?: boolean;
  updatedWithinDays?: number | null;
  createdWithinDays?: number | null;
};

export type QueryKind =
  | { kind: 'count' }
  | { kind: 'group_count'; propertyId: string }
  | {
      kind: 'list';
      limit: number;
      sort?: 'recently_updated' | 'recently_created';
    }
  | { kind: 'sum'; propertyId: string };

export type QuerySpec = {
  source: RecordSource;
  filters?: QueryFilters;
  query: QueryKind;
};

export type Widget = {
  id: string;
  title: string;
  query: QuerySpec;
  display: WidgetDisplay;
};

export type RecordRef = {
  entityType: string;
  id: string;
  title: string;
  databaseId?: string | null;
};

export type GroupCount = {
  key?: string | null;
  count: number;
  records: RecordRef[];
};

export type QueryValue =
  | { kind: 'number'; value: number }
  | { kind: 'groups'; groups: GroupCount[] }
  | {
      kind: 'rows';
      rows: { record: RecordRef; createdAt: string; updatedAt: string }[];
    };

export type QueryResult = {
  value: QueryValue;
  asOf: string;
  records: RecordRef[];
  totalRecords: number;
  complete: boolean;
};

export type WidgetOutcome =
  | { status: 'ready'; result: QueryResult }
  | { status: 'failed'; message: string };

/** One bar or table row: a label, a count, and the records behind it. */
export type Bin = {
  label: string | null;
  count: number;
  records: RecordRef[];
};

/** Most widgets a dashboard holds; the server refuses more. */
export const MAX_WIDGETS = 24;
/** Most rows a list widget shows; the server refuses more. */
export const MAX_LIST_LIMIT = 50;

/** A number as the card shows it: whole numbers plainly, others to two places. */
export function formatNumber(value: number, locale: string): string {
  return Number.isInteger(value)
    ? value.toLocaleString(locale)
    : value.toLocaleString(locale, {
        minimumFractionDigits: 2,
        maximumFractionDigits: 2,
      });
}

/** When a result was read: the time today, else the day and time. */
export function asOfTime(asOf: string, now: Date, locale: string): string {
  const at = new Date(asOf);
  const sameDay = at.toDateString() === now.toDateString();
  return new Intl.DateTimeFormat(locale, {
    ...(sameDay ? {} : { month: 'short', day: 'numeric' }),
    hour: 'numeric',
    minute: '2-digit',
  }).format(at);
}

/**
 * A group key's label: the name the caller resolved for it (a select
 * option's), else a person's address from their user id, else the key
 * itself. `null` is the group of records with no value.
 */
export function groupLabel(
  key: string | null | undefined,
  names: ReadonlyMap<string, string>
): string | null {
  if (key === null || key === undefined) return null;
  const named = names.get(key);
  if (named) return named;
  if (key.startsWith('macro|')) return key.slice('macro|'.length);
  return key;
}

/** A result's groups as labelled bins, largest first as the server sent them. */
export function binsOf(
  value: QueryValue,
  names: ReadonlyMap<string, string>
): Bin[] {
  return match(value)
    .with({ kind: 'groups' }, ({ groups }) =>
      groups.map((group) => ({
        label: groupLabel(group.key, names),
        count: group.count,
        records: group.records,
      }))
    )
    .with({ kind: 'number' }, { kind: 'rows' }, () => [])
    .exhaustive();
}

/** A bar's length as a share of the largest bar, in [0, 1]. */
export function barShare(count: number, bins: readonly Bin[]): number {
  const largest = Math.max(0, ...bins.map((bin) => bin.count));
  return largest === 0 ? 0 : count / largest;
}

/** The display a newly picked query kind starts with. */
export function defaultDisplay(kind: QueryKind['kind']): WidgetDisplay {
  return match(kind)
    .with('count', 'sum', () => 'number' as const)
    .with('group_count', () => 'bar' as const)
    .with('list', () => 'list' as const)
    .exhaustive();
}

/** The block a record opens in, with the id it opens by. */
export function recordTarget(
  record: RecordRef
): { type: 'md' | 'project' | 'database'; id: string } | undefined {
  return match(record.entityType)
    .with('document', () => ({ type: 'md' as const, id: record.id }))
    .with('project', () => ({ type: 'project' as const, id: record.id }))
    .with('database_row', () =>
      record.databaseId
        ? { type: 'database' as const, id: record.databaseId }
        : undefined
    )
    .otherwise(() => undefined);
}
