/**
 * What an AI delete's approval card says: the item it deletes, by name,
 * singular or plural by count, and whether it can be undone. Deletes always
 * ask (`crates/agent_egress/src/domain/approval/deletes.rs`), so this card is
 * the one every person sees, whatever their Ask first choice.
 */

import { t } from '@app/lib/i18n';
import type { ItemType } from '@service-storage/client';
import { match } from 'ts-pattern';

export type DeleteKind =
  | 'document'
  | 'folder'
  | 'database'
  | 'form'
  | 'pipeline'
  | 'dashboard'
  | 'channel'
  | 'routine'
  | 'project'
  | 'call'
  | 'event'
  | 'bot'
  | 'tag'
  | 'comment'
  | 'message'
  | 'view'
  | 'import'
  | 'item';

/** What a held delete removes. */
export type DeleteSubject = {
  kind: DeleteKind;
  /** The preview type that resolves its name; absent when none does. */
  itemType?: ItemType;
  /** The ids it names, in order; empty when the arguments name none. */
  ids: string[];
  /** How many items: the ids, or one. */
  count: number;
  /** `trash` can be restored; `permanent` cannot be undone. */
  permanence: 'trash' | 'permanent';
  /** The argument keys holding the ids, left out of the card's details. */
  idKeys: string[];
};

type KindInfo = { kind: DeleteKind; itemType?: ItemType; idKey?: string };

/** `MoveToTrash`'s `entityType` values. */
const TRASHABLE: Record<string, KindInfo> = {
  document: { kind: 'document', itemType: 'document' },
  project: { kind: 'folder', itemType: 'project' },
  database: { kind: 'database', itemType: 'database' },
  form: { kind: 'form', itemType: 'form' },
  pipeline: { kind: 'pipeline', itemType: 'crm_pipeline' },
};

/** Each `Delete*` tool's kind and the argument naming its item. */
const DELETING: Record<string, KindInfo> = {
  DeleteDashboard: {
    kind: 'dashboard',
    itemType: 'dashboard',
    idKey: 'dashboard',
  },
  DeleteChannel: { kind: 'channel', itemType: 'channel', idKey: 'channel' },
  DeleteRoutine: { kind: 'routine', itemType: 'routine', idKey: 'routine' },
  DeleteInitiative: {
    kind: 'project',
    itemType: 'initiative',
    idKey: 'initiative',
  },
  DeleteCallRecord: { kind: 'call', itemType: 'call', idKey: 'call' },
  DeleteCalendarEvent: {
    kind: 'event',
    itemType: 'calendar_event',
    idKey: 'event',
  },
  DeleteBot: { kind: 'bot', idKey: 'bot' },
  DeleteTag: { kind: 'tag' },
  DeleteComment: { kind: 'comment', idKey: 'comment' },
  DeleteChannelMessage: { kind: 'message', idKey: 'message' },
  DeleteDatabaseView: { kind: 'view', idKey: 'view' },
  DeleteImportEntity: { kind: 'import' },
};

/** `dashboard_id`, `dashboardId` → `dashboardid`. */
const flat = (key: string) => key.replace(/[-_]/g, '').toLowerCase();

const isId = (value: unknown): value is string =>
  typeof value === 'string' && value.trim() !== '';

/** The ids under `base` (`<base>Id`, `<base>Ids`), or under `id`/`ids`. */
function findIds(
  args: Record<string, unknown>,
  base: string
): { ids: string[]; keys: string[] } {
  for (const wanted of [`${base}id`, `${base}ids`]) {
    for (const [key, value] of Object.entries(args)) {
      if (flat(key) !== wanted) continue;
      if (isId(value)) return { ids: [value], keys: [key] };
      if (Array.isArray(value)) {
        return { ids: value.filter(isId), keys: [key] };
      }
    }
  }
  return { ids: [], keys: [] };
}

