/**
 * The "Add widget" form's state and the widget it builds. The form picks a
 * query kind and filters; it never supplies a number.
 */
import { match } from 'ts-pattern';
import {
  MAX_LIST_LIMIT,
  type PropertyMatch,
  type QueryKind,
  type QuerySpec,
  type RecordKind,
  type RecordSource,
  type Widget,
  type WidgetDisplay,
} from './widget';

/** Task Status, a system property every task carries. */
export const TASK_STATUS_PROPERTY = '00000001-0000-0000-0000-000000000002';

/** Task Status's system options, by id, with the message key naming each. */
export const TASK_STATUS_OPTIONS = [
  { id: '00000001-0000-0000-0002-000000000001', key: 'statusNotStarted' },
  { id: '00000001-0000-0000-0002-000000000002', key: 'statusInProgress' },
  { id: '00000001-0000-0000-0002-000000000003', key: 'statusInReview' },
  { id: '00000001-0000-0000-0002-000000000004', key: 'statusCompleted' },
  { id: '00000001-0000-0000-0002-000000000005', key: 'statusCanceled' },
] as const;

export type WidgetDraft = {
  title: string;
  source: RecordKind;
  /** The database table, when the source is database rows. */
  tableId: string;
  kind: QueryKind['kind'];
  /** The property to group by or sum. */
  propertyId: string;
  listLimit: number;
  /** An optional property condition: the property and its option ids. */
  filterPropertyId: string;
  filterOptionIds: string;
  assignedToMe: boolean;
  /** Days back to keep records updated in; empty for no bound. */
  updatedWithinDays: string;
  display: WidgetDisplay;
};

export const EMPTY_DRAFT: WidgetDraft = {
  title: '',
  source: 'tasks',
  tableId: '',
  kind: 'count',
  propertyId: '',
  listLimit: 10,
  filterPropertyId: '',
  filterOptionIds: '',
  assignedToMe: false,
  updatedWithinDays: '',
  display: 'number',
};

/** Why a draft cannot become a widget yet. */
export type DraftProblem =
  | 'title'
  | 'table'
  | 'property'
  | 'limit'
  | 'days'
  | 'assignee';

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function ids(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map((id) => id.trim())
    .filter((id) => id.length > 0);
}

function sourceOf(draft: WidgetDraft): RecordSource {
  return match(draft.source)
    .with('tasks', () => ({ kind: 'tasks' as const }))
    .with('documents', () => ({ kind: 'documents' as const }))
    .with('projects', () => ({ kind: 'projects' as const }))
    .with('database_rows', () => ({
      kind: 'database_rows' as const,
      tableId: draft.tableId.trim(),
    }))
    .exhaustive();
}

function queryOf(draft: WidgetDraft): QueryKind {
  const propertyId = draft.propertyId.trim();
  return match(draft.kind)
    .with('count', () => ({ kind: 'count' as const }))
    .with('group_count', () => ({ kind: 'group_count' as const, propertyId }))
    .with('sum', () => ({ kind: 'sum' as const, propertyId }))
    .with('list', () => ({
      kind: 'list' as const,
      limit: draft.listLimit,
      sort: 'recently_updated' as const,
    }))
    .exhaustive();
}

/** The first problem with a draft, or none. */
export function draftProblem(draft: WidgetDraft): DraftProblem | undefined {
  if (draft.title.trim().length === 0) return 'title';
  if (draft.source === 'database_rows' && !UUID.test(draft.tableId.trim()))
    return 'table';
  const needsProperty = draft.kind === 'group_count' || draft.kind === 'sum';
  if (needsProperty && !UUID.test(draft.propertyId.trim())) return 'property';
  const filterIds = ids(draft.filterOptionIds);
  const filterProperty = draft.filterPropertyId.trim();
  if (
    (filterProperty.length > 0 || filterIds.length > 0) &&
    (!UUID.test(filterProperty) || !filterIds.every((id) => UUID.test(id)))
  )
    return 'property';
  if (
    draft.kind === 'list' &&
    (!Number.isInteger(draft.listLimit) ||
      draft.listLimit < 1 ||
      draft.listLimit > MAX_LIST_LIMIT)
  )
    return 'limit';
  const days = draft.updatedWithinDays.trim();
  if (days.length > 0 && !/^[1-9]\d{0,3}$/.test(days)) return 'days';
  if (draft.assignedToMe && draft.source !== 'tasks') return 'assignee';
  return undefined;
}

/** The query a valid draft asks. */
export function draftQuery(draft: WidgetDraft): QuerySpec {
  const filterProperty = draft.filterPropertyId.trim();
  const values: PropertyMatch[] = ids(draft.filterOptionIds).map((value) => ({
    kind: 'option',
    value,
  }));
  const days = draft.updatedWithinDays.trim();
  return {
    source: sourceOf(draft),
    filters: {
      properties:
        filterProperty.length > 0 && values.length > 0
          ? [{ propertyId: filterProperty, values }]
          : [],
      assignedToMe: draft.assignedToMe,
      updatedWithinDays: days.length > 0 ? Number(days) : null,
    },
    query: queryOf(draft),
  };
}

/** The widget a valid draft becomes, under a fresh id. */
export function draftWidget(draft: WidgetDraft, id: string): Widget {
  return {
    id,
    title: draft.title.trim(),
    query: draftQuery(draft),
    display: draft.display,
  };
}