/** What a held Macro call deletes, or `undefined` when it is not a delete this card words. */
export function deleteSubject(
  tool: string,
  args: unknown
): DeleteSubject | undefined {
  const record =
    typeof args === 'object' && args !== null && !Array.isArray(args)
      ? (args as Record<string, unknown>)
      : {};
  if (tool === 'MoveToTrash') {
    const type = record.entityType ?? record.entity_type;
    const info = (typeof type === 'string' && TRASHABLE[type]) || {
      kind: 'item' as const,
    };
    const found = findIds(record, 'entity');
    return {
      ...info,
      ids: found.ids,
      count: Math.max(1, found.ids.length),
      permanence: 'trash',
      idKeys: [...found.keys, 'entityType', 'entity_type'],
    };
  }
  if (!tool.startsWith('Delete')) return undefined;
  const info = DELETING[tool] ?? { kind: 'item' };
  const found = findIds(record, info.idKey ?? '');
  return {
    kind: info.kind,
    itemType: info.itemType,
    ids: found.ids,
    count: Math.max(1, found.ids.length),
    permanence: 'permanent',
    idKeys: found.keys,
  };
}

/** The kind as a word for `count` items, e.g. `dashboard` or `dashboards`. */
export function kindWord(kind: DeleteKind, count: number): string {
  return match(kind)
    .with('document', () => t('agentDeleteApproval.kindDocument', { count }))
    .with('folder', () => t('agentDeleteApproval.kindFolder', { count }))
    .with('database', () => t('agentDeleteApproval.kindDatabase', { count }))
    .with('form', () => t('agentDeleteApproval.kindForm', { count }))
    .with('pipeline', () => t('agentDeleteApproval.kindPipeline', { count }))
    .with('dashboard', () => t('agentDeleteApproval.kindDashboard', { count }))
    .with('channel', () => t('agentDeleteApproval.kindChannel', { count }))
    .with('routine', () => t('agentDeleteApproval.kindRoutine', { count }))
    .with('project', () => t('agentDeleteApproval.kindProject', { count }))
    .with('call', () => t('agentDeleteApproval.kindCall', { count }))
    .with('event', () => t('agentDeleteApproval.kindEvent', { count }))
    .with('bot', () => t('agentDeleteApproval.kindBot', { count }))
    .with('tag', () => t('agentDeleteApproval.kindTag', { count }))
    .with('comment', () => t('agentDeleteApproval.kindComment', { count }))
    .with('message', () => t('agentDeleteApproval.kindMessage', { count }))
    .with('view', () => t('agentDeleteApproval.kindView', { count }))
    .with('import', () => t('agentDeleteApproval.kindImport', { count }))
    .with('item', () => t('agentDeleteApproval.kindItem', { count }))
    .exhaustive();
}

/**
 * What the agent wants to do, as a verb phrase: `delete the dashboard “Q3”`,
 * `move 2 documents to the trash`. `names` are the items' names, in the
 * order of `subject.ids`; a missing or blank one reads as untitled.
 */
export function deleteAction(
  subject: DeleteSubject,
  names: readonly (string | undefined)[]
): string {
  const count = subject.count;
  const kind = kindWord(subject.kind, count);
  const trash = subject.permanence === 'trash';
  if (count > 1) {
    return trash
      ? t('agentDeleteApproval.trashMany', { count, kind })
      : t('agentDeleteApproval.deleteMany', { count, kind });
  }
  const name = names[0]?.trim();
  if (name) {
    return trash
      ? t('agentDeleteApproval.trashNamed', { kind, name })
      : t('agentDeleteApproval.deleteNamed', { kind, name });
  }
  // A kind whose names the app cannot look up is "this", not "untitled".
  if (!subject.itemType) {
    return trash
      ? t('agentDeleteApproval.trashUntitled', { kind })
      : t('agentDeleteApproval.deleteThis', { kind });
  }
  return trash
    ? t('agentDeleteApproval.trashUntitled', { kind })
    : t('agentDeleteApproval.deleteUntitled', { kind });
}

/** One line per item when there are several: its name, or untitled. */
export function deleteNameLines(
  subject: DeleteSubject,
  names: readonly (string | undefined)[]
): string[] {
  if (subject.count < 2 || !subject.itemType) return [];
  const kind = kindWord(subject.kind, 1);
  return subject.ids.map(
    (_, index) =>
      names[index]?.trim() || t('agentDeleteApproval.untitledName', { kind })
  );
}

/** Whether it can be undone, as a sentence. */
export function deleteNotice(subject: DeleteSubject): string {
  return subject.permanence === 'trash'
    ? t('agentDeleteApproval.restorable', { count: subject.count })
    : t('agentDeleteApproval.permanent', { count: subject.count });
}
